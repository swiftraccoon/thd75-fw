// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Additional compact forms used by the channel and mixer initializers.

use super::{Access, Cpu, Op, dsz};
use anyhow::Result;

impl Cpu {
    // None delegates to the rest of the compact decoder. Predicated
    // operations return Some(false) when no register was written.
    pub(super) fn mixer_form(&mut self, insn: Op) -> Result<Option<bool>> {
        let op = insn.bits;
        let b = op & 1 != 0;
        match op {
            // ADD.D2X writes back to its first source, unlike ADD.L2X.
            0xf237 | 0xb237 => {
                let dst = op >> 13;
                self.next.write(
                    true,
                    dst,
                    self.regs
                        .read(true, dst)?
                        .wrapping_add(self.regs.read(false, 4)?),
                )?;
            }
            // DSZ=4 pairs a primary doubleword store with a secondary
            // word load from the same address in the next execute packet.
            0x9044 | 0x0a3c if dsz(insn) == 4 => {
                let load = op == 0x0a3c;
                self.access(
                    self.regs.read(false, 4)?.wrapping_add(32),
                    if load { 4 } else { 8 },
                    !load,
                    if load { 3 } else { 4 },
                    load,
                    Access::Aligned,
                )?;
            }
            // RS selects A19:A18. The pointer remains in A4 or B4.
            0x0035 | 0x0835 | 0x0834 | 0x0034 if dsz(insn) == 4 && insn.header & 0x8_0000 != 0 => {
                self.access(
                    self.regs.read(b, 4)?.wrapping_add(op >> 8 & 8),
                    8,
                    false,
                    18,
                    false,
                    Access::Nonaligned,
                )?;
            }
            0x6674 if dsz(insn) == 0 => self.access(
                self.regs
                    .read(false, 4)?
                    .wrapping_add(self.regs.read(false, 3)?),
                1,
                false,
                7,
                false,
                Access::Aligned,
            )?,
            0xd9e2 => self
                .next
                .write(false, 6, self.regs.read(false, 3)? & 0xff)?,
            0x28f7 if self.regs.read(false, 0)? != 0 => self.next.write(true, 1, 1)?,
            0x0be6 if self.regs.read(false, 0)? != 0 => self.next.write(false, 7, 0)?,
            0xe86e if self.regs.read(true, 0)? == 0 => self.next.write(false, 0, 1)?,
            0x08e7 if self.regs.read(false, 0)? != 0 => self.next.write(true, 1, 0)?,
            0x08e7 | 0xe86e | 0x0be6 | 0x28f7 => return Ok(Some(false)),
            0xda23 => self
                .next
                .write(true, 4, self.regs.read(true, 4)? | (1 << 30))?,
            0x81a2 => self.next.write(false, 3, self.regs.read(false, 3)? | 16)?,
            _ => return Ok(None),
        }
        Ok(Some(true))
    }
}
