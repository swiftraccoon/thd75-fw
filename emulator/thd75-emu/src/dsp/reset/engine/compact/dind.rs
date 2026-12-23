// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact indexed load/store forms (SPRUFE8B Figures C-10 and C-11).

use super::{Access, Cpu, Op, dsz};
use anyhow::Result;

// Dind and DindDW share bits 11:10 = 01 and bits 2:1 = 10.
// DSZ bit 18 and the sz bit select the primary or secondary size.
pub(super) const fn is_dind(op: u32) -> bool {
    op & 0x0c06 == 0x0404
}

impl Cpu {
    pub(super) fn dind_form(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let rs = (insn.header & 0x8_0000) >> 15;
        let t = op & 0x1000 != 0;
        let secondary = op & 0x200 != 0;
        let ptr = (op >> 7) & 3;
        let load = op & 8 != 0;
        let s = op & 1 != 0;
        let index = (op >> 13) | rs;
        let base_reg = 4 + ptr;
        let base = self.regs.read(s, base_reg)?;
        let offset = self.regs.read(s, index)?;
        if dsz(insn) & 4 != 0 && !secondary {
            // DindDW (Figure C-11): na selects an unscaled byte offset
            // and a nonaligned doubleword; aligned offsets scale by eight.
            let na = op & 0x10 != 0;
            let pair = (((op >> 5) & 3) << 1) | rs;
            let address = base.wrapping_add(if na { offset } else { offset.wrapping_mul(8) });
            return self.access(
                address,
                8,
                t,
                pair,
                load,
                if na {
                    Access::Nonaligned
                } else {
                    Access::Aligned
                },
            );
        }
        // Dind secondary sizes follow Table 3-15; DSZ 4..7 select word,
        // signed byte, nonaligned word and signed halfword.
        let (width, scale, mode) = match (secondary, dsz(insn)) {
            (false, _) | (true, 4) => (4_usize, 4_u32, Access::Aligned),
            (true, 0) => (1, 1, Access::Aligned),
            (true, 1 | 5) => (
                1,
                1,
                if load {
                    Access::SignedByte
                } else {
                    Access::Aligned
                },
            ),
            (true, 2) => (2, 2, Access::Aligned),
            (true, 3 | 7) => (
                2,
                2,
                if load {
                    Access::SignedHalfword
                } else {
                    Access::Aligned
                },
            ),
            (true, _) => (4, 4, Access::Nonaligned),
        };
        let data_reg = ((op >> 4) & 7) | rs;
        let address = base.wrapping_add(offset.wrapping_mul(scale));
        self.access(address, width, t, data_reg, load, mode)
    }
}
