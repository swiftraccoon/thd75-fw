// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The paired filters look up a signed Q15 sine and bias it by 0x4000.

use super::{CHANNELS, Cpu};
use anyhow::{Result, ensure};

// SPLOOPD marker PC, sine table byte address, and the three caller links.
const MARKER: u32 = 0x1182_01ba;
const SINE: u32 = 0x1182_bb70;
const FIRST: u32 = 0x1181_3174;
const ALTERNATE: u32 = 0x1181_34d8;
const SECOND: u32 = 0x1181_7e54;

impl Cpu {
    pub(super) fn channel_lookup(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let (filter, slot) = match self.regs.read(true, 3)? {
            FIRST | ALTERNATE => (0x1200, 392),
            SECOND => (0x12a8, 488),
            _ => anyhow::bail!("unknown DSP lookup caller"),
        };
        let desc = self.regs.read(false, 10)?;
        let output = self.regs.read(true, 4)?;
        let phase = self.regs.read(false, 6)?;
        let step = self.regs.read(true, 17)?;
        ensure!(
            self.pc == MARKER
                && CHANNELS.iter().any(|&base| base + filter == desc)
                && self.regs.read(false, 5)? == desc + 6
                && self.regs.read(true, 15)?.checked_add(slot) == Some(output)
                && output.checked_add(50).is_some()
                && self.regs.read(true, 6)? == 11
                && self.regs.read(false, 7)? == 24
                && self.regs.read(true, 8)? == SINE
                && self.regs.read(false, 4)? == 0x4000
                && u16::try_from(phase).is_ok()
                && u16::try_from(step).is_ok()
                && self.regs.read(true, 9)? == 2 * step,
            "wrong DSP lookup arguments"
        );
        // SPLOOPD 5 advances B18 by two phase steps for each pair.
        // SPMASK initializes the even and odd destinations and the bias.
        let first = self.memory.changes.len();
        self.pipeline(
            0x1182_0214,
            5,
            12,
            &[
                (0x1182_01cc, 0x000b_0000),
                (0x1182_01d0, 0x0813_805a),
                (0x1182_01ec, 0x0083_0000),
                (0x1182_01f0, 0x0340_c942),
                (0x1182_01f4, 0x2ce6),
                (0x1182_01f6, 0xf247),
                (0x1182_01fa, 0xac66),
                (0x1182_0200, 0x0840_8942),
            ],
        )?;
        ensure!(
            self.regs.read(true, 16)? == output + 48
                && self.regs.read(true, 6)? == output + 50
                && self.regs.read(true, 18)? == (phase + 24 * step) & 0xffff
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(first)
                    .map(|&(a, _)| a)
                    .eq(output..output + 48),
            "incorrect DSP lookup stores or phase advance"
        );
        // The guest uses an arithmetic shift then adds 0x4000. Flipping
        // the sign bit before a logical shift gives the same unsigned
        // halfword, including the rounding of negative odd values.
        for i in 0..24 {
            let index = ((phase + i * step) & 0xffff) >> 7;
            let value = self.memory.load(SINE + 2 * index, 2)?;
            ensure!(
                self.memory.load(output + 2 * i, 2)? == (value ^ 0x8000) >> 1,
                "incorrect DSP lookup sample {i}"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{packet::BASE, prefix::Trace};
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    // Start at SHR.S2 B4,1,B5. Bit 12 is clear, so A4 (the bias)
    // must not be read. Replace the loop marker with a parallel NOP
    // to exercise the final two halfword stores without a loop buffer.
    #[test]
    fn channel_lookup_uses_local_signed_shift_and_interleaves_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(
            &[0; 64],
            &Trace {
                target: BASE + 8,
                ..Trace::default()
            },
        )?;
        for (offset, op) in [
            (8, 0xe2c1_2e5b),
            (12, 0x09c0_56d6),
            (16, 0x3f45_0c6e),
            (28, 0xea82_0120),
        ] {
            cpu.memory.store(BASE + offset, 4, op)?;
        }
        let out = BASE + 32;
        cpu.regs.write(false, 4, 0x4000)?;
        for (reg, value) in [
            (4, (-3_i32).cast_unsigned()),
            (6, out + 2),
            (7, 0x4000),
            (16, out),
            (19, 0x1357),
        ] {
            cpu.regs.write(true, reg, value)?;
        }
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 5)?.cast_signed(), -2);
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.halfwords::<2>(out)?, [0x1357, 0x3ffe]);
        assert_eq!(cpu.regs.read(true, 16)?, out + 4);
        assert_eq!(cpu.regs.read(true, 6)?, out + 6);
        Ok(())
    }

    fn at_marker(link: u32, phase: u16, step: u16) -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let (desc, stack, output) = if link == SECOND {
            (0x1183_1850, 0x1183_e260, 0x1183_e448)
        } else {
            (0x1183_17a8, 0x1183_e2b8, 0x1183_e440)
        };
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_0120,
                stack,
                link,
                table: desc + 6,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 10, desc)?;
        cpu.regs.write(false, 6, 1)?;
        cpu.regs.write(true, 4, output)?;
        cpu.regs.write(true, 6, 24)?;
        for (offset, value) in [(0, step), (2, phase), (4, 1), (6, 12)] {
            cpu.memory.store(desc + 6 + offset, 2, u64::from(value))?;
        }
        cpu.until(MARKER)?;
        Ok(cpu)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_lookup_biases_both_lanes_and_wraps_the_phase()
    -> Result<(), Box<dyn std::error::Error>> {
        let phase = 0xff80_u16;
        let step = 0x12f_u16;
        for link in [FIRST, ALTERNATE, SECOND] {
            let mut cpu = at_marker(link, phase, step)?;
            let output = cpu.regs.read(true, 4)?;
            let state = cpu.regs.read(false, 5)?;
            let sample = |index: u16| index.wrapping_mul(13_157).cast_signed();
            for i in 0..512_u16 {
                cpu.memory.store(
                    SINE + 2 * u32::from(i),
                    2,
                    u64::from(sample(i).cast_unsigned()),
                )?;
            }
            let mut next = phase;
            let expected = std::array::from_fn(|_| {
                let value = sample(next >> 7);
                next = next.wrapping_add(step);
                0x4000 + (value >> 1)
            });
            cpu.channel_lookup()?;
            assert_eq!(cpu.halfwords::<24>(output)?, expected);
            cpu.until(link)?;
            assert_eq!(cpu.memory.load(state + 2, 2)?, u64::from(next));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_lookup_rejects_changed_mask_shift_or_missing_store()
    -> Result<(), Box<dyn std::error::Error>> {
        let start = at_marker(FIRST, 0xc000, 0x72)?;
        for (address, width, replacement) in [
            (0x1182_01cc, 4, 0x0007_0001),
            (0x1182_01f4, 2, 0x2c67),
            (0x1182_0208, 2, 0x5e5b),
            (0x1182_020c, 4, 0),
            (0x1182_0212, 2, 0x0c6e),
        ] {
            let mut cpu = start.clone();
            cpu.memory.store(address, width, replacement)?;
            assert!(
                cpu.channel_lookup().is_err(),
                "accepted damage at {address:#x}"
            );
        }
        Ok(())
    }
}
