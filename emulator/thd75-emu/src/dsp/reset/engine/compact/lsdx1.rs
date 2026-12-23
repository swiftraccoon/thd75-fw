// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact `LSDx1` forms (SPRUFE8B Figure G-4).

use super::{Cpu, Op};
use anyhow::{Result, ensure};

// Bits 12:10 = 110, bits 6:5 = 11 and bits 2:1 = 11.
pub(super) const fn is_lsdx1(op: u32) -> bool {
    op & 0x1c66 == 0x1866
}

// MVK 0/1, SUB 0, ADD/SUB 1 and XOR 1 share the simple opfields.
pub(super) const fn is_simple(op: u32) -> bool {
    matches!((op >> 13) & 7, 0 | 1 | 2 | 3 | 5 | 7)
}

impl Cpu {
    pub(super) fn lsdx1_form(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let rs = (insn.header & 0x8_0000) >> 15;
        let unit = (op >> 3) & 3;
        ensure!(unit != 3, "unsupported compact G-4 unit");
        let dst = ((op >> 7) & 7) | rs;
        let b = op & 1 != 0;
        let value = match (op >> 13) & 7 {
            0 | 1 => u32::from((op >> 13) & 1 != 0),
            2 => {
                // Lx1/Sx1 SUB 0, src2, dst. Dx1 opfield 010 is reserved.
                ensure!(unit != 2, "unsupported compact Dx1 opfield");
                0_u32.wrapping_sub(self.regs.read(b, dst)?)
            }
            // Lx1/Sx1 ADD -1 and Dx1 SUB src2,1,dst both subtract one.
            3 => self.regs.read(b, dst)?.wrapping_sub(1),
            5 => self.regs.read(b, dst)?.wrapping_add(1),
            _ => self.regs.read(b, dst)? ^ 1,
        };
        self.next.write(b, dst, value)
    }
}
