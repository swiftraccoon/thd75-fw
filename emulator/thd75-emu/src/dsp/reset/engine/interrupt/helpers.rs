// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Audio output helpers reached during V1.03 startup.

use super::{Cpu, word};
use anyhow::{Context as _, Result, ensure};

mod recording;

impl Cpu {
    // B10 opens the gate. With A10=1 the ARM snapshot selects a
    // three-phase interpolator. A closed gate and the default A10=0
    // path each emit twelve zero doublewords to the caller's frame.
    pub(super) fn call_17800(&mut self) -> Result<()> {
        self.retire()?;
        let sp = self.regs.read(true, 15)?;
        let link = self.regs.read(true, 3)?;
        let output = self.regs.read(false, 4)?;
        let gate = self.regs.read(true, 10)?;
        let source = self.regs.read(false, 10)?;
        ensure!(
            self.pc == 0x1181_7800
                && (gate == 0 || matches!(source, 0 | 1 | 6))
                && sp.checked_add(8) == Some(output)
                && output.checked_add(96).is_some()
                && matches!(link, 0x1180_899c | 0x1180_8bd8 | 0x1180_8c64),
            "unexpected DSP audio gate arguments"
        );
        let start = self.memory.changes.len();
        if gate != 0 && source != 0 {
            if source == 6 {
                self.direct_capture(link, output)?;
            } else {
                self.interpolate_source(link, output)?;
            }
            ensure!(
                self.regs.read(true, 15)? == sp,
                "unbalanced DSP source frame"
            );
            return self.check_loop_entry();
        }
        if gate == 0 {
            self.until(0x1181_7b00)?;
            self.pipeline(0x1181_7b0e, 1, 12, &[])?;
        } else {
            self.until(0x1181_7974)?;
            self.pipeline(0x1181_7986, 1, 12, &[])?;
        }
        self.until(link)?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .copied()
                    .eq((output..output + 96).map(|a| (a, 0))),
            "invalid DSP audio gate stores"
        );
        Ok(())
    }

    // Source 1 normally scales both streams. The guest can bypass
    // the gain and mute the mix before the same three-phase FIR.
    fn interpolate_source(&mut self, link: u32, output: u32) -> Result<()> {
        self.until(0x1181_7864)?;
        self.until(0x1181_7882)?;
        self.issue()?;
        match self.pc {
            0x1181_788c => self.scaled_source()?,
            0x1181_78f4 => self.unscaled_source()?,
            _ => anyhow::bail!("unexpected DSP interpolation branch"),
        }
        self.until(0x1181_dfc0)?;
        self.interpolate_fir()?;
        self.until(0x1181_7936)?;
        let start = self.memory.changes.len();
        self.pipeline(
            0x1181_7968,
            2,
            12,
            &[(0x1181_794a, 0x2c67), (0x1181_794c, 0xfe06)],
        )?;
        self.until(link)?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .map(|&(addr, _)| addr)
                .eq(output..output + 96),
            "invalid DSP interpolated output"
        );
        Ok(())
    }

    fn scaled_source(&mut self) -> Result<()> {
        self.pipeline(
            0x1181_78c0,
            2,
            4,
            &[
                (0x1181_7898, 0x2d66),
                (0x1181_78a0, 0x0444_06a0),
                (0x1181_78ae, 0x2d66),
                (0x1181_78b0, 0x1a4e),
            ],
        )?;
        self.until(0x1181_78c8)?;
        self.pipeline(
            0x1181_78f0,
            2,
            12,
            &[(0x1181_78e2, 0x6c66), (0x1181_78e4, 0x1800_32fc)],
        )
    }

    // The active FM path bypasses both scaling operations. It copies
    // eight floats to the interpolator and clears all 24 mix samples.
    fn unscaled_source(&mut self) -> Result<()> {
        let input = self.regs.read(false, 3)?;
        let sp = self.regs.read(true, 15)?;
        ensure!(
            self.memory.load(0x1183_3951, 1)? == 1
                && input.checked_add(32).is_some()
                && sp.checked_add(296).is_some(),
            "unexpected DSP unscaled input state"
        );
        let words = self.bank::<8>(input)?;
        let start = self.memory.changes.len();
        self.pipeline(
            0x1181_790c,
            2,
            4,
            &[(0x1181_7902, 0x2c67), (0x1181_7904, 0xd406)],
        )?;
        self.until(0x1181_7918)?;
        self.pipeline(0x1181_7928, 1, 12, &[])?;
        let samples = (sp + 8..).zip(words.into_iter().flat_map(u32::to_le_bytes));
        let clear = (sp + 200..sp + 296).map(|a| (a, 0));
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .copied()
                .eq(samples.chain(clear)),
            "invalid DSP unscaled input stores"
        );
        Ok(())
    }

    // The three 24-tap branches share one shifted history. The DSP
    // interleaves pairs of outputs in reverse phase order, using the
    // delayed loads of all three streams in a five-cycle kernel.
    fn interpolate_fir(&mut self) -> Result<()> {
        let descriptor = self.regs.read(false, 4)?;
        ensure!(
            matches!(descriptor, 0x1183_36c4 | 0x1183_36dc | 0x1183_36f4)
                && word(&self.memory, descriptor + 16)? == 0x0008_0018
                && self.memory.load(descriptor + 20, 1)? == 3
                && self.regs.read(true, 3)? == 0x1181_7934,
            "invalid DSP interpolation descriptor"
        );
        self.fir_history(24, 8)?;
        for link in [0x1181_e000, 0x1181_e018, 0x1181_e0a8] {
            self.until(0x1181_4160)?;
            ensure!(self.regs.read(true, 3)? == link, "wrong DSP FIR phase");
            self.until(link)?;
        }
        self.until(0x1181_e0c8)?;
        self.pipeline(
            0x1181_e118,
            5,
            4,
            &[
                (0x1181_e0d0, 0x2c67),
                (0x1181_e0d2, 0x1746),
                (0x1181_e0e6, 0x2ce7),
                (0x1181_e0e8, 0x09fd_105a),
                (0x1181_e0ec, 0x6f86),
                (0x1181_e0ee, 0x2de6),
                (0x1181_e0f0, 0x097c_1fda),
                (0x1181_e0f4, 0x15ae),
            ],
        )?;
        self.until(0x1181_7934)?;
        self.check_loop_entry()
    }

    // SPLOOP 2 converts pairs of f32 samples to signed Q15. The
    // prologue sets both FADCR rounding fields to floor. The kernel
    // scales, converts, saturates and packs the two independent lanes.
    pub(super) fn call_24200(&mut self) -> Result<()> {
        self.retire()?;
        let saved = self.regs.fadcr;
        let link = self.regs.read(true, 3)?;
        let output = self.regs.read(false, 4)?;
        let input = self.regs.read(true, 4)?;
        let n = self.regs.read(false, 6)?;
        let sp = self.regs.read(true, 15)?;
        // The receive call packs the samples immediately after its 96-byte
        // float buffer. The FM mixer and final output use separate areas.
        // Menu 301 recording converts the eight channel samples into the
        // stack buffer after the sample-state notification. Channel A and
        // B use separate 32-byte float buffers and return links.
        let (buffers, count) = match link {
            0x1180_9de8 => (
                sp.checked_add(8) == Some(input) && input.checked_add(192) == Some(output),
                24,
            ),
            0x1180_8c74 => (input.checked_add(416) == Some(output), 24),
            0x1180_85f0 => (
                sp.checked_add(200) == Some(input) && sp.checked_add(424) == Some(output),
                24,
            ),
            0x1180_6520 => (
                sp.checked_add(200) == Some(input)
                    && sp.checked_add(296) == Some(output)
                    && self.regs.read(true, 17)? == output,
                24,
            ),
            0x1180_8db8 => (
                self.memory.load(0x1183_3950, 1)? == 1
                    && input == 0x1182_d388
                    && sp.checked_add(424) == Some(output),
                8,
            ),
            0x1180_8d8c => (
                self.memory.load(0x1183_3950, 1)? == 2
                    && input == 0x1182_d3a8
                    && sp.checked_add(424) == Some(output),
                8,
            ),
            _ => (false, 0),
        };
        ensure!(
            self.pc == 0x1182_4200
                && buffers
                && n == count
                && n.checked_mul(2)
                    .and_then(|bytes| output.checked_add(bytes))
                    .is_some(),
            "invalid DSP Q15 conversion arguments"
        );
        let start = self.memory.changes.len();
        self.until(0x1182_4224)?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.ilc == n / 2 && self.regs.fadcr == saved | 0x0600_0600,
            "wrong DSP Q15 rounding or length"
        );
        self.pcm_pairs(n)?;
        self.issue()?; // BNOP B3,5
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(
            self.pc == link
                && self.regs.fadcr == saved
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .map(|&(a, _)| a)
                    .eq(output..output + n * 2),
            "invalid DSP Q15 conversion return"
        );
        Ok(())
    }

    fn pcm_pairs(&mut self, n: u32) -> Result<()> {
        let mut take = self.loop_schedule();
        let _marker = take(0x0ce6, true)?;
        let setup = [take(0x9650, true)?, take(0x0290_0fda, false)?];
        let load = [take(0x0494_56e6, true)?, take(0x0414_5664, false)?];
        let _nop = take(0x0c6e, false)?;
        let _mask = take(0x2c67, true)?;
        let zero = take(0x0480_a358, false)?;
        let _mask = take(0x0013_0000, true)?;
        let scale = take(0x04a3_8068, false)?;
        let _nop = take(0, false)?;
        let multiply = [take(0x0425_3e02, true)?, take(0x01a1_2e00, false)?];
        let _nop = take(0x0000_4000, false)?;
        let convert = [take(0x03a0_015a, true)?, take(0x038c_0158, false)?];
        let _nop = take(0x2c6e, false)?;
        let _mask = take(0x2e66, true)?;
        let even = take(0x924f, false)?;
        let _mask = take(0x6c66, true)?;
        let odd = take(0x0210_4940, true)?;
        let clip = [take(0x031e_08a2, true)?, take(0x019e_08a0, false)?];
        let shift = [take(0x030e_09a0, true)?, take(0x1743, false)?];
        let _end = take(0xdc66, true)?;
        let store = [take(0x0310_56d6, true)?, take(0x0310_5654, false)?];
        let nop = take(0, false)?;
        let restore = take(0x0940_03a2, false)?;

        // SPKERNEL 6,0 overlaps the next two packets with the final
        // shift and store. The subsequent branch observes restored FADCR.
        let cycles = n + 14;
        self.check_budget(1 + cycles)?;
        self.shared_packet(setup)?;
        self.progress.compact += 3; // SPLOOP, NOP and NOP 2
        self.progress.wide += 2; // NOP and NOP 3
        let stages = [
            (0, load),
            (5, multiply),
            (9, convert),
            (13, clip),
            (14, shift),
            (15, store),
        ];
        for cycle in 0..cycles {
            let active = stages
                .iter()
                .filter(|&&(start, _)| {
                    (start..start + n).contains(&cycle) && (cycle - start).is_multiple_of(2)
                })
                .flat_map(|&(_, pair)| pair);
            let once = match cycle {
                2 => Some(zero),
                3 => Some(scale),
                12 => Some(even),
                13 => Some(odd),
                _ if cycle == n + 12 => Some(nop),
                _ if cycle == n + 13 => Some(restore),
                _ => None,
            };
            self.shared_packet(active.chain(once))?;
        }
        self.regs.ilc = 0;
        self.pc = restore.next;
        Ok(())
    }

    pub(super) fn call_20a20(&mut self) -> Result<()> {
        const STATE: u32 = 0x1183_370c;
        const LINK: u32 = 0x1180_8ccc;
        let sp = self.regs.read(true, 15)?;
        ensure!(
            self.pc == 0x1182_0a20
                && self.regs.read(true, 3)? == LINK
                && self.regs.read(false, 4)? == STATE
                && self.memory.load(STATE + 8, 1)? == u64::from(self.signals.is_none()),
            "invalid DSP sample state call"
        );
        let changes = self.memory.changes.len();
        if self.signals == Some(2) {
            self.until(LINK)?;
            self.check_loop_entry()?;
            ensure!(
                self.regs.read(false, 4)? == 255
                    && self.regs.read(true, 15)? == sp
                    && self.memory.changes.len() == changes,
                "repeated DSP sample state notification"
            );
            return Ok(());
        }
        let post = self
            .progress
            .post
            .clone()
            .context("missing original DSP post")?;
        self.until(0x1182_8820)?;
        // The first sample block consumes the pending change. Its
        // notification joins the two messages already waiting in the
        // receiver's queue, still under the interrupt's scheduling lock.
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(changes)
                .copied()
                .eq([(STATE + 7, 0), (STATE + 8, 0)]),
            "unexpected DSP sample state change"
        );
        let node = word(&self.memory, post.mailbox + 0x20)?;
        self.deferred_post(&post, 0)?;
        self.until(LINK)?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.read(false, 4)? == 1
                && self.regs.read(true, 15)? == sp
                && word(&self.memory, node + 12)? == 0x8000_6820
                && self.memory.load(node + 16, 8)? == 0
                && self.memory.load(node + 24, 8)? == 0,
            "unexpected DSP sample state notification"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn q15_conversion_rounds_down_saturates_and_restores_the_mode()
    -> Result<(), Box<dyn std::error::Error>> {
        const INPUT: u32 = 0x1183_6118;
        const OUTPUT: u32 = INPUT + 416;
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_4200,
                link: 0x1180_8c74,
                table: OUTPUT,
                ..Trace::default()
            },
        )?;
        cpu.regs.fadcr = 0x0200_0400;
        cpu.regs.write(true, 4, INPUT)?;
        cpu.regs.write(false, 6, 24)?;
        // Distinct values in both lanes catch truncation, nearest rounding,
        // incorrect clipping and accidental swaps of the packed halfwords.
        let pairs = [
            (-1.1_f32, i16::MIN),
            (-1.0, i16::MIN),
            (-0.1, -3277),
            (0.1, 3276),
            (1.0, i16::MAX),
            (1.1, i16::MAX),
            (-0.01, -328),
            (0.01, 327),
        ];
        for (i, (input, _)) in (0..24).zip(pairs.into_iter().cycle()) {
            cpu.memory
                .store(INPUT + i * 4, 4, u64::from(input.to_bits()))?;
        }
        let mut damaged = cpu.clone();
        cpu.call_24200()?;
        assert_eq!(cpu.regs.fadcr, 0x0200_0400);
        for (i, (_, expected)) in (0..24).zip(pairs.into_iter().cycle()) {
            assert_eq!(
                cpu.memory.load(OUTPUT + i * 2, 2)?,
                u64::from(expected.cast_unsigned())
            );
        }
        damaged.memory.store(0x1182_4214, 4, 0)?;
        assert!(damaged.call_24200().is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn open_channel_converts_its_own_stack_buffer_before_the_receive_fir()
    -> Result<(), Box<dyn std::error::Error>> {
        const SP: u32 = 0x1183_e2b0;
        const INPUT: u32 = SP + 200;
        const OUTPUT: u32 = SP + 296;
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_6508,
                stack: SP,
                table: OUTPUT,
                ..Trace::default()
            },
        )?;
        cpu.regs.fadcr = 0x0200_0400;
        cpu.regs.write(false, 0, 1)?;
        cpu.regs.write(true, 4, INPUT)?;
        cpu.regs.write(true, 17, OUTPUT)?;
        cpu.regs.write(false, 6, 24)?;
        for (i, sample) in (0..).zip(-12_i16..12) {
            // Offset by half a Q15 unit to distinguish floor from truncation.
            let value = (f32::from(sample) + 0.5) / 32_768.0;
            cpu.memory
                .store(INPUT + i * 4, 4, u64::from(value.to_bits()))?;
        }
        for (bank, register, value) in [
            (false, 0, 0), // gate closed
            (false, 6, 22),
            (true, 17, OUTPUT + 2),
            (false, 4, INPUT + 416), // belongs to the output conversion
            (true, 4, OUTPUT - 416),
        ] {
            let mut damaged = cpu.clone();
            damaged.regs.write(bank, register, value)?;
            assert!(
                damaged.open_input().is_err(),
                "accepted invalid receive arguments"
            );
            assert_eq!(damaged.memory.changes.len(), cpu.memory.changes.len());
        }
        assert_eq!(cpu.open_input()?, OUTPUT);
        assert_eq!(cpu.pc, 0x1180_6520);
        assert_eq!(cpu.regs.fadcr, 0x0200_0400);
        for (i, sample) in (0..).zip(-12_i16..12) {
            assert_eq!(
                cpu.memory.load(OUTPUT + i * 2, 2)?,
                u64::from(sample.cast_unsigned())
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn source_one_interleaves_three_fir_phases_before_adding_the_mix()
    -> Result<(), Box<dyn std::error::Error>> {
        const STATE: u32 = 0x1183_36c4;
        const HISTORY: u32 = 0x1183_6400;
        const INPUT: u32 = 0x1183_6800;
        const MIX: u32 = 0x1183_6c00;
        const DIRECT: u32 = 0x1183_7000;
        const SP: u32 = 0x1183_7600;
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1181_7800,
                link: 0x1180_899c,
                table: SP + 8,
                stack: SP,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 8, STATE)?;
        cpu.regs.write(false, 10, 1)?;
        cpu.regs.write(true, 4, INPUT)?;
        cpu.regs.write(true, 6, MIX)?;
        cpu.regs.write(true, 8, 2.0_f32.to_bits())?;
        cpu.regs.write(true, 10, 1)?;
        // Each phase passes the newest sample scaled by a different
        // factor. This makes both swapped lanes and stale operands visible.
        for (n, gain) in (0..).zip([1.0_f32, 2.0, 3.0]) {
            let taps = 0x1183_6000 + n * 96;
            cpu.memory.store(STATE + n * 4, 4, u64::from(taps))?;
            for i in 0..23 {
                cpu.memory.store(taps + i * 4, 4, 0)?;
            }
            cpu.memory.store(taps + 92, 4, u64::from(gain.to_bits()))?;
        }
        cpu.memory.store(STATE + 12, 4, u64::from(HISTORY))?;
        cpu.memory.store(STATE + 16, 4, 0x0008_0018)?;
        cpu.memory.store(STATE + 20, 1, 3)?;
        cpu.memory.store(0x1183_3951, 1, 0)?;
        for i in 0..31 {
            cpu.memory.store(HISTORY + i * 4, 4, 0)?;
        }
        for i in 0..8_u16 {
            cpu.memory.store(
                INPUT + u32::from(i) * 4,
                4,
                u64::from(f32::from(i + 1).to_bits()),
            )?;
        }
        for i in 0..24_u16 {
            let mix = f32::from(i) - 20.0;
            cpu.memory
                .store(MIX + u32::from(i) * 4, 4, u64::from(mix.to_bits()))?;
        }
        let mut unscaled = cpu.clone();
        cpu.call_17800()?;
        assert_eq!(cpu.regs.read(true, 15)?, SP);
        for i in 0..24_u16 {
            let input = f32::from(i / 3 + 1);
            let phase = f32::from(3 - i % 3);
            let mix = f32::from(i) - 20.0;
            let expected = 2.0 * phase.mul_add(input, mix);
            assert_eq!(
                word(&cpu.memory, SP + 8 + u32::from(i) * 4)?,
                expected.to_bits(),
                "output {i}"
            );
        }
        // The active FM branch takes A6 directly. Leave the B4 input,
        // gain and mix nonzero to catch a stale source or a wrong branch.
        for i in 0..8_u16 {
            unscaled.memory.store(
                DIRECT + u32::from(i) * 4,
                4,
                u64::from((-f32::from(i + 1)).to_bits()),
            )?;
        }
        unscaled.regs.write(false, 6, DIRECT)?;
        unscaled.memory.store(0x1183_3951, 1, 1)?;
        let mut broken = unscaled.clone();
        broken.memory.store(0x1181_7924, 4, 0x0003_4000)?;
        assert!(broken.call_17800().is_err());
        unscaled.call_17800()?;
        for i in 0..24_u16 {
            let input = f32::from(i / 3 + 1);
            let phase = f32::from(3 - i % 3);
            assert_eq!(
                word(&unscaled.memory, SP + 8 + u32::from(i) * 4)?,
                (-phase * input).to_bits(),
                "unscaled output {i}"
            );
        }
        Ok(())
    }
}
