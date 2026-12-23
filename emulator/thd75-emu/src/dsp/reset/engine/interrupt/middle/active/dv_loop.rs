// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Native DV receive loops in the scheduled receive path.

use super::Cpu;
use crate::dsp::reset::engine::fetch;
use anyhow::{Result, ensure};

mod ring;
mod zero;

// Entry PCs of the two zero-fill loops and the shared copy loop.
const ZERO_FIRST: u32 = 0x1181_1f60;
const ZERO_SECOND: u32 = 0x1181_1faa;
const COPY: u32 = 0x1182_03ae;

impl Cpu {
    // The shared receive ring accumulation loop at 0x1181_1ecc. The
    // guest sets A1 to the ring length and B5 to A1 - 1; SPLOOPD ii=4
    // adds one iteration, so the loop runs exactly A1 times.
    pub(super) fn dv_ring_loop(&mut self) -> Result<()> {
        self.dv_ring_loop_inner()
    }

    // The SPLOOPW packet has already issued its setup operations. Validate
    // the complete schedule and execute only the repeated body.
    pub(in crate::dsp::reset::engine) fn dv_loop(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        match self.pc {
            ZERO_FIRST | ZERO_SECOND => self.dv_zero_loop(),
            COPY => self.dv_copy_loop(),
            _ => anyhow::bail!("unexpected DSP DV loop at {:#010x}", self.pc),
        }
    }

    // Three doubleword stores advance the destination by A1 doublewords.
    // The body is one execute packet repeated three times.
    fn dv_copy_loop(&mut self) -> Result<()> {
        self.dv_sploop_packet(0x1182_03a0)?;
        ensure!(
            self.regs.ilc == 3,
            "unexpected DSP DV copy loop count {}",
            self.regs.ilc
        );
        let mut ops = [fetch(&self.memory.bytes, COPY)?; 4];
        let mut pc = COPY;
        for (slot, (expected, parallel)) in ops.iter_mut().zip([
            (0xace6_u32, true),
            (0xa5c7, true),
            (0xccf7, true),
            (0x028c_3774, false),
        ]) {
            let op = fetch(&self.memory.bytes, pc)?;
            ensure!(
                op.bits == expected && op.parallel == parallel,
                "unexpected DSP DV copy body at {:#010x}",
                op.pc
            );
            *slot = op;
            pc = op.next;
        }
        let [_mask, first, second, store] = ops;
        let kernel = fetch(&self.memory.bytes, store.next)?;
        ensure!(
            kernel.bits == 0x1c66 && !kernel.parallel && kernel.next == 0x1182_03ba,
            "unexpected DSP DV copy kernel at {:#010x}",
            kernel.pc
        );
        self.check_budget(3)?;
        // The SPMASK in the body packet masks the two setup moves, so
        // they issue once and only the doubleword store repeats.
        self.shared_packet([first, second, store])?;
        for _ in 1..3 {
            self.shared_packet([store])?;
        }
        self.pc = kernel.next;
        self.check_loop_entry()
    }

    // The shared worker loop runs three two-cycle iterations with one
    // masked setup move. The caller has already reached the marker.
    pub(super) fn dv_shared_loop(&mut self) -> Result<()> {
        self.pipeline(
            0x8000_8c44,
            2,
            3,
            &[(0x8000_8c32, 0x2c67), (0x8000_8c34, 0x01bd_1058)],
        )
    }

