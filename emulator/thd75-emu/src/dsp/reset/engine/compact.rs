// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact instruction forms reached on the V1.03 path.
//! Unknown forms stop the probe at the issuing PC.

use super::{Access, Cpu, Op, signed};
use anyhow::{Result, bail, ensure};

const fn dsz(insn: Op) -> u32 {
    insn.header >> 16 & 7
}

impl Cpu {
    pub(super) fn compact(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        if insn.header & 0x8_0000 != 0 {
            ensure!(
                matches!(
                    op,
                    0x1c95
                        | 0x1c15
                        | 0x4014
                        | 0x6004
                        | 0x0034
                        | 0x81ef
                        | 0x0426
                        | 0x03d3
                        | 0x4090
                        | 0x2442
                        | 0x01bc
                        | 0xec25
                ) || op & 0x87f == 0x77
                    || op & 0x1fff == 0x0c6e,
                "unsupported compact high-register form"
            );
        }
        let b = op & 1 != 0;
        let x = op & 0x1000 != 0;
        let dst = op >> 13;
        let src = op >> 7 & 7;
        if op & 0x2e == 0x2a && insn.header & 0x8000 != 0 {
            // Sbs7c is signed even for a backward branch near the start
            // of a fetch packet. A compact packet scales BNOP by two.
            let delta = if dst >= 6 {
                (op >> 6) & 255
            } else {
                signed(op >> 6, 7)
            };
            self.wait = self.wait.max(dst.min(5));
            if (self.regs.read(b, 0)? != 0) ^ (op & 16 != 0) {
                self.branch((insn.pc & !31).wrapping_add(delta.wrapping_mul(2)))?;
            } else {
                return Ok(());
            }
        } else if op & 0x1e == 0x12 || op & 0x47e == 0x426 {
            // SPRUFE8B F-24 and D-8. MVK.S assembles an unsigned byte
            // from four fields. MVK.L sign-extends just the low five bits.
            let low = dst | ((op >> 8) & 0x18);
            let immediate = if op & 0x1e == 0x12 {
                low | (op & 0x60) | ((op >> 3) & 0x80)
            } else {
                signed(low, 5)
            };
            let bank = (insn.header & 0x8_0000) >> 15;
            self.next.write(b, src | bank, immediate)?;
        } else if op & 0x47e == 0x42e {
            // S2 ADDK, unsigned five-bit constant (SPRUFE8B F-30).
            let amount = dst | ((op >> 8) & 0x18);
            self.next
                .write(b, src, self.regs.read(b, src)?.wrapping_add(amount))?;
        } else if op & 0x40e == 0x400 {
            // L3i (D-5). Positive immediates encode +8 as zero.
            let amount = if op & 0x800 != 0 {
                dst.wrapping_sub(8)
            } else if dst == 0 {
                8
            } else {
                dst
            };
            self.next.write(
                b,
                op >> 4 & 7,
                self.regs.read(b ^ x, src)?.wrapping_add(amount),
            )?;
        } else if op & 0x87f == 0x77 {
            self.stack(op)?;
        } else if op & 0x26 == 6 && op & 0x18 != 0x18 {
            let high = (op >> 7) & 0x18;
            let (src, dst) = if op & 0x40 == 0 {
                (src | high, dst)
            } else {
                (src, dst | high)
            };
            self.next.write(b, dst, self.regs.read(b ^ x, src)?)?;
        } else if op & 0x1fff == 0x0c6e {
            self.wait = self.wait.max(dst);
        } else if !self.short_form(insn)? {
            return Ok(());
        }
        self.progress.compact += 1;
        Ok(())
    }

    fn register_sum(&mut self, op: u32) -> Result<()> {
        let b = op & 1 != 0;
        let src = op >> 7 & 7;
        let left = self.regs.read(b, op >> 13)?;
        let right = self.regs.read(b ^ (op & 0x1000 != 0), src)?;
        let value = if op & 0x800 == 0 {
            left.wrapping_add(right)
        } else {
            left.wrapping_sub(right)
        };
        self.next.write(b, op >> 4 & 7, value)?;
        Ok(())
    }

