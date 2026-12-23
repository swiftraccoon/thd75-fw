// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Signed PCM input to the floating point audio path.

use super::Cpu;
use anyhow::{Result, ensure};

impl Cpu {
    pub(super) fn eight_samples(&mut self) -> Result<()> {
        self.pcm_samples(8)
    }

    pub(super) fn pcm_samples(&mut self, samples: u32) -> Result<()> {
        ensure!(
            matches!((self.pc, samples), (0x1182_8360, 4 | 8) | (0x1182_6640, 24))
                && self.regs.read(false, 6)? == samples,
            "unexpected PCM conversion"
        );
        let link = self.regs.read(true, 3)?;
        self.until(0x1182_6646)?;
        // Each doubleword holds four samples. SPMASK puts the two
        // destination pointers and 2^-15 gain in the prologue only.
        self.pipeline(
            0x1182_66ac,
            2,
            samples / 4,
            &[
                (0x1182_6652, 0x2ce6),
                (0x1182_6654, 0x0727),
                (0x1182_6656, 0x2ee7),
                (0x1182_6658, 0x0661),
                (0x1182_665a, 0x7246),
                (0x1182_6660, 0x039b_7d8a),
            ],
        )?;
        self.until(link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn pcm_preserves_lane_order_and_signed_extremes() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_8360,
                ..Trace::default()
            },
        )?;
        let input = 0x1183_e4d8;
        let output = 0x1183_e398;
        let samples = [i16::MIN, 1, -2, i16::MAX, 0, -15368, 1023, -17];
        for (index, x) in (0..).zip(samples) {
            cpu.memory
                .store(input + 2 * index, 2, u64::from(x.cast_unsigned()))?;
        }
        cpu.regs.write(true, 3, 0x1180_7fa0)?;
        cpu.regs.write(false, 4, output)?;
        cpu.regs.write(true, 4, input)?;
        cpu.regs.write(false, 6, 8)?;
        let before = cpu.memory.changes.len();
        cpu.eight_samples()?;
        assert_eq!(cpu.memory.changes.len() - before, 32);
        for (index, x) in (0..).zip(samples) {
            assert_eq!(
                cpu.memory.load(output + 4 * index, 4)?,
                u64::from((f32::from(x) / 32768.0).to_bits()),
                "sample {index}"
            );
        }
        Ok(())
    }
}