    // The mode 2 channel tail copies four doublewords from the stack
    // source into the channel output buffer with a four-iteration
    // SPLOOPD 2 loop. The setup packet loads A6 from the descriptor.
    pub(in crate::dsp::reset::engine) fn dv_channel_clear_loop(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        ensure!(
            self.pc == 0x1180_d3cc,
            "unexpected DSP DV channel clear loop at {:#010x}",
            self.pc
        );
        let marker = fetch(&self.memory.bytes, 0x1180_d3cc)?;
        let setup_ilc = fetch(&self.memory.bytes, 0x1180_d3ce)?;
        let setup_load = fetch(&self.memory.bytes, 0x1180_d3d0)?;
        let load = fetch(&self.memory.bytes, 0x1180_d3d4)?;
        let nop_two = fetch(&self.memory.bytes, 0x1180_d3d8)?;
        let nop = fetch(&self.memory.bytes, 0x1180_d3da)?;
        let kernel = fetch(&self.memory.bytes, 0x1180_d3e0)?;
        let store = fetch(&self.memory.bytes, 0x1180_d3e2)?;
        ensure!(
            marker.bits == 0x0ce7
                && marker.short
                && marker.parallel
                && setup_ilc.bits == 0xda6f
                && setup_ilc.short
                && setup_ilc.parallel
                && setup_load.bits == 0x032c_82e4
                && !setup_load.short
                && !setup_load.parallel
                && load.bits == 0x028c_3724
                && !load.short
                && !load.parallel
                && nop_two.bits == 0x4c6e
                && nop_two.short
                && !nop_two.parallel
                && nop.bits == 0x0c6e
                && nop.short
                && !nop.parallel
                && kernel.bits == 0x1c66
                && kernel.short
                && kernel.parallel
                && store.bits == 0x0d54
                && store.short
                && !store.parallel
                && store.next == 0x1180_d3e4,
            "unexpected DSP DV channel clear schedule"
        );
        ensure!(
            self.regs.read(true, 4)? == 2,
            "unexpected DSP DV channel clear count {}",
            self.regs.read(true, 4)?
        );
        self.pipeline(0x1180_d3e4, 2, 4, &[])
    }