    // Exact compact forms used by the startup code. A false predicate
    // skips the operation without counting a register write.
    fn short_form(&mut self, insn: Op) -> Result<bool> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let src = op >> 7 & 7;
        match op {
            // L3 register arithmetic (SPRUFE8B D-4). Only the second
            // source can use the opposite bank.
            0xa241 | 0x6ab0 | 0x81b0 | 0xb361 | 0xe241 | 0x83c0 | 0x7230 | 0x9230 | 0x9251
            | 0x6240 | 0x82b0 | 0xa351 | 0xb1d1 | 0x9341 | 0x92c0 | 0x91c1 | 0x7330 | 0x92c1
            | 0xb1e1 | 0xb251 | 0xaa41 | 0xa361 | 0xf3c0 | 0x6350 | 0x6250 => {
                self.register_sum(op)?;
            }
            0x76e8 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 3)? == self.regs.read(true, 5)?),
            )?,
            0x686f if self.regs.read(false, 0)? == 0 => self.next.write(true, 0, 1)?,
            0xae49 => self.next.write(
                true,
                0,
                u32::from(self.regs.read(true, 5)? < self.regs.read(true, 4)?),
            )?,
            0x2ce6 if insn.pc == 0x1182_5f7a => (), // SPMASK
            0x886e if self.regs.read(true, 0)? != 0 => self.next.write(false, 0, 0)?,
            0xcee8 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 6)? > self.regs.read(false, 5)?),
            )?,
            0x0c66 => self.loop_start = Some(insn.next + if insn.parallel { 2 } else { 0 }),
            0x3d45 if dsz(insn) == 4 => {
                let base = self.regs.read(true, 6)?;
                self.access(base, 8, true, 4, false, Access::Aligned)?;
                self.next.write(true, 6, base.wrapping_add(16))?;
            }
            0x4976 | 0x4867 | 0x4876 | 0x4a66 if self.regs.read(false, 0)? != 0 => {
                return Ok(false);
            }
            0x4976 | 0x4867 | 0x4876 | 0x4a66 => self.next.write(b, src, 0)?,
            0x96e9 => self.next.write(
                true,
                0,
                u32::from(self.regs.read(true, 4)? == self.regs.read(false, 5)?),
            )?,
            0x02ef => self.branch(self.regs.read(true, 5)?)?,
            0x9669 => self.next.write(
                true,
                0,
                u32::from(self.regs.read(true, 4)? == self.regs.read(false, 4)?),
            )?,
            0xa1ef => {
                self.wait = self.wait.max(5);
                self.branch(self.regs.read(true, 3)?)?;
            }
            0x2867 if self.regs.read(false, 0)? != 0 => self.next.write(true, 0, 1)?,
            0x1a76 | 0x1a77 => self.next.write(b, 4, 0)?,
            0xd86f => self.next.ilc = self.regs.read(true, 0)?,
            0xda6f => self.next.ilc = self.regs.read(true, 4)?,
            0x21a6 => self
                .next
                .write(false, 0, u32::from(self.regs.read(false, 3)? == 1))?,
            0x1226 | 0x1227 => {
                self.next
                    .write(b, 0, u32::from(self.regs.read(b, 4)?.cast_signed() > 0))?;
            }
            0x11a6 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 3)?.cast_signed() > 0),
            )?,
            0x120d if dsz(insn) == 2 => {
                self.access(self.regs.read(true, 4)?, 2, true, 0, true, Access::Aligned)?;
            }
            0x69e6 | 0x486e if self.regs.read(false, 0)? != 0 => return Ok(false),
            0x69e6 => self.next.write(false, 3, 1)?,
            0x486e => self.next.write(false, 0, 0)?,
            0x2a66 if self.regs.read(false, 0)? != 0 => self.next.write(false, 4, 1)?,
            0x6ae6 if self.regs.read(false, 0)? == 0 => self.next.write(false, 5, 1)?,
            0x6682 => self.next.write(false, 5, self.regs.read(false, 5)? << 3)?,
            0xa636 => self
                .next
                .write(false, 4, self.regs.read(true, 15)?.wrapping_add(20))?,
            0x68e6 if self.regs.read(false, 0)? == 0 => self.next.write(false, 1, 1)?,
            0x2ae7 if self.regs.read(false, 0)? != 0 => self.next.write(true, 5, 1)?,
            0x4327 | 0x6327 => {
                self.next
                    .write(true, 0, u32::from(self.regs.read(true, 6)? == op >> 13))?;
            }
            0xe866 if self.regs.read(true, 0)? == 0 => self.next.write(false, 0, 1)?,
            0x686f | 0x886e | 0x2867 | 0x2a66 | 0x6ae6 | 0x68e6 | 0x2ae7 | 0xe866 => {
                return Ok(false);
            }
            0x2827 => self
                .next
                .write(true, 1, u32::from(self.regs.read(true, 0)? == 1))?,
            _ => return self.task_form(insn),
        }
        Ok(true)
    }

    // Remaining forms for selector setup and task creation.
    fn task_form(&mut self, insn: Op) -> Result<bool> {
        match insn.bits {
            0xf9e6 => self.next.write(false, 3, self.regs.read(false, 3)? ^ 1)?,
            0x2e3a => self.next.write(
                false,
                3,
                (self.regs.read(false, 4)?.cast_signed() >> 1).cast_unsigned(),
            )?,
            // BR selects CALLP instead of SHL (SPRUFE8B F-19, F-23).
            0x765b if insn.header & 0x8000 == 0 => {
                self.next.write(true, 5, self.regs.read(false, 4)? << 3)?;
            }
            0xa5bc if dsz(insn) < 4 => self.access(
                self.regs
                    .read(false, 7)?
                    .wrapping_add(self.regs.read(false, 5)?.wrapping_mul(4)),
                4,
                false,
                3,
                true,
                Access::Aligned,
            )?,
            0x6ee8 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 3)? > self.regs.read(false, 5)?),
            )?,
            0x0e34 | 0x0e3c | 0x0f4c if dsz(insn) == 0 => {
                let ptr = insn.bits >> 7 & 7;
                let address = self.regs.read(false, ptr)?;
                self.access(
                    address,
                    1,
                    false,
                    insn.bits >> 4 & 7,
                    insn.bits & 8 != 0,
                    Access::Aligned,
                )?;
                self.next.write(false, ptr, address.wrapping_add(1))?;
            }
            0x7976 => self
                .next
                .write(false, 2, self.regs.read(false, 2)?.wrapping_sub(1))?,
            0x01ef => self.branch(self.regs.read(true, 3)?)?,
            0xa9e6 if self.regs.read(true, 0)? != 0 => self.next.write(false, 3, 1)?,
            0x39f6 => self.next.write(false, 3, 1)?,
            0x52a6 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 5)?.cast_signed() < 0),
            )?,
            0x6b66 if self.regs.read(false, 0)? == 0 => self.next.write(false, 6, 1)?,
            0x0a67 if self.regs.read(false, 0)? != 0 => self.next.write(true, 4, 0)?,
            0x3b76 => self.next.write(false, 6, 1)?,
            0x4b6f if self.regs.read(false, 0)? == 0 => self.next.write(true, 6, 0)?,
            0xc8e7 if self.regs.read(true, 0)? == 0 => self.next.write(true, 1, 0)?,
            0x08e6 if self.regs.read(false, 0)? != 0 => self.next.write(false, 1, 0)?,
            0x02dc if dsz(insn) == 0 => self.access(
                self.regs.read(false, 5)?,
                1,
                false,
                5,
                true,
                Access::Aligned,
            )?,
            0x08e6 | 0xc8e7 | 0x4b6f | 0x0a67 | 0x6b66 | 0xa9e6 => return Ok(false),
            _ => return self.cache_form(insn),
        }
        Ok(true)
    }

    fn cache_form(&mut self, insn: Op) -> Result<bool> {
        match insn.bits {
            0x3223 => self
                .next
                .write(true, 4, self.regs.read(true, 4)? | 1 << 17)?,
            0x51a2 => self
                .next
                .write(false, 3, self.regs.read(false, 3)? | 1 << 18)?,
            0x4e39 => self.next.write(
                true,
                1,
                u32::from(
                    self.regs.read(true, 2)?.cast_signed() > self.regs.read(true, 4)?.cast_signed(),
                ),
            )?,
            0x4669 => self.next.write(
                true,
                0,
                u32::from(self.regs.read(true, 2)? == self.regs.read(true, 4)?),
            )?,
            0x7568 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 3)? == self.regs.read(true, 2)?),
            )?,
            0xc866 if self.regs.read(true, 0)? == 0 => self.next.write(false, 0, 0)?,
            0xea23 => self
                .next
                .write(true, 4, self.regs.read(true, 4)? | 1 << 15)?,
            0x5eb8 => self.next.write(
                false,
                1,
                u32::from(
                    self.regs.read(false, 2)?.cast_signed()
                        > self.regs.read(true, 5)?.cast_signed(),
                ),
            )?,
            0x56e8 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 2)? == self.regs.read(true, 5)?),
            )?,
            0x9569 => self.next.write(
                true,
                0,
                u32::from(self.regs.read(false, 2)? == self.regs.read(true, 4)?),
            )?,
            0xe8e7 if self.regs.read(true, 0)? == 0 => self.next.write(true, 1, 1)?,
            0xc866 | 0xe8e7 => return Ok(false),
            _ => self.region_form(insn)?,
        }
        Ok(true)
    }

    fn region_form(&mut self, insn: Op) -> Result<()> {
        match insn.bits {
            0x7668 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 3)? == self.regs.read(true, 4)?),
            )?,
            0x0de4 if dsz(insn) < 4 => {
                let address = self.regs.read(false, 7)?;
                self.access(address, 4, false, 6, false, Access::Aligned)?;
                self.next.write(false, 7, address.wrapping_add(4))?;
            }
            0x29c2 => {
                self.next
                    .write(true, 0, self.regs.read(true, 0)?.wrapping_sub(1))?;
            }
            0x4090 if insn.header & 0x8_0000 != 0 => self.next.write(
                false,
                17,
                self.regs
                    .read(false, 18)?
                    .wrapping_add(self.regs.read(false, 17)?),
            )?,
            0x2442 if insn.header & 0x8_0000 != 0 => {
                self.next
                    .write(false, 16, self.regs.read(false, 16)? >> 1)?;
            }
            0xccf7 => self
                .next
                .write(true, 15, self.regs.read(true, 15)?.wrapping_sub(24))?,
            0xc21c if dsz(insn) == 2 => self.access(
                self.regs.read(false, 4)?.wrapping_add(12),
                2,
                false,
                1,
                true,
                Access::Aligned,
            )?,
            0xa778 => self.next.write(
                false,
                1,
                u32::from(self.regs.read(false, 5)? == self.regs.read(false, 6)?),
            )?,
            0x8ee8 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 4)? > self.regs.read(false, 5)?),
            )?,
            0x2637 => self
                .next
                .write(true, 4, self.regs.read(true, 15)?.wrapping_add(4))?,
            0x8ed9 => self.next.write(
                true,
                1,
                u32::from(self.regs.read(true, 4)? < self.regs.read(true, 5)?),
            )?,
            0x8ee9 => self.next.write(
                true,
                0,
                u32::from(self.regs.read(true, 4)? > self.regs.read(true, 5)?),
            )?,
            0x6628 => self.next.write(
                false,
                0,
                self.regs.read(false, 3)? | self.regs.read(false, 4)?,
            )?,
            0x13cd if dsz(insn) == 0 => {
                self.access(self.regs.read(true, 7)?, 1, true, 4, true, Access::Aligned)?;
            }
            0x21ef => {
                self.wait = self.wait.max(1);
                self.branch(self.regs.read(true, 3)?)?;
            }
            _ => self.message_form(insn)?,
        }
        Ok(())
    }

    fn message_form(&mut self, insn: Op) -> Result<()> {
        match insn.bits {
            0x120c | 0x023c if dsz(insn) == 2 => {
                self.access(
                    self.regs.read(false, 4)?,
                    2,
                    insn.bits == 0x120c,
                    insn.bits >> 4 & 7,
                    true,
                    Access::Aligned,
                )?;
            }
            0x3a62 => self
                .next
                .write(false, 1, self.regs.read(false, 4)? & 0xff)?,
            0x2d88 => self.next.write(
                false,
                0,
                u32::from(
                    self.regs.read(false, 1)?.cast_signed()
                        < self.regs.read(false, 3)?.cast_signed(),
                ),
            )?,
            0xedda => self.next.write(
                false,
                5,
                (self.regs.read(false, 3)?.cast_signed() >> 8).cast_unsigned(),
            )?,
            0x1263 | 0x13e3 => {
                self.next
                    .write(true, 0, self.regs.read(true, insn.bits >> 7 & 7)? & 0xffff)?;
            }
            0x0f19 => self.next.write(
                true,
                1,
                u32::from(
                    self.regs.read(true, 0)?.cast_signed() < self.regs.read(true, 6)?.cast_signed(),
                ),
            )?,
            0x96ca if insn.header & 0x8000 == 0 => {
                self.next.write(false, 4, self.regs.read(true, 5)? << 4)?;
            }
            0x1a7d | 0x3a6d | 0x6a7d | 0x8a6d if dsz(insn) == 0 => {
                let op = insn.bits;
                self.access(
                    self.regs.read(true, 4)?.wrapping_add(8 + (op >> 13)),
                    1,
                    op & 0x1000 != 0,
                    op >> 4 & 7,
                    true,
                    Access::Aligned,
                )?;
            }
            0x4737 => self
                .next
                .write(true, 6, self.regs.read(true, 15)?.wrapping_add(8))?,
            0x6ab5 if dsz(insn) == 0 => self.access(
                self.regs.read(true, 5)?.wrapping_add(11),
                1,
                false,
                3,
                false,
                Access::Aligned,
            )?,
            0x1ec5 if dsz(insn) == 0 => {
                let address = self.regs.read(true, 5)?;
                self.access(address, 1, true, 4, false, Access::Aligned)?;
                self.next.write(true, 5, address.wrapping_add(1))?;
            }
            0x81ae => self.next.write(
                false,
                4,
                self.regs
                    .read(false, 4)?
                    .wrapping_add(self.regs.read(false, 3)?),
            )?,
            0x66e8 => self.next.write(
                false,
                0,
                u32::from(self.regs.read(false, 3)? == self.regs.read(false, 5)?),
            )?,
            0x1e7d if dsz(insn) == 0 => {
                let ptr = self.regs.read(true, 4)?;
                self.access(ptr, 1, true, 7, true, Access::Aligned)?;
                self.next.write(true, 4, ptr.wrapping_add(1))?;
            }
            0x8a0a if insn.header & 0x8000 != 0 => {
                self.wait = self.wait.max(4);
                self.branch((insn.pc & !31).wrapping_add(0x50))?;
            }
            _ => self.interrupt_form(insn)?,
        }
        Ok(())
    }

    fn interrupt_form(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        match op {
            0x42bc if dsz(insn) == 2 => self.access(
                self.regs.read(false, 5)?.wrapping_add(4),
                2,
                false,
                3,
                true,
                Access::Aligned,
            )?,
            0xca0c if dsz(insn) == 2 => self.access(
                self.regs.read(false, 4)?.wrapping_add(28),
                2,
                false,
                0,
                true,
                Access::Aligned,
            )?,
            0x02bc | 0x13cd if dsz(insn) == 2 => {
                let b = op & 1 != 0;
                self.access(
                    self.regs.read(b, op >> 7 & 7)?,
                    2,
                    b,
                    op >> 4 & 7,
                    true,
                    Access::Aligned,
                )?;
            }
            0x2227 | 0x22a7 => {
                self.next
                    .write(true, 0, u32::from(self.regs.read(true, op >> 7 & 7)? == 1))?;
            }
            0x1b62 => self.next.write(false, 0, self.regs.read(false, 6)? & 255)?,
            0xb7a8 => self.next.write(
                false,
                0,
                self.regs.read(false, 5)? | self.regs.read(true, 7)?,
            )?,
            0x81ef => {
                self.wait = self.wait.max(4);
                self.branch(self.regs.read(true, 3)?)?;
            }
            // The compact stores use B17, the same high register as the
            // surrounding wide loads. RS does not change the base register.
            0x1c15 | 0x1c95 if insn.header & 0x8_0000 != 0 && dsz(insn) == 0 => {
                let pointer = 4 + (op >> 7 & 3);
                let base = self.regs.read(true, pointer)?;
                self.access(base, 4, true, 17, false, Access::Aligned)?;
                self.next.write(true, pointer, base.wrapping_add(4))?;
            }
            _ => self.short_transfer(insn)?,
        }
        Ok(())
    }

    // Base + immediate forms. Doff4DW uses bit 4 for nonalignment,
    // leaving bits 6:5 to select a pair (SPRUFE8B Figure C-9).
    fn short_transfer(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let load = op & 8 != 0;
        if dsz(insn) == 4
            && matches!(
                op,
                0x0154 | 0x10fd | 0x10f5 | 0x0874 | 0x1955 | 0x107d | 0x105d
            )
        {
            let ptr = self.regs.read(op & 1 != 0, 4 + (op >> 7 & 3))?;
            return self.access(
                ptr.wrapping_add((op >> 13) | ((op >> 8) & 8)),
                8,
                op & 0x1000 != 0,
                op >> 4 & 6,
                load,
                Access::Nonaligned,
            );
        }
        if matches!(
            op,
            0x0254
                | 0x0344
                | 0x0235
                | 0x1265
                | 0x0285
                | 0x13c5
                | 0x02b4
                | 0x1255
                | 0x0234
                | 0x1244
                | 0x1345
                | 0x1375
        ) {
            let width = match dsz(insn) {
                0 => 1,
                2 => 2,
                6 => 4,
                _ => bail!("unsupported secondary transfer"),
            };
            let ptr = self.regs.read(op & 1 != 0, 4 + (op >> 7 & 3))?;
            return self.access(
                ptr,
                width,
                op & 0x1000 != 0,
                op >> 4 & 7,
                load,
                if width == 4 {
                    Access::Nonaligned
                } else {
                    Access::Aligned
                },
            );
        }
        self.word_transfer(insn)
    }

    fn word_transfer(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let load = op & 8 != 0;
        // Address side, pointer register, word offset, data side and register.
        let (side, ptr, words, bank, reg) = match op {
            // The buffer pointer lives in A4 even when RS selects A16..A19
            // for the data. These stores initialize the six output lanes.
            0x4014 | 0x6004 | 0x0034 if insn.header & 0x8_0000 != 0 => {
                (false, 4, op >> 13, false, 16 + (op >> 4 & 7))
            }
            0xc074 | 0xe064 | 0x0854 | 0x2834 => {
                (false, 4, (op >> 13) | ((op >> 8) & 8), false, op >> 4 & 7)
            }
            0x907c | 0xb04c | 0x306c | 0x705c => (false, 4, op >> 13, true, op >> 4 & 7),
            0x70fc => (false, 5, 3, true, 7),
            0x40cc => (false, 5, 2, false, 4),
            0x90d4 => (false, 5, 4, true, 5),
            0xfc1d => (true, 15, 3, true, 1),
            0x315d => (true, 6, 1, true, 5),
            0x3055 => (true, 4, 1, true, 5),
            0x10c5 => (true, 5, 0, true, 4),
            0x3145 => (true, 6, 1, true, 4),
            0x403c => (false, 4, 2, false, 3),
            0x08cc => (false, 5, 8, false, 4),
            0xe0cc => (false, 5, 7, false, 4),
            0x08fc => (false, 5, 8, false, 7),
            0x58cc => (false, 5, 10, true, 4),
            0x30ed | 0x30e5 => (true, 5, 1, true, 6),
            0x606c => (false, 4, 3, false, 6),
            0x20bc => (false, 5, 1, false, 3),
            0x0034 | 0x2034 | 0xa034 => (false, 4, op >> 13, false, 3),
            0x20c4 => (false, 5, 1, false, 4),
            0x1065 => (true, 4, 0, true, 6),
            0xdc6d | 0xfc6d => (true, 15, op >> 13 & 3, true, 6),
            0xac1d => (true, 15, 1, false, 1),
            0xac5d => (true, 15, 1, false, 5),
            0x0054 => (false, 4, 0, false, 5),
            0xdc55 => (true, 15, 2, true, 5),
            0x0045 | 0x004d => (true, 4, 0, false, 4),
            0xbc3d | 0xbc35 => (true, 15, 1, true, 3),
            0x104d => (true, 4, 0, true, 4),
            0x31f4 => (false, 7, 1, true, 7),
            0xbc55 => (true, 15, 1, true, 5),
            0xac3d | 0xac35 => (true, 15, 1, false, 3),
            0xcc45 => (true, 15, 2, false, 4),
            0xbc45 | 0xbc4d => (true, 15, 1, true, 4),
            0xbebd => (true, 15, 21, true, 3),
            0x9cd5 | 0xbcd5 => (true, 15, (op >> 13) & 7, true, 5),
            0x01bc if insn.header & 0x8_0000 != 0 => (false, 7, 0, false, 19),
            0xec25 if insn.header & 0x8_0000 != 0 => (true, 15, 3, false, 18),
            0x30cd => (true, 5, 1, true, 4),
            0xdc45 => (true, 15, 2, true, 4),
            0x0035 => (true, 4, 0, false, 3),
            0xbc0d => (true, 15, 1, true, 0),
            0x4174 => (false, 6, 2, false, 7),
            0x1175 => (true, 6, 0, true, 7),
            0x1055 => (true, 4, 0, true, 5),
            0x00bc | 0x00b4 => (false, 5, 0, false, 3),
            0x00c4 => (false, 5, 0, false, 4),
            0x00f4 => (false, 5, 0, false, 7),
            0x203c => (false, 4, 1, false, 3),
            0x2035 => (true, 4, 1, false, 3),
            0xfc5d => (true, 15, 3, true, 5),
            0xd0e5 => (true, 5, 6, true, 6),
            _ => bail!("unsupported compact instruction {op:#06x}"),
        };
        // Dstk always addresses words. DSZ=4 changes the other
        // supported primary transfers into doubleword operations.
        ensure!(ptr == 15 || dsz(insn) < 4, "unsupported compact doubleword");
        self.access(
            self.regs.read(side, ptr)?.wrapping_add(words * 4),
            4,
            bank,
            reg,
            load,
            Access::Aligned,
        )
    }
}
