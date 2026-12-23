// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Broadcast FM takes serial column 1, split into lane 2 by the EDMA
//! input routine. The guest filters 24 samples and retains every third.

use super::Cpu;
use anyhow::{Result, ensure};

impl Cpu {
    pub(super) fn fm_mix(&mut self) -> Result<()> {
        self.retire()?;
        let sp = self.regs.read(true, 15)?;
        let filter = self.regs.read(false, 11)?;
        ensure!(
            sp.checked_add(536).is_some()
                && filter == 0x1183_35a8
                && self.regs.read(false, 8)? == 0x1182_ceb8
                && self.regs.read(false, 9)? == sp + 8,
            "wrong DSP FM input buffers"
        );
        // Convert the signed input to floats, then scale it into the
        // adjacent 24-word buffer for the single biquad section.
        let first = self.memory.changes.len();
        self.pipeline(0x1180_8520, 2, 12, &[])?;
        self.until(0x1180_8536)?;
        ensure!(
            self.regs.read(false, 8)? == sp + 8 && self.regs.read(false, 9)? == sp + 104,
            "wrong DSP FM gain buffers"
        );
        self.pipeline(
            0x1180_8560,
            2,
            12,
            &[(0x1180_854e, 0x6c66), (0x1180_8550, 0x1480_1afc)],
        )?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(sp + 8..sp + 200),
            "incomplete DSP FM input"
        );
        self.until(0x1182_21c0)?;
        self.receive_biquad(filter)?;
        self.until(0x1180_85ac)?;
        let first = self.memory.changes.len();
        self.pipeline(0x1180_85c8, 2, 12, &[])?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(sp + 104..sp + 200)
                && self.bank::<24>(sp + 104)? == self.bank::<24>(sp + 200)?,
            "incomplete DSP FM biquad copy"
        );
        self.until(0x1182_4200)?;
        self.call_24200()?;
        self.until(0x1180_85f8)?;
        let output = self.fm_fir(sp + 424)?;
        self.fm_decimate(output)?;
        self.fm_gate(sp)
    }

    fn fm_decimate(&mut self, output: u32) -> Result<()> {
        ensure!(
            self.pc == 0x1180_8608 && output.checked_add(64).is_some(),
            "wrong DSP FM decimator entry"
        );
        let first = self.memory.changes.len();
        self.issue()?;
        // SPMASK initializes B5 only once. The parallel A3-to-B4 move
        // transfers every loaded halfword to the store side.
        self.pipeline(
            0x1180_8628,
            1,
            8,
            &[(0x1180_8618, 0xac66), (0x1180_8620, 0x1280_82fe)],
        )?;
        let samples = self.halfwords::<24>(output)?;
        let decimated = self.halfwords::<8>(output + 48)?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(output + 48..output + 64)
                && decimated.iter().eq(samples.iter().skip(2).step_by(3)),
            "incorrect DSP FM decimation"
        );
        Ok(())
    }

    // The FM enable flag selects the receive filters. A separate gate,
    // the byte after the two band gates, controls the 24-float mix.
    fn fm_gate(&mut self, sp: u32) -> Result<()> {
        self.until(0x1180_8660)?;
        self.issue()?;
        // The first block on entering FM can bypass the copy entirely.
        if self.pc == 0x1180_8664 {
            return Ok(());
        }
        ensure!(self.pc == 0x1180_86e8, "unexpected DSP FM output path");
        let open = self.memory.load(0x1182_9da7, 1)? != 0;
        self.issue()?;
        self.issue()?;
        if !open {
            ensure!(self.pc == 0x1180_8710, "DSP FM gate failed to mute");
            return Ok(());
        }
        ensure!(
            self.pc == 0x1180_86f8
                && self.regs.read(true, 5)? == sp + 104
                && self.regs.read(false, 6)? == sp + 296,
            "wrong DSP FM mix buffers"
        );
        let first = self.memory.changes.len();
        self.pipeline(0x1180_8710, 2, 12, &[])?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(sp + 296..sp + 392)
                && self.bank::<24>(sp + 104)? == self.bank::<24>(sp + 296)?,
            "incomplete DSP FM mix"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    const SP: u32 = 0x1183_e310;
    const INPUT: u32 = 0x1182_ceb8;
    const HISTORY: u32 = 0x1183_3cf8;
    const TAPS: u32 = 0x1183_cca0;

    fn fm_input() -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_84ec,
                stack: SP,
                ..Trace::default()
            },
        )?;
        // Registers on entry to the first gain loop, after the mixer
        // has selected the third split input and its parameter block.
        for (reg, value) in [
            (8, INPUT),
            (9, SP + 8),
            (11, 0x1183_35a8),
            (13, 0x1182_9d92),
            (14, 0x1182_9da6),
            (16, 0x3000_0000),
            (17, 10),
        ] {
            cpu.regs.write(false, reg, value)?;
        }
        cpu.regs.write(true, 2, 0x1183_35b5)?;
        cpu.regs.write(true, 13, 0x1183_35b0)?;
        cpu.memory.store(0x1183_35b4, 1, 1)?;
        for (desc, taps, state, shape) in [
            (0x1183_372c, 0x1183_d358, 0x1183_4190, 0x0001_0018),
            (0x1183_3744, TAPS, HISTORY, 0x0021_0018),
        ] {
            for (offset, value) in [(0, taps), (4, state), (8, shape)] {
                cpu.memory.store(desc + offset, 4, u64::from(value))?;
            }
        }
        cpu.memory.store(INPUT, 4, 0x2000_0000)?;
        Ok(cpu)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn fm_impulse_preserves_the_full_window_and_decimation_phase()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = fm_input()?;
        // Distinct signed values in the 64 carried halfwords expose
        // short reloads or stale state in the second half of the FIR.
        let mut carry = [0; 64];
        for (i, value) in (0_u16..).zip(&mut carry) {
            *value = i.wrapping_mul(19_931).cast_signed();
            cpu.memory.store(
                HISTORY + 48 + 2 * u32::from(i),
                2,
                u64::from(value.cast_unsigned()),
            )?;
        }
        cpu.fm_mix()?;
        assert_eq!(cpu.pc, 0x1180_8710);
        assert_eq!(cpu.memory.load(SP + 8, 4)?, u64::from(0.25_f32.to_bits()));
        assert_eq!(cpu.halfwords::<64>(HISTORY)?, carry);
        let window = cpu.halfwords::<88>(HISTORY)?;
        let taps = cpu.halfwords::<33>(TAPS)?;
        let actual = cpu.halfwords::<24>(SP + 472)?;
        assert_eq!(window[64], 589);
        for (sample, row) in actual.iter().zip(window.array_windows::<65>()) {
            let mut sum = (1_i32 << 14) + i32::from(row[32]) * i32::from(taps[32]);
            for ((a, b), tap) in row.iter().zip(row.iter().rev()).zip(taps).take(32) {
                sum = sum.wrapping_add(i32::from(a.wrapping_add(*b)) * i32::from(tap));
            }
            assert_eq!(*sample, u16::try_from((sum >> 15) & 0xffff)?.cast_signed());
        }
        assert!(
            cpu.halfwords::<8>(SP + 520)?
                .iter()
                .eq(actual.iter().skip(2).step_by(3))
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn fm_gate_changes_only_the_mixed_samples() -> Result<(), Box<dyn std::error::Error>> {
        let mut muted = fm_input()?;
        let mut open = muted.clone();
        open.memory.store(0x1182_9da7, 1, 1)?;
        muted.fm_mix()?;
        open.fm_mix()?;
        let samples = muted.bank::<24>(SP + 104)?;
        assert!(samples.iter().any(|&word| word != 0));
        assert_eq!(open.bank::<24>(SP + 104)?, samples);
        assert_eq!(muted.bank::<24>(SP + 296)?, [0; 24]);
        assert_eq!(open.bank::<24>(SP + 296)?, samples);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn reject_damaged_fm_setup_descriptor_and_decimation() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut start = fm_input()?;
        start.memory.store(0x1182_9da7, 1, 1)?;
        for (addr, width) in [
            (0x1180_84f0, 4), // first loop count
            (0x1180_8538, 4), // protected input load
            (0x1183_374c, 4), // 65-tap filter shape
            (0x1180_8614, 4), // decimator load
            (0x1180_8620, 4), // destination setup
            (0x1180_8626, 2), // halfword store
            (0x1180_870e, 2), // gated mix store
        ] {
            let mut damaged = start.clone();
            damaged.memory.store(addr, width, 0)?;
            assert!(damaged.fm_mix().is_err(), "accepted FM damage at {addr:#x}");
        }
        Ok(())
    }
}