    // Validate the SPLOOPW marker and its parallel setup packet. The
    // packet has already executed through the normal issue path.
    fn dv_sploop_packet(&self, marker: u32) -> Result<()> {
        let op = fetch(&self.memory.bytes, marker)?;
        ensure!(
            op.bits == 0x0c66 && op.short && op.parallel,
            "unexpected DSP DV SPLOOP at {marker:#010x}"
        );
        let mut next = op.next;
        loop {
            let setup = fetch(&self.memory.bytes, next)?;
            next = setup.next;
            if !setup.parallel {
                break;
            }
        }
        ensure!(
            next == self.pc,
            "unexpected DSP DV SPLOOP body start {next:#010x}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use crate::{DspMode, Images, PanelKey, Radio, dsp};
    use anyhow::{Context as _, Result};
    use std::{env, path::PathBuf};

    const RATE: u32 = dsp::Block::PCM_RATE;

    fn stock() -> Result<Images> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        Images::load(&dir, boot.as_deref())
    }

    fn tuning_mode(radio: &Radio) -> Result<u32> {
        crate::machine::num(&radio.cpu, crate::panel::TUNING + 9, 1)
    }

    fn feed(radio: &mut Radio, samples: &[i16]) -> Result<()> {
        for chunk in samples.chunks(24) {
            let mut input = [0; 144];
            for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(chunk) {
                row[0] = u32::from(sample.cast_unsigned()) << 16;
            }
            let _output = radio.dsp_input(&input)?;
        }
        for _ in 0..40 {
            let _output = radio.dsp_input(&[0; 144])?;
        }
        Ok(())
    }

    fn dv_channel_clear_cpu() -> Result<Cpu> {
        const LOOP: u32 = 0x1180_d3cc;
        const BASE: u32 = 0x1183_0000;
        const SOURCE: u32 = 0x1183_1000;
        const DEST: u32 = 0x1183_2000;
        let mut data = vec![0; 0x4_0000];
        let words: [(u32, u32); 8] = [
            (LOOP, 0xda6f_0ce7),
            (LOOP + 4, 0x032c_82e4),
            (LOOP + 8, 0x028c_3724),
            (LOOP + 12, 0x0c6e_4c6e),
            (LOOP + 16, 0xe960_80cb),
            (LOOP + 20, 0x0d54_1c66),
            (LOOP + 24, 0x007a_a122),
            (LOOP + 48, 0xec24_ac01),
        ];
        for (address, word) in words {
            let offset = usize::try_from(address - 0x1180_0000)?;
            data.get_mut(offset..offset + 4)
                .context("short DV channel clear test image")?
                .copy_from_slice(&word.to_le_bytes());
        }
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: LOOP,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 3, SOURCE)?;
        cpu.regs.write(true, 4, 2)?;
        cpu.regs.write(true, 11, BASE)?;
        for (i, value) in [
            0x1122_3344_5566_7788_u64,
            0x99aa_bbcc_ddee_ff00,
            0x0102_0304_0506_0708,
            0x1112_1314_1516_1718,
        ]
        .into_iter()
        .enumerate()
        {
            cpu.memory.store(SOURCE + u32::try_from(i * 8)?, 8, value)?;
        }
        cpu.memory.store(BASE + 16, 4, u64::from(DEST))?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn dv_channel_clear_loop_copies_four_doublewords_and_advances_destination()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = dv_channel_clear_cpu()?;
        cpu.dv_channel_clear_loop()?;
        assert_eq!(cpu.pc, 0x1180_d3e4, "loop did not return");
        assert_eq!(cpu.regs.read(false, 3)?, 0x1183_1020, "source");
        assert_eq!(cpu.regs.read(false, 6)?, 0x1183_2020, "destination");
        assert_eq!(cpu.regs.read(false, 4)?, 0x1516_1718, "low word");
        assert_eq!(cpu.regs.read(false, 5)?, 0x1112_1314, "high word");
        assert_eq!(cpu.regs.ilc, 0, "loop count not cleared");
        assert!(cpu.loads.is_empty(), "load survived the loop");
        for (i, value) in [
            0x1122_3344_5566_7788_u64,
            0x99aa_bbcc_ddee_ff00,
            0x0102_0304_0506_0708,
            0x1112_1314_1516_1718,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                cpu.memory.load(0x1183_2000 + u32::try_from(i * 8)?, 8)?,
                value,
                "doubleword {i} not copied"
            );
        }
        let expected: Vec<_> = [
            0x1122_3344_5566_7788_u64,
            0x99aa_bbcc_ddee_ff00,
            0x0102_0304_0506_0708,
            0x1112_1314_1516_1718,
        ]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .zip(0x1183_2000..)
        .map(|(byte, address)| (address, byte))
        .collect();
        assert_eq!(cpu.memory.changes, expected, "unexpected clear stores");
        Ok(())
    }

    #[test]
    fn dv_channel_clear_loop_rejects_changed_schedule_or_count_before_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let edits: [(u32, u32); 7] = [
            (0, 0xda6f_0ce6),
            (4, 0x032c_82e5),
            (8, 0x028c_3725),
            (12, 0x0c6e_4c6f),
            (12, 0x0c6f_4c6e),
            (20, 0x0d55_1c66),
            (20, 0x0d54_1c67),
        ];
        for (delta, word) in edits {
            let mut cpu = dv_channel_clear_cpu()?;
            cpu.memory.store(0x1180_d3cc + delta, 4, u64::from(word))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dv_channel_clear_loop().is_err(),
                "accepted schedule edit at +{delta}"
            );
            assert!(cpu.memory.changes.is_empty(), "partial clear stores");
        }
        for count in [0, 1, 3] {
            let mut cpu = dv_channel_clear_cpu()?;
            cpu.regs.write(true, 4, count)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dv_channel_clear_loop().is_err(),
                "accepted count {count}"
            );
            assert!(cpu.memory.changes.is_empty(), "partial clear stores");
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn firmware_dsp_dv_controls_execute_receive_path() -> Result<(), Box<dyn std::error::Error>> {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        radio.tap(PanelKey::Mode)?;
        radio.set_signal(144_000_000, 128)?;
        // Observed guest state: the band A tuning record selects DV
        // (high nibble 1) and the DSP channel at 0x1182d5a8 runs mode 2.
        assert_eq!(
            tuning_mode(&radio)? >> 4,
            1,
            "guest tuning record is not DV"
        );
        assert_eq!(
            radio.dsp_memory(0x1182_d5ad, 1)?,
            2,
            "band A DSP channel is not mode 2"
        );
        let saved = radio.snapshot()?;
        let silence = vec![0_i16; 24 * 100];
        let tone: Vec<i16> = (0..24 * 100)
            .map(|i| {
                let phase = std::f64::consts::TAU * 1000.0 * f64::from(i) / f64::from(RATE);
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "a 1 kHz test tone fits signed PCM16"
                )]
                let sample = (phase.sin() * 8192.0).round() as i16;
                sample
            })
            .collect();
        for (name, samples) in [("silence", silence.as_slice()), ("tone", tone.as_slice())] {
            radio.rewind(&saved)?;
            let before = radio.dsp_blocks().context("missing DSP session")?;
            feed(&mut radio, samples)?;
            let after = radio.dsp_blocks().context("missing DSP session")?;
            assert!(after > before, "{name} did not advance the DSP");
            assert_eq!(tuning_mode(&radio)? >> 4, 1, "{name} left DV mode");
            assert_eq!(
                radio.dsp_memory(0x1182_d5ad, 1)?,
                2,
                "{name} left DSP mode 2"
            );
        }
        Ok(())
    }
}
