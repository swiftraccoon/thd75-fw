// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Modes 4 through 7 multiply two blocks of 24 single-precision samples.

use super::Cpu;
use anyhow::{Result, ensure};

// SPLOOPD marker PC, primary caller link, and the two shared second inputs.
const MARKER: u32 = 0x1182_5448;
const LINK: u32 = 0x1181_3194;
const SECOND: [u32; 2] = [0x1182_d2c8, 0x1182_d328];

impl Cpu {
    pub(super) fn channel_product(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let input = self.regs.read(false, 3)?;
        let output = self.regs.read(false, 4)?;
        let second = self.regs.read(false, 6)?;
        let sp = self.regs.read(true, 15)?;
        let link = self.regs.read(true, 3)?;
        let buffers = match link {
            LINK | 0x1181_34f8 | 0x1181_7e74 => {
                sp.checked_add(8) == Some(input)
                    && input.checked_add(96) == Some(output)
                    && SECOND.contains(&second)
            }
            // Both sideband oscillators write at SP+8. The following
            // product consumes that before the next oscillator can run.
            0x1181_3660 | 0x1181_3690 => {
                sp.checked_add(104) == Some(input)
                    && sp.checked_add(200) == Some(output)
                    && sp.checked_add(8) == Some(second)
            }
            0x1181_7fd8 | 0x1181_7ff8 => {
                let delta = if link == 0x1181_7fd8 { 0 } else { 96 };
                sp.checked_add(200 + delta) == Some(input)
                    && sp.checked_add(8 + delta) == Some(output)
                    && sp.checked_add(392) == Some(second)
            }
            _ => false,
        };
        ensure!(
            self.pc == MARKER
                && buffers
                && input.checked_add(104).is_some()
                && second.checked_add(104).is_some()
                && output.checked_add(104).is_some()
                && self.regs.read(true, 6)? == 24
                && self.regs.read(true, 4)? == 5,
            "wrong DSP receiver product arguments"
        );
        // MVC B4,ILC issues beside SPLOOPD 4. Its five counts plus
        // the initial group cover six groups of four products. SPMASK
        // sets A5/B5 once for the second input and B6/A3 for output.
        let first = self.memory.changes.len();
        self.pipeline(
            0x1182_54a0,
            4,
            6,
            &[
                (0x1182_5454, 0x2ce7),
                (0x1182_5456, 0xa346),
                (0x1182_5460, 0x0299_105a),
                (0x1182_5486, 0x2ce6),
                (0x1182_5488, 0xd1c7),
                (0x1182_548a, 0x2c67),
                (0x1182_5490, 0x05b0),
            ],
        )?;
        ensure!(
            self.regs.read(true, 4)? == input + 96
                && self.regs.read(false, 4)? == input + 104
                && self.regs.read(false, 5)? == second + 96
                && self.regs.read(true, 5)? == second + 104,
            "incorrect DSP receiver product input strides"
        );
        ensure!(
            self.regs.read(true, 6)? == output + 96
                && self.regs.read(false, 3)? == output + 104
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(first)
                    .map(|&(addr, _)| addr)
                    .eq(output..output + 96),
            "incorrect DSP receiver product stores"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Cpu, LINK, MARKER, SECOND};
    use crate::dsp::reset::prefix::Trace;
    use anyhow::{Context as _, Result};
    use std::{env, path::PathBuf};

    const SP: u32 = 0x1183_e2b8;
    const INPUT: u32 = SP + 8;
    const OUTPUT: u32 = SP + 104;

    fn at_product(second: u32) -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_5440,
                stack: SP,
                link: LINK,
                table: OUTPUT,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 4, INPUT)?;
        cpu.regs.write(false, 6, second)?;
        cpu.regs.write(true, 6, 24)?;
        cpu.until(MARKER)?;
        Ok(cpu)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_product_preserves_lane_order_and_rounds_each_multiply()
    -> Result<(), Box<dyn std::error::Error>> {
        for second in SECOND {
            let mut cpu = at_product(second)?;
            // Distinct operands and alternating signs expose any swapped
            // doublewords or stale registers between overlapping groups.
            let mut expected = [0; 24];
            for (i, result) in (0_u32..).zip(&mut expected) {
                let x = f32::from_bits(0x3f80_0001 + i * 0x0001_0101);
                let y = f32::from_bits((i << 31) | (0x3eaa_aaab + i * 0x0002_0003));
                cpu.memory.store(INPUT + 4 * i, 4, u64::from(x.to_bits()))?;
                cpu.memory
                    .store(second + 4 * i, 4, u64::from(y.to_bits()))?;
                *result = (x * y).to_bits();
            }
            cpu.channel_product()?;
            assert_eq!(cpu.bank::<24>(OUTPUT)?, expected);
            cpu.until(LINK)?;
            assert_eq!(cpu.regs.read(true, 15)?, SP);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn mode_five_products_use_the_callers_input_and_destination()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        // Start on each caller's argument setup packet to check both
        // its link and the operand order entering the multiply helper.
        for (target, link, x, y, dest) in [
            (0x1181_34ea, 0x1181_34f8, SP + 8, 0x1182_d328, SP + 104),
            (0x1181_364c, 0x1181_3660, SP + 104, SP + 8, SP + 200),
            (0x1181_3680, 0x1181_3690, SP + 104, SP + 8, SP + 200),
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target,
                    stack: SP,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 17, 0x1182_d328)?;
            let mut expected = [0; 24];
            for (i, result) in (0_u32..).zip(&mut expected) {
                let a = f32::from_bits(((i >> 1) << 31) | (0x3f11_7123 + i * 0x0105));
                let b = f32::from_bits((i << 31) | (0x3f5b_4107 + i * 0x0301));
                cpu.memory.store(x + 4 * i, 4, u64::from(a.to_bits()))?;
                cpu.memory.store(y + 4 * i, 4, u64::from(b.to_bits()))?;
                *result = (a * b).to_bits();
            }
            cpu.until(MARKER)?;
            assert_eq!(cpu.regs.read(true, 3)?, link);
            cpu.channel_product()?;
            assert_eq!(cpu.bank::<24>(dest)?, expected, "caller {link:#x}");
            cpu.until(link)?;
            assert_eq!(cpu.regs.read(true, 15)?, SP);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_product_rejects_wrong_size_mask_and_missing_store()
    -> Result<(), Box<dyn std::error::Error>> {
        let start = at_product(0x1182_d328)?;
        for (bank, reg, value) in [(true, 6, 23), (true, 4, 4), (false, 6, 0x1182_d330)] {
            let mut invalid = start.clone();
            invalid.regs.write(bank, reg, value)?;
            let before = invalid.memory.changes.len();
            assert!(
                invalid.channel_product().is_err(),
                "accepted invalid arguments"
            );
            assert_eq!(invalid.memory.changes.len(), before);
        }
        for (addr, width) in [(0x1182_5454, 2), (0x1182_5496, 2), (0x1182_5498, 4)] {
            let mut damaged = start.clone();
            damaged.memory.store(addr, width, 0)?;
            assert!(
                damaged.channel_product().is_err(),
                "accepted damage at {addr:#x}"
            );
        }
        Ok(())
    }
}
