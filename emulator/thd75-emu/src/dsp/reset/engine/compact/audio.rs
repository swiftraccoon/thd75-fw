// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact instructions used in the input, filter and gain loops.

use super::{Access, Cpu, Op, signed};
use anyhow::Result;

impl Cpu {
    pub(super) fn audio_form(&mut self, insn: Op) -> Result<bool> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let src = op >> 7 & 7;
        match op {
            0xc1c2 if insn.header & 0x8000 == 0 => {
                self.next.write(false, 3, self.regs.read(false, 3)? & !64)?;
            }
            0xc6b6 => self
                .next
                .write(false, 5, self.regs.read(true, 15)?.wrapping_add(24))?,
            0x8636 => self
                .next
                .write(false, 4, self.regs.read(true, 15)?.wrapping_add(16))?,
            // ADDAW (SPRUFE8B Figure C-18, Dx5) from SP. The high
            // register bit applies to the destination, never to SP.
            0x1cb6 | 0x1eb7 | 0x5f37 | 0x5db6 | 0x5eb7 | 0x5e36 | 0x5e37 | 0x5fb7 | 0x5f36
            | 0x9e37 => {
                let offset = 96 + ((op >> 13) & 6) * 4;
                let dest = src + ((insn.header >> 15) & 16);
                self.next
                    .write(b, dest, self.regs.read(true, 15)?.wrapping_add(offset))?;
            }
            0x41ef => {
                self.wait = self.wait.max(2);
                self.branch(self.regs.read(true, 3)?)?;
            }
            _ => return self.short_form(insn),
        }
        Ok(true)
    }
    pub(super) fn filter_form(&mut self, insn: Op) -> Result<bool> {
        let op = insn.bits;
        match op {
            0xa58b | 0xaa0b | 0xa90b if insn.header & 0x8000 != 0 => {
                self.branch((insn.pc & !31).wrapping_add((op >> 6 & 127) * 2))?;
                self.wait = 5;
            }
            0xa16f => {
                self.branch(self.regs.read(true, 2)?)?;
                self.wait = self.wait.max(5);
            }
            // SPRUFE8B Figure G-3: [B0] MVK.L 0, dst. RS extends dst
            // to the high register set and s selects the side.
            0x8a66 | 0x8a67 => {
                if self.regs.read(true, 0)? == 0 {
                    return Ok(false);
                }
                let b = op & 1 != 0;
                let dst = (op >> 7 & 7) | ((insn.header & 0x8_0000) >> 15);
                self.next.write(b, dst, 0)?;
            }
            0x78ee => self
                .next
                .write(false, 1, self.regs.read(false, 1)?.wrapping_sub(1))?,
            0x68e7 if self.regs.read(false, 0)? == 0 => self.next.write(true, 1, 1)?,

            0x6b56 => self.next.write(false, 19, self.regs.read(false, 6)?)?,
            0xc1d6 => self.next.write(false, 6, self.regs.read(false, 3)?)?,
            0xc9ee | 0xc9f6 if self.regs.read(true, 0)? == 0 => self.next.write(false, 3, 0)?,
            0x89e6 if self.regs.read(true, 0)? != 0 => self.next.write(false, 3, 0)?,

            _ => return self.filter_transfer(insn),
        }
        Ok(true)
    }

    fn filter_transfer(&mut self, insn: Op) -> Result<bool> {
        let op = insn.bits;
        match op {
            0xcc7d => self.access(
                self.regs.read(true, 15)?.wrapping_add(8),
                4,
                false,
                7,
                true,
                Access::Aligned,
            )?,
            _ => return self.filter_math(insn),
        }
        Ok(true)
    }
    fn filter_math(&mut self, insn: Op) -> Result<bool> {
        let op = insn.bits;
        match op {
            0xe263 | 0xc2e3 => self.next.write(
                true,
                op >> 13,
                signed(self.regs.read(true, op >> 7 & 7)?, 16),
            )?,
            0x31e2 | 0x1262 | 0x92e3 | 0xd1e2 | 0xb2e2 | 0x9262 | 0x9263 | 0x9363 | 0x11e2
            | 0x71e2 => {
                self.next.write(
                    op & 1 != 0,
                    op >> 13,
                    self.regs.read(op & 1 != 0, op >> 7 & 7)? & 0xffff,
                )?;
            }
            0x5b83 | 0x7b83 => {
                self.next
                    .write(true, 0, (self.regs.read(true, 7)? >> (7 - (op >> 13))) & 1)?;
            }
            0xa876 if self.regs.read(true, 0)? != 0 => self.next.write(false, 0, 1)?,
            0xa876 | 0xc9ee | 0xc9f6 | 0x89e6 | 0x68e7 => return Ok(false),
            0x9357 => self.next.write(true, 4, self.regs.read(false, 6)?)?,
            0xced1 => self
                .next
                .write(true, 5, self.regs.read(true, 5)?.wrapping_sub(2))?,
            0x8751 => self
                .next
                .write(true, 5, self.regs.read(true, 6)?.wrapping_add(4))?,
            _ => return self.audio_form(insn),
        }
        Ok(true)
    }
}
