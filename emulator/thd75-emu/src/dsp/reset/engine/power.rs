// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Double-precision operations used by the V1.03 logarithm and
//! exponential helpers. Most of each polynomial runs in single precision.

use super::{Cpu, Load};
use anyhow::{Result, ensure};

const fn log_site(pc: u32) -> u32 {
    // The receive gain helper and the startup logarithm share
    // the same double-precision instruction sites, 0x300 apart.
    // Two earlier entries issue SPDP and RCPDP before joining.
    match pc {
        0x1181_ea40 | 0x1181_ea60 => 0x1181_ed80,
        0x1181_ea50 | 0x1181_ea70 => 0x1181_ed88,
        0x1181_ea80..=0x1181_ebb0 => pc + 0x300,
        _ => pc,
    }
}

impl Cpu {
    // TI SPRUFE8B Tables 4-16, 4-19. Arithmetic reads the upper
    // word one cycle later (two for the first source of MPYDP).
    // A preceding doubleword producer can still have that half in
    // flight while the low half is already visible.
    fn double_input(&self, b: bool, reg: u32, delay: u32) -> Result<f64> {
        let lo = u64::from(self.regs.read(b, reg)?);
        let hi = u64::from(self.regs.read(b, reg + 1)?);
        let hi = self
            .loads
            .iter()
            .filter(|l| l.bank == b && l.reg == reg + 1 && l.due <= self.clock + delay)
            .max_by_key(|l| l.due)
            .map_or(hi, |l| l.value);
        let value = f64::from_bits(lo | (hi << 32));
        ensure!(value.is_finite(), "unsupported DSP double operand");
        // SPRUFE8B, MPYDP p. 318. The gain calculation at 0x1181EAC0
        // can read a nonzero A8 before INTDP supplies a zero A9.
        // A denormalized source contributes signed zero. As in the
        // single-precision path we do not model status bits.
        Ok(if value.is_subnormal() {
            0.0_f64.copysign(value)
        } else {
            value
        })
    }

