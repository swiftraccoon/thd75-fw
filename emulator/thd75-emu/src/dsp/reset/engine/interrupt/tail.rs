// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! EDMA and `McASP` reset writes and GPIO serial programming during startup.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, bail, ensure};

// The DSP first clears the EDMA error and enable state. In particular,
// the two writes to ICR here do not acknowledge a frame interrupt. The
// final five accesses reset the serial port controls and clear status.
const RESET: &[(u32, u32)] = &[
    (0x01c0_0308, u32::MAX),
    (0x01c0_031c, u32::MAX),
    (0x01c0_0348, 0),
    (0x01c0_0240, 0),
    (0x01c0_2228, u32::MAX),
    (0x01c0_2240, u32::MAX),
    (0x01c0_2208, u32::MAX),
    (0x01c0_2270, 0xff),
    (0x01c0_2208, u32::MAX),
    (0x01c0_2258, u32::MAX),
    (0x01c0_2270, u32::MAX),
    (0x01d0_0014, 0),
    (0x01d0_00a0, 0),
    (0x01d0_0060, 0),
    (0x01d0_00c0, 0xffff),
    (0x01d0_0080, 0xffff),
];

// GPIO banks 2/3 use a different pair of set/clear registers than
// the board pins configured before the buffer clears.
// Byte addresses of the GPIO set and clear registers, their bit masks,
// and the serial transfer and delay entry PCs.
const SET: u32 = 0x01e2_6040;
const CLEAR: u32 = 0x01e2_6044;
const SELECT: u32 = 1 << 15;
const CLOCK: u32 = 1 << 13;
const DATA: u32 = 1 << 10;
const SEND: u32 = 0x1182_34c0;
const DELAY: u32 = 0x1182_42a0;

#[derive(Clone)]
pub(in crate::dsp::reset::engine) enum Tail {
    Reset(usize),
    Serial { step: usize, word: u32 },
}

impl Tail {
    pub(in crate::dsp::reset::engine) fn write(
        &mut self,
        address: u32,
        width: usize,
        value: u64,
    ) -> Result<()> {
        ensure!(width == 4, "invalid DSP device width");
        let value = u32::try_from(value)?;
        match self {
            Self::Reset(step) => {
                ensure!(
                    RESET.get(*step) == Some(&(address, value)),
                    "unexpected DSP engine reset write {address:#010x}={value:#x}"
                );
                *step += 1;
            }
            Self::Serial { step, word } => {
                // One low-select interval encloses 32 MSB-first bits.
                // Each bit has a falling clock, a data write and a rising
                // clock. No assumption about the external chip's response.
                match (*step, address, value) {
                    (0 | 101, SET, SELECT)
                    | (1 | 102, SET, CLOCK)
                    | (2, CLEAR, DATA)
                    | (3, CLEAR, SELECT)
                    | (100, CLEAR, CLOCK) => {}
                    (4..=99, CLEAR, CLOCK) if *step % 3 == 1 => {}
                    (4..=99, SET | CLEAR, DATA) if *step % 3 == 2 => {
                        *word = *word << 1 | u32::from(address == SET);
                    }
                    (4..=99, SET, CLOCK) if step.is_multiple_of(3) => {}
                    _ => bail!("invalid DSP serial edge {step} at {address:#010x}={value:#x}"),
                }
                *step += 1;
            }
        }
        Ok(())
    }
}

