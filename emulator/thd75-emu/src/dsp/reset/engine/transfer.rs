// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Address generation for compact pushes, pops and wide transfers.

use super::{Access, Cpu};
use anyhow::{Result, bail, ensure};

impl Cpu {
    pub(super) fn stack(&mut self, op: u32) -> Result<()> {
        let sp = self.regs.read(true, 15)?;
        let width = if op & 0x8000 != 0 { 8 } else { 4 };
        let step = width * (1 + ((op >> 13) & 1));
        let load = op & 0x4000 != 0;
        let addr = if load { sp.wrapping_add(step) } else { sp };
        self.next
            .write(true, 15, if load { addr } else { sp.wrapping_sub(step) })?;
        self.access(
            addr,
            width as usize,
            op & 0x1000 != 0,
            (op >> 7) & 15,
            load,
            Access::Aligned,
        )
    }

    pub(super) fn transfer(&mut self, op: u32) -> Result<()> {
        let path = op & 0x80 != 0;
        let reg = op >> 18 & 31;
        let base = self.regs.read(path, reg)?;
        let index = op >> 13 & 31;
        let mode = op >> 9 & 15;
        let kind = op >> 4 & 7;
        let extended = op & 0x100 != 0;
        let unaligned = extended && matches!(kind, 2 | 3 | 5 | 7);
        let (width, load) = match (extended, kind) {
            (false, 0 | 4) => (2, true),
            (false, 1 | 2) => (1, true), // LDBU or sign-extending LDB
            (false, 3) => (1, false),
            (false, 5) => (2, false),
            (false, 6) | (true, 3) => (4, true),
            (false, 7) | (true, 5) => (4, false),
            (true, 2 | 6) => (8, true),
            (true, 4 | 7) => (8, false),
            _ => bail!("unmodeled load/store type {kind}"),
        };
        // Nonaligned doublewords use the low bit of the register
        // pair field to select byte or doubleword displacement units.
        let scale = if unaligned && matches!(kind, 2 | 7) && op & 0x80_0000 == 0 {
            1
        } else {
            width
        };
        let offset = if mode & 4 == 0 {
            index
        } else {
            self.regs.read(path, index)?
        }
        .wrapping_mul(scale);
        let modified = if mode & 1 == 0 {
            base.wrapping_sub(offset)
        } else {
            base.wrapping_add(offset)
        };
        ensure!(mode & 0xa != 2, "reserved addressing mode");
        if mode & 8 != 0 {
            self.next.write(path, reg, modified)?;
        }
        let address = if mode & 0xa == 10 { base } else { modified };
        let access = if unaligned {
            Access::Nonaligned
        } else if !extended && kind == 2 {
            Access::SignedByte
        } else if !extended && kind == 4 {
            Access::SignedHalfword
        } else {
            Access::Aligned
        };
        self.access(
            address,
            width as usize,
            op & 2 != 0,
            op >> 23 & 31,
            load,
            access,
        )
    }
}