    fn put_double(&mut self, b: bool, dst: u32, value: f64, low_delay: u32) -> Result<()> {
        ensure!(
            value.is_finite() && !value.is_subnormal(),
            "unsupported DSP double result"
        );
        for i in 0..2 {
            self.loads.push_back(Load {
                due: self.clock + low_delay + i,
                bank: b,
                reg: dst + i,
                pair: false,
                value: (value.to_bits() >> (32 * i)) & 0xffff_ffff,
            });
        }
        Ok(())
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "DPSP explicitly rounds binary64 to binary32"
    )]
    pub(super) fn power_op(&mut self, pc: u32, op: u32) -> Result<bool> {
        let b = op & 2 != 0;
        let dst = op >> 23 & 31;
        let rhs = op >> 18 & 31;
        let lhs = op >> 13 & 31;
        match (log_site(pc), op) {
            (0x1181_9328, 0x0440_00a0)
            | (0x1181_ed80, 0x0010_00a0)
            | (0x1181_ee84, 0x0210_00a2)
            | (0x1181_ea0c, 0x0310_00a2) => {
                let x = f32::from_bits(self.regs.read(b, rhs)?);
                self.put_double(b, dst, f64::from(x), 1)?;
            }
            (0x1181_ed88, 0x0304_0b60) => {
                // RCPDP provides an estimate. The following CLR keeps
                // only three fraction bits for the log table index.
                let x = self.double_input(false, 0, 1)?;
                ensure!(x.is_normal(), "invalid DSP reciprocal");
                self.put_double(
                    false,
                    6,
                    f64::from_bits(x.recip().to_bits() & (u64::MAX << 44)),
                    1,
                )?;
            }
            (0x1181_edac, 0x040c_0738) => {
                self.put_double(
                    false,
                    8,
                    f64::from(self.regs.read(false, 3)?.cast_signed()),
                    4,
                )?;
            }
            (0x1181_9314, 0x0414_75f0) => {
                let x = f64::from(f32::from_bits(self.regs.read(false, 3)?));
                let y = f64::from(f32::from_bits(self.regs.read(true, 5)?));
                self.put_double(false, 8, x * y, 4)?;
            }
            (0x1181_9324, 0x0220_65b0) | (0x1181_9330, 0x0210_b5b2) => {
                let x = f64::from(f32::from_bits(self.regs.read(b, lhs)?));
                let y = self.double_input(false, rhs, 1)?;
                self.put_double(b, dst, x * y, 6)?;
            }
            (0x1181_9348, 0x0310_9700)
            | (0x1181_935c, 0x0220_c700)
            | (0x1181_ed94, 0x0018_0700)
            | (0x1181_edc0, 0x0411_1700)
            | (0x1181_ee14, 0x0300_d700)
            | (0x1181_ee34, 0x0300_c702)
            | (0x1181_e9f4, 0x0208_8700)
            | (0x1181_ea28, 0x0218_9700) => {
                let x = self.double_input(b, lhs, 2)?;
                let y = self.double_input(b ^ (op & 0x1000 != 0), rhs, 1)?;
                self.put_double(b, dst, x * y, 9)?;
            }
            (0x1181_931c, 0x0420_c338)
            | (0x1181_9340, 0x0210_d3ba)
            | (0x1181_edbc, 0x0318_13ba)
            | (0x1181_edf4, 0x0320_c338) => {
                let x = self.double_input(false, lhs, 1)?;
                let y = self.double_input(b, rhs, 1)?;
                self.put_double(b, dst, x - y, 6)?;
            }
            (0x1181_ee6c, 0x0318_d318)
            | (0x1181_ee88, 0x0310_d318)
            | (0x1181_ea10, 0x0320_c31a) => {
                let x = self.double_input(b, lhs, 1)?;
                let y = self.double_input(true, rhs, 1)?;
                self.put_double(b, dst, x + y, 6)?;
            }
            (0x1181_eddc, 0x029c_c13a)
            | (0x1181_ee48, 0x0484_013a)
            | (0x1181_eeb0, 0x021c_c138)
            | (0x1181_ea34 | 0x1181_9364, 0x0214_8138) => {
                let x = self.double_input(b, rhs - 1, 0)? as f32;
                self.loads.push_back(Load {
                    due: self.clock + 4,
                    bank: b,
                    reg: dst,
                    pair: false,
                    value: u64::from(x.to_bits()),
                });
            }
            (0x1181_ed84, 0x0000_04fa)
            | (0x1181_ed98, 0x0300_04fa)
            | (0x1181_ede0, 0x0300_04f8)
            | (0x1181_e93c | 0x1181_ea04, 0x0400_04fa)
            | (0x1181_e940 | 0x1182_51b4, 0x0200_04fa) => {
                self.next.write(b, dst, 0)?;
                self.next.write(b, dst + 1, 0)?;
            }
            (0x1181_ea20, 0x0214_957a) => {
                let sum =
                    u64::from(self.regs.read(true, 4)?) + u64::from(self.regs.read(false, 5)?);
                self.next
                    .write(true, 4, u32::try_from(sum & 0xffff_ffff)?)?;
                self.next.write(true, 5, u32::try_from(sum >> 32)?)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    #[test]
    fn gain_multiply_flushes_signed_subnormal_sources_before_multiplication()
    -> Result<(), Box<dyn std::error::Error>> {
        // A8 held this pointer during a 12 kHz input on band B. A
        // multiplier of 2^1023 makes any surviving fraction bits
        // visible in a normal product, even if results flush to zero.
        for sign in [0, 0x8000_0000] {
            let mut cpu = Cpu::start(&[], &Trace::default())?;
            cpu.regs.write(false, 8, 0x1183_a950)?;
            cpu.regs.write(false, 9, sign)?;
            cpu.regs.write(true, 5, 0x7fe0_0000)?;
            assert!(cpu.power_op(0x1181_eac0, 0x0411_1700)?);
            cpu.clock += 10;
            cpu.retire()?;
            assert_eq!(cpu.regs.read(false, 8)?, 0);
            assert_eq!(cpu.regs.read(false, 9)?, sign);
            cpu.check_loop_entry()?;
        }
        Ok(())
    }

    #[test]
    fn multiply_uses_the_pending_high_half_of_an_intdp_result()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(&[], &Trace::default())?;
        cpu.regs.write(false, 3, (-4_i32).cast_unsigned())?;
        cpu.regs.write(true, 5, 0x3fe0_0000)?;
        assert!(cpu.power_op(0x1181_edac, 0x040c_0738)?);
        cpu.clock += 4;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 9)?, 0);
        assert!(cpu.power_op(0x1181_edc0, 0x0411_1700)?);
        cpu.clock += 9;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 9)?, 0xc010_0000);
        cpu.clock += 1;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 9)?, 0xc000_0000);
        Ok(cpu.check_loop_entry()?)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn guest_gain_and_division_match_reference_values() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let cpu = Cpu::start(
            &data,
            &Trace {
                stack: 0x1183_6650,
                link: 0x1181_c1a0,
                target: 0x1182_1680,
                ..Trace::default()
            },
        )?;
        for exponent in [-1.0, -0.25, 0.0, 0.1, 0.225, 1.0_f32] {
            let mut gain = cpu.clone();
            gain.regs.write(false, 4, 10.0_f32.to_bits())?;
            gain.regs.write(true, 4, exponent.to_bits())?;
            gain.until(0x1181_c1a0)?;
            gain.check_loop_entry()?;
            assert_eq!(gain.regs.read(true, 15)?, 0x1183_6650);
            let actual = f32::from_bits(gain.regs.read(false, 4)?);
            let expected = 10.0_f32.powf(exponent);
            assert!(
                (actual - expected).abs() < expected * 1e-6,
                "10^{exponent} gave {actual}"
            );
            gain.pc = 0x1181_9100;
            gain.regs.write(false, 4, 1.0_f32.to_bits())?;
            gain.regs.write(true, 4, actual.to_bits())?;
            gain.until(0x1181_c1a0)?;
            gain.check_loop_entry()?;
            assert_eq!(gain.regs.read(false, 4)?, actual.recip().to_bits());
        }
        Ok(())
    }
}
