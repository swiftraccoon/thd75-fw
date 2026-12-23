// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 equalizer initialization. The guest converts the level bytes
//! into gains, mixes rows of the cosine table and mirrors the result
//! around the centre tap. All inputs live in the startup snapshot.

use super::{Cpu, post::word};
use anyhow::{Result, ensure};

impl Cpu {
    fn interpolate(&mut self) -> Result<()> {
        // The guest expands five input levels with successively wider ramps.
        self.until(0x1181_f230)?;
        for count in [1, 2, 4, 8] {
            self.until(0x1181_f268)?;
            self.pipeline(0x1181_f294, 2, count, &[])?;
        }
        self.until(0x1181_f2e2)?;
        self.pipeline(0x1181_f2ec, 1, 1, &[])
    }

    fn mix_band(&mut self) -> Result<()> {
        // Accumulate 20 pairs. Gain and both stack pointers are masked.
        self.pipeline(
            0x1181_e3a8,
            2,
            20,
            &[
                (0x1181_e366, 0x2c67),
                (0x1181_e368, 0x0646),
                (0x1181_e36e, 0x2ce6),
                (0x1181_e370, 0x083d_005a),
                (0x1181_e396, 0x2e66),
                (0x1181_e398, 0x02bd_01a2),
            ],
        )
    }

    pub(super) fn equalizer(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let sp = self.regs.read(true, 15)?;
        let desc = self.regs.read(false, 4)?;
        let out = word(&self.memory, desc)?;
        let link = self.regs.read(true, 3)?;
        ensure!(
            self.pc == 0x1181_f040 && matches!(self.regs.read(true, 6)?, 1 | 3),
            "unsupported DSP EQ mode"
        );
        self.until(0x1181_f050)?;
        // Fill the 18 level bytes in nine pairs.
        self.pipeline(
            0x1181_f06c,
            1,
            9,
            &[
                (0x1181_f058, 0xaee7),
                (0x1181_f05a, 0xe347),
                (0x1181_f060, 0x0406),
                (0x1181_f062, 0x264f),
                (0x1181_f068, 0x9357),
            ],
        )?;
        if self.regs.read(true, 6)? == 3 {
            self.until(0x1181_f1a0)?;
            self.interpolate()?;
            self.until(0x1181_f100)?;
            self.pipeline(
                0x1181_f134,
                2,
                18,
                &[
                    (0x1181_f112, 0x2d66),
                    (0x1181_f114, 0xcb0e),
                    (0x1181_f116, 0x2ce6),
                    (0x1181_f118, 0xe2c7),
                ],
            )?;
        } else {
            self.until(0x1181_f14c)?;
            let count = self.regs.read(false, 20)?;
            ensure!(matches!(count, 10 | 18), "unexpected DSP band count");
            self.pipeline(0x1181_f170, 1, count, &[])?;
        }
        self.until(0x1181_e2c0)?;
        self.until(0x1181_e2d8)?;
        self.pipeline(
            0x1181_e2fa,
            1,
            10,
            &[
                (0x1181_e2ec, 0x2ce7),
                (0x1181_e2ee, 0x0346),
                (0x1181_e2f0, 0xa5c7),
            ],
        )?;
        let bands = self.regs.read(false, 0)?;
        ensure!(matches!(bands, 10 | 18), "unexpected DSP gain count");
        for _ in 0..bands {
            self.until(0x1181_e360)?;
            self.mix_band()?;
        }
        self.until(0x1181_e3d2)?;
        let first = self.memory.changes.len();
        // Leading zero, 40 taps in reverse, then 39 forward.
        self.pipeline(
            0x1181_e3f4,
            2,
            20,
            &[(0x1181_e3e4, 0x2c67), (0x1181_e3e6, 0x7346)],
        )?;
        self.until(0x1181_e404)?;
        self.pipeline(0x1181_e414, 2, 19, &[])?;
        self.until(link)?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && out.checked_add(320).is_some()
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(first)
                    .map(|&(a, _)| a)
                    .eq(out..out + 320),
            "unexpected DSP filter stores"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{engine::BASE, initialized};
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn flat_equalizer_mirrors_the_sum_of_eighteen_bands() -> Result<(), Box<dyn std::error::Error>>
    {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
        let (mut cpu, _, _) = initialized(&data, BASE, &voice, &crate::dsp::ambe::erased())?;
        cpu.start_tasks()?;
        assert!(cpu.ddr()?.returned());
        cpu.table_setup()?;
        cpu.until(0xc203_5b88)?;
        cpu.channel_setup()?;
        cpu.until(0x1181_f040)?;
        let out = word(&cpu.memory, cpu.regs.read(false, 4)?)?;
        assert_eq!(out, 0x1183_3ef0);
        cpu.equalizer()?;
        assert_eq!(word(&cpu.memory, out)?, 0);
        for i in 1..80_u32 {
            let mut sum = 0.0_f64;
            for band in 0..18 {
                let at = 0x1182_a7e8 + 4 * (40 * band + i.abs_diff(40));
                sum += f64::from(f32::from_bits(word(&cpu.memory, at)?));
            }
            let actual = f64::from(f32::from_bits(word(&cpu.memory, out + 4 * i)?));
            assert!((actual - sum).abs() < 2e-7, "tap {i} {actual} vs {sum}");
        }
        Ok(())
    }
}