impl Cpu {
    fn reset_stream(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0xc203_5da2 && self.tail.is_none(),
            "invalid DSP reset entry"
        );
        let start = self.memory.changes.len();
        self.tail = Some(Tail::Reset(0));
        while (0xc203_5da2..0xc203_5e48).contains(&self.pc) {
            self.issue()?;
        }
        self.check_loop_entry()?;
        ensure!(
            self.pc == 0xc203_7420
                && self.regs.read(true, 3)? == 0xc203_5e48
                && matches!(self.tail.take(), Some(Tail::Reset(n)) if n == RESET.len())
                && self.memory.changes.len() == start,
            "incomplete DSP engine reset"
        );
        Ok(())
    }

    // The guest repeats 28 NOP 9 packets, SUB B0,1,B0, [B0] B and
    // [!B0] BNOP B3,4. Each taken backedge costs 28*9 + 1 + 6 cycles.
    // Fold only the repeated backedges. Issue the final iteration and
    // return normally, including its last delay slot.
    fn fold_delay(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let count = self.regs.read(true, 0)?;
        ensure!(
            self.pc == DELAY + 4 && (1..=230_000).contains(&count),
            "invalid DSP serial delay"
        );
        let body =
            std::iter::repeat_n(0x0001_0000, 28).chain([0x0003_e05a, 0x2fff_f490, 0x308c_8362, 0]);
        for (pc, bits) in (self.pc..).step_by(4).zip(body) {
            let op = fetch(&self.memory.bytes, pc)?;
            ensure!(
                !op.parallel && !op.short && op.header == 0 && op.bits == bits,
                "unexpected DSP delay operation at {pc:#010x}"
            );
        }
        let backedges = count - 1;
        self.clock = self
            .clock
            .checked_add(259 * backedges)
            .context("DSP delay clock overflow")?;
        self.delay_groups = self
            .delay_groups
            .checked_add(31 * backedges)
            .context("DSP delay group overflow")?;
        self.regs.write(true, 0, 1)?;
        Ok(())
    }

    fn send_word(&mut self) -> Result<u32> {
        let link = self.regs.read(true, 3)?;
        ensure!(
            (0x1182_0254..=0x1182_0350).contains(&link),
            "unexpected DSP serial link"
        );
        self.serial_transfer(link)
    }

    // The receive transition reuses the startup bit-banging routine.
    // Verify every GPIO edge, leaving the startup command list intact.
    // Menu 102 selects the USB output: mode 0 is Detect and mode 1 is IF.
    // Argument 1 occurs with PTT and an open carrier, and for IF output.
    // The word clears bit 2 when the argument is 1 and bit 0 for IF.
    pub(super) fn receive_serial(&mut self) -> Result<()> {
        self.until(0x1182_7a20)?;
        let mode = self.regs.read(true, 4)?;
        let link = self.regs.read(true, 3)?;
        let a4 = self.regs.read(false, 4)?;
        ensure!(
            link == 0x1181_6950 && a4 <= 1 && mode <= 1,
            "unexpected receive serial call link={link:#x} a4={a4:#x} mode={mode}"
        );
        self.until(SEND)?;
        ensure!(
            self.regs.read(true, 3)? == 0x1182_7a44,
            "unexpected receive serial link"
        );
        let word = self.serial_transfer(0x1182_7a44)?;
        let expected = match (mode, a4) {
            (0, 0) => 0x0027_0005,
            (0, 1) => 0x0027_0004,
            (1, 0) => 0x0027_0001,
            (1, 1) => 0x0027_0000,
            _ => bail!("unexpected receive serial mode {mode} argument {a4}"),
        };
        ensure!(
            word == expected,
            "unexpected receive serial word {word:#x} for mode {mode} argument {a4}"
        );
        self.until(0x1181_6950)
    }

    // These two-word command pairs pass through the same 103 GPIO
    // writes per word as receiver setup. Check both call sites and
    // the serial data reconstructed from the individual edges.
    pub(super) fn saver_serial(&mut self, entering: bool) -> Result<()> {
        let pair = if entering {
            [(0x1182_83cc, 0x0002_000e), (0x1182_83d8, 0x0003_0330)]
        } else {
            [(0x1182_83f0, 0x0002_3c0d), (0x1182_83fc, 0x0003_c333)]
        };
        for (link, data) in pair {
            self.until(SEND)?;
            self.retire()?;
            ensure!(
                self.regs.read(true, 3)? == link && self.serial_transfer(link)? == data,
                "unexpected DSP Battery Saver serial word"
            );
        }
        Ok(())
    }

    fn serial_transfer(&mut self, link: u32) -> Result<u32> {
        let argument = self.regs.read(false, 4)?;
        self.tail = Some(Tail::Serial { step: 0, word: 0 });
        while matches!(self.pc, SEND..=0x1182_3564 | 0x1182_6cc0..=0x1182_6d00) {
            self.issue()?;
        }
        self.check_loop_entry()?;
        let Some(Tail::Serial { step: 103, word }) = self.tail.take() else {
            bail!("incomplete DSP serial transfer");
        };
        ensure!(
            self.pc == link && word == argument,
            "DSP serial command mismatch"
        );
        Ok(word)
    }

    fn program_stream(&mut self) -> Result<()> {
        ensure!(self.pc == 0xc203_5e48, "unexpected DSP registration return");
        let start = self.memory.changes.len();
        let mut words = Vec::new();
        let mut waits = [(4, 230_000, 0x1182_0288), (7, 2300, 0x1182_02b4)].into_iter();
        while self.pc != 0xc203_5e4c {
            match self.pc {
                SEND if words.len() < 20 => words.push(self.send_word()?),
                DELAY => {
                    let (position, count, link) = waits.next().context("extra DSP serial delay")?;
                    ensure!(
                        words.len() == position
                            && self.regs.read(false, 4)? == count
                            && self.regs.read(true, 3)? == link,
                        "wrong DSP serial delay"
                    );
                    self.issue()?;
                    ensure!(
                        self.regs.read(true, 0)? == count,
                        "incorrect DSP delay argument"
                    );
                    self.fold_delay()?;
                    while (DELAY + 4..=0x1182_4320).contains(&self.pc) {
                        self.issue()?;
                    }
                    self.check_loop_entry()?;
                    ensure!(
                        self.pc == link && self.regs.read(true, 0)? == 0,
                        "invalid DSP serial delay return"
                    );
                }
                0xc203_5e48 | 0xc203_7410..=0xc203_741c | 0x1182_0240..=0x1182_0350 => {
                    self.issue()?;
                }
                _ => bail!("unexpected DSP serial branch to {:#010x}", self.pc),
            }
        }
        ensure!(
            words.len() == 20
                && waits.next().is_none()
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .copied()
                    .eq([(0x1183_ebb6, 1), (0x1183_ebb7, 0)]),
            "incomplete DSP serial programming"
        );
        self.stream_defaults()?;
        self.progress.serial = words;
        Ok(())
    }

    fn stream_defaults(&mut self) -> Result<()> {
        let start = self.memory.changes.len();
        while matches!(self.pc, 0xc203_5e4c | 0xc203_7400..=0xc203_740c | 0x1182_3280..=0x1182_3320)
        {
            self.issue()?;
        }
        self.check_loop_entry()?;
        // The final helper writes 21 of 22 bytes, leaving byte 11 alone.
        // Check each address, including the high byte of the halfword.
        let offsets = [
            0, 10, 15, 12, 13, 8, 2, 7, 4, 6, 5, 9, 3, 1, 14, 20, 19, 21, 18, 16, 17,
        ];
        ensure!(
            self.pc == 0xc203_5e50
                && self.regs.read(true, 3)? == self.pc
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .map(|&(a, _)| a)
                    .eq(offsets.into_iter().map(|offset| 0x1182_d1f0 + offset)),
            "unexpected DSP stream setup"
        );
        Ok(())
    }

    pub(in crate::dsp::reset::engine) fn start_stream(&mut self) -> Result<u32> {
        self.reset_stream()?;
        let callback = self.register_completion()?;
        self.program_stream()?;
        Ok(callback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use std::{env, path::PathBuf};

    #[test]
    fn reset_and_serial_writes_are_scoped_to_their_phase() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut reset = Tail::Reset(0);
        assert!(
            reset.write(SET, 4, SELECT.into()).is_err(),
            "serial during reset"
        );
        assert!(reset.write(0x01c0_0308, 2, 0).is_err(), "halfword reset");
        assert!(reset.write(0x01c0_0308, 4, 0).is_err(), "incorrect clear");
        for &(address, value) in RESET {
            reset.write(address, 4, value.into())?;
        }
        assert!(reset.write(0x01c0_2270, 4, 1).is_err(), "extra clear");

        let mut serial = Tail::Serial { step: 0, word: 0 };
        assert!(
            serial.write(CLEAR, 4, SELECT.into()).is_err(),
            "wrong select"
        );
        for (addr, bit) in [(SET, SELECT), (SET, CLOCK), (CLEAR, DATA), (CLEAR, SELECT)] {
            serial.write(addr, 4, bit.into())?;
        }
        assert!(serial.write(SET, 4, DATA.into()).is_err(), "missing clock");
        serial.write(CLEAR, 4, CLOCK.into())?;
        assert!(serial.write(SET, 4, CLOCK.into()).is_err(), "missing data");
        assert!(
            serial.write(SET, 4, (DATA | CLOCK).into()).is_err(),
            "extra pin"
        );
        serial.write(SET, 4, DATA.into())?;
        serial.write(SET, 4, CLOCK.into())?;
        assert!(serial.write(SET, 4, SELECT.into()).is_err(), "short word");
        Ok(())
    }

    #[test]
    fn counted_delay_matches_individual_packets_and_rejects_edits()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(
            &vec![0; 0x4_0000],
            &Trace {
                target: DELAY + 4,
                link: 0x1182_0288,
                ..Trace::default()
            },
        )?;
        for address in (DELAY + 4..0x1182_4314).step_by(4) {
            cpu.memory.store(address, 4, 0x0001_0000)?;
        }
        cpu.memory.store(0x1182_4314, 4, 0x0003_e05a)?;
        cpu.memory.store(0x1182_4318, 4, 0x2fff_f490)?;
        cpu.memory.store(0x1182_431c, 4, 0x308c_8362)?;
        for count in [1, 2, 9, 2300] {
            let mut fast = cpu.clone();
            fast.regs.write(true, 0, count)?;
            let mut scalar = fast.clone();
            fast.fold_delay()?;
            fast.until(0x1182_0288)?;
            scalar.until(0x1182_0288)?;
            fast.check_loop_entry()?;
            assert_eq!(fast.clock, scalar.clock);
            assert_eq!(
                fast.progress.packets + fast.delay_groups,
                scalar.progress.packets
            );
            assert_eq!(fast.regs.a, scalar.regs.a);
            assert_eq!(fast.regs.b, scalar.regs.b);
        }
        for count in [0, 230_001] {
            cpu.regs.write(true, 0, count)?;
            assert!(cpu.fold_delay().is_err(), "accepted count {count}");
        }
        cpu.regs.write(true, 0, 230_000)?;
        cpu.memory.store(DELAY + 20, 4, 0x0001_0001)?;
        assert!(cpu.fold_delay().is_err(), "parallel delay instruction");
        assert_eq!((cpu.delay_groups, cpu.clock), (0, 0));
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_transition_sends_a_complete_serial_word() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_7a20,
                link: 0x1181_6950,
                stack: 0x1183_e570,
                ..Trace::default()
            },
        )?;
        let mut broken = cpu.clone();
        for (mode, a4, expected) in [
            (0, 0, 0x0027_0005),
            (0, 1, 0x0027_0004),
            (1, 0, 0x0027_0001),
            (1, 1, 0x0027_0000),
        ] {
            let mut call = cpu.clone();
            call.regs.write(true, 4, mode)?;
            call.regs.write(false, 4, a4)?;
            call.until(0x1182_7a20)?;
            call.until(SEND)?;
            assert_eq!(
                call.regs.read(false, 4)?,
                expected,
                "wrong receive serial word for mode {mode} argument {a4}"
            );
            let mut call = cpu.clone();
            call.regs.write(true, 4, mode)?;
            call.regs.write(false, 4, a4)?;
            call.receive_serial()?;
            assert_eq!(call.pc, 0x1181_6950, "wrong receive serial return");
            assert!(call.tail.is_none(), "GPIO transfer still in progress");
            assert!(call.progress.serial.is_empty(), "changed startup word list");
        }
        broken.memory.store(0x1182_352c, 4, 0)?;
        assert!(
            broken.receive_serial().is_err(),
            "accepted missing clock edge"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn serial_commands_follow_guest_arguments_and_pin_writes()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let initial = Cpu::start(
            &data,
            &Trace {
                target: 0xc203_5e48,
                dp: 0x1183_eb20,
                ..Trace::default()
            },
        )?;
        let mut commands = [
            0x0035_8007,
            0x0007_001d,
            0x002a_8c00,
            0x0002_000d,
            0x000a_0100,
            0x0009_0000,
            0x0008_0101,
            0x0004_0289,
            0x0003_c333,
            0x0006_0304,
            0x0002_3c0d,
            0x0027_0004,
            0x0028_0100,
            0x0029_0100,
            0x0019_0000,
            0x0031_0008,
            0x0032_0004,
            0x0015_0010,
            0x0017_10c0,
            0x0018_10c0,
        ];
        for delta in [0, 1_u32] {
            let mut cpu = initial.clone();
            // Change only the low immediate of MVK.S1 ...,A4.
            let immediate = cpu.memory.load(0x1182_0240, 4)?;
            cpu.memory
                .store(0x1182_0240, 4, immediate ^ u64::from(delta << 7))?;
            *commands.first_mut().context("first word")? ^= delta;
            cpu.program_stream()?;
            assert_eq!(cpu.progress.serial, commands);
            assert_eq!(cpu.delay_groups, 7_201_238);
            assert_eq!(cpu.pc, 0xc203_5e50);
        }
        // Suppress a clock edge or alter a delay. A partial serial
        // sequence must never appear in a successful startup report.
        for pc in [0x1182_352c, 0x1182_42bc] {
            let mut cpu = initial.clone();
            cpu.memory.store(pc, 4, 0)?;
            assert!(cpu.program_stream().is_err(), "accepted edit at {pc:#x}");
            assert!(
                cpu.progress.serial.is_empty(),
                "partial serial command list"
            );
        }
        Ok(())
    }
}
