// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Single-precision arithmetic for the C674x startup tables and audio.
//! Model the rounding selectors used by SPINT. Status flags are omitted.

use super::{Cpu, Load};
use anyhow::{Result, bail, ensure};

// TI SPRUFE8B, ADDSP and MPYSP. Keep the sign when flushing subnormals.
// Each stage rounds to f32 independently, including multiply then add.
const fn flush(x: f32) -> f32 {
    if x.is_subnormal() {
        0.0_f32.copysign(x)
    } else {
        x
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "SPINT rounds first and saturates at the signed endpoints"
)]
const fn spint(x: f32, mode: u32) -> u32 {
    // SPRUFE8B Table 2-25. The FADCR selectors are per .L unit.
    let rounded = match mode {
        1 => x.trunc(),
        2 => x.ceil(),
        3 => x.floor(),
        _ => x.round_ties_even(),
    };
    (rounded as i32).cast_unsigned()
}

impl Cpu {
    #[expect(
        clippy::cast_precision_loss,
        reason = "INTSP and INTSPU round integer operands to binary32"
    )]
    pub(super) fn single(&mut self, op: u32, b: bool, dst: u32) -> Result<()> {
        let code = op & 0xffc;
        let lhs = op >> 13 & 31;
        let rhs = op >> 18 & 31;
        let cross = b ^ (op & 0x1000 != 0);
        // The alternate .L SUBSP takes src1 from the cross path. The
        // alternate .S form exchanges the operands instead.
        let (left, right) = if code == 0x2b8 {
            (cross, b)
        } else {
            (b, cross)
        };
        let raw = self.regs.read(right, rhs)?;
        let value = if code == 0x958 || code == 0x938 {
            ensure!(lhs == 0, "invalid integer conversion");
            if code == 0x958 {
                raw.cast_signed() as f32
            } else {
                raw as f32
            }
            .to_bits()
        } else {
            let x = flush(f32::from_bits(self.regs.read(left, lhs)?));
            let y = flush(f32::from_bits(raw));
            ensure!(!y.is_nan(), "NaN DSP source");
            if code == 0xfa0 {
                // RSQRSP supplies the eight-bit estimate only. V1.03
                // issues both refinement steps itself at 0x118251A0.
                ensure!(lhs == 0 && y >= 0.0, "unsupported RSQRSP input");
                let seed = y.sqrt().recip();
                return self.next.write(b, dst, seed.to_bits() & !0x7fff);
            }
            if code == 0xf60 {
                // RCPSP is a one-cycle estimate. Retain eight fraction
                // bits in the seed. Refinement steps run in guest code.
                ensure!(lhs == 0, "unsupported RCPSP input");
                let seed = flush(y.recip());
                return self.next.write(b, dst, seed.to_bits() & !0x7fff);
            }
            if matches!(code, 0xea0 | 0xe60 | 0xe20) {
                ensure!(x.is_finite(), "nonfinite DSP comparison");
                let value = if code == 0xea0 {
                    x < y
                } else if code == 0xe60 {
                    x > y
                } else {
                    x.to_bits() == y.to_bits() || (x == 0.0 && y == 0.0)
                };
                return self.next.write(b, dst, u32::from(value));
            }
            if matches!(code, 0x158 | 0x178) {
                ensure!(lhs == 0, "invalid SPINT operand");
                let mode = self.regs.fadcr >> if b { 25 } else { 9 };
                spint(y, if code == 0x178 { 1 } else { mode & 3 })
            } else {
                let result = match code {
                    0xe00 => x * y,
                    0x218 | 0xe18 => x + y,
                    0x238 | 0x2b8 | 0xe38 => x - y,
                    0xeb8 => y - x,
                    _ => bail!("unknown floating operation"),
                };
                ensure!(!result.is_nan(), "NaN DSP result");
                flush(result).to_bits()
            }
        };
        self.loads.push_back(Load {
            due: self.clock + 4,
            bank: b,
            reg: dst,
            pair: false,
            value: u64::from(value),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;

    #[test]
    fn rsqrsp_writes_the_seed_in_one_cycle() -> Result<(), Box<dyn std::error::Error>> {
        const PC: u32 = 0x1180_0000;
        let mut cpu = Cpu::start(
            &[0; 32],
            &Trace {
                target: PC,
                ..Trace::default()
            },
        )?;
        // SPRUFE8B pp. 420–421. The first two rows are .S1 A1,A2 and
        // .S2X A1,B2. The latter must leave refinement to the guest.
        for (cross, input, expected) in [
            (false, 0x4080_0000, 0x3f00_0000),
            (true, 0x4109_999a, 0x3eae_8000),
            (false, 0, 0x7f80_0000),
            (false, 0x8000_0000, 0xff80_0000),
            (false, 1, 0x7f80_0000),
            (false, 0x8000_0001, 0xff80_0000),
            (false, 0x7f80_0000, 0),
        ] {
            cpu.pc = PC;
            cpu.memory
                .store(PC, 4, if cross { 0x0104_1fa2 } else { 0x0104_0fa0 })?;
            cpu.regs.write(false, 1, input)?;
            let before = cpu.clock;
            cpu.issue()?;
            assert_eq!(cpu.clock, before + 1);
            assert_eq!(cpu.regs.read(cross, 2)?, expected);
            assert!(cpu.loads.is_empty());
        }
        // NaN results and status flags are outside this model.
        cpu.pc = PC;
        cpu.regs.write(false, 1, (-1.0_f32).to_bits())?;
        let error = cpu
            .issue()
            .err()
            .context("accepted a negative RSQRSP input")?;
        assert_eq!(error.root_cause().to_string(), "unsupported RSQRSP input");
        Ok(())
    }

    #[test]
    fn conversion_modes_saturate_and_keep_even_ties() -> Result<(), Box<dyn std::error::Error>> {
        let modes = [0_u32, 1, 2, 3];
        for (x, expected) in [
            (2.5, [2, 2, 3, 2]),
            (-3.5, [-4, -3, -3, -4]),
            (-2.5, [-2, -2, -2, -3]),
            (2_147_483_648.0, [i32::MAX; 4]),
            (-2_147_483_648.0, [i32::MIN; 4]),
        ] {
            let expected = expected
                .get(..modes.len())
                .ok_or("short expected conversion list")?;
            let actual = modes.map(|mode| spint(x, mode).cast_signed());
            assert_eq!(actual, expected);
        }
        assert_eq!(
            flush(f32::from_bits(0x8000_0001)).to_bits(),
            (-0.0_f32).to_bits()
        );
        Ok(())
    }
}
