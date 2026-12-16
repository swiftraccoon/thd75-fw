// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Full-width C674x instructions used by V1.03 startup.

use super::{Access, Cpu, Load, Op, signed};
use anyhow::{Result, bail, ensure};

impl Cpu {
    pub(super) fn alu(&mut self, op: u32) -> Result<()> {
        let b = op & 2 != 0;
        let lhs = op >> 13 & 31;
        let rhs = op >> 18 & 31;
        let dst = op >> 23 & 31;
        // X usually selects src2 from the opposite bank. SUB.L also
        // has a src1 cross-path form. Address arithmetic reuses the
        // bit as part of its opcode and reads its base locally.
        let cross = b ^ (op & 0x1000 != 0);
        let r = self.regs.read(cross, rhs)?;
        let local = self.regs.read(b, rhs)?;
        let l = self.regs.read(b, lhs)?;
        let k = signed(lhs, 5);
        let result = match op & 0xffc {
            0x040 if rhs == 0 => k,
            0x358 if lhs == 5 => signed(rhs, 5), // MVK.L
            0x0a0 | 0x6a0 | 0x8f0 if lhs == 0 => r,
            0xfd8 => k | r,
            0xf58 | 0x7a0 | 0x9f0 => k & r,
            0xf78 | 0x7e0 => l & r,
            0x058 | 0x1a0 | 0xaf0 => r.wrapping_add(k),
            0x840 | 0x078 | 0x1e0 => r.wrapping_add(l),
            0x9e0 => r.checked_shr(l & 63).unwrap_or(0),
            0xce0 => r.checked_shl(l & 63).unwrap_or(0),
            0xaf8 => u32::from(l.cast_signed() < r.cast_signed()),
            0xff8 | 0x6e0 => l | r,
            0xf98 => l & !r,
            0xda0 => (r.cast_signed() >> lhs).cast_unsigned(),
            0x9d8 => u32::from(lhs > r),
            0x9f8 => u32::from(l > r),
            0xb40 => local.wrapping_add(lhs << 1),
            0xc40 => local.wrapping_add(l << 2),
            0xd40 => local.wrapping_add(lhs << 2),
            0xdc0 => local.wrapping_sub(lhs << 2),
            0xe40 => local.wrapping_add(l << 3),
            0xec0 => local.wrapping_add(lhs << 3),
            0x9a0 => r >> lhs,
            0x940 => r.wrapping_add(lhs),
            0x9c0 => r.wrapping_sub(lhs),
            0x0d8 => k.wrapping_sub(r),
            0xff0 => (l << 16) | (r & 0xffff),
            0xd18 => {
                ((l & 0x00ff_0000) << 8)
                    | ((l & 0xff) << 16)
                    | ((r & 0x00ff_0000) >> 8)
                    | (r & 0xff)
            }
            0x2f8 => self.regs.read(cross, lhs)?.wrapping_sub(local),
            0x5e0 | 0x0f8 => l.wrapping_sub(r),
            0xca0 => r << lhs,
            0xbd8 => u32::from(lhs < r),
            0xdd8 | 0xbf0 => k ^ r,
            0xbf8 => u32::from(l < r),
            0xa78 => u32::from(l == r),
            0xa58 => u32::from(k == r),
            0x8d8 => u32::from(k.cast_signed() > r.cast_signed()),
            0xad8 => u32::from(k.cast_signed() < r.cast_signed()),
            0x8f8 => u32::from(l.cast_signed() > r.cast_signed()),
            0xd58 => {
                if lhs & 1 == 1 {
                    r.leading_zeros()
                } else {
                    r.leading_ones()
                }
            }
            _ => bail!("unsupported DSP arithmetic {op:#010x}"),
        };
        self.next.write(b, dst, result)
    }

    pub(super) fn wide(&mut self, insn: Op) -> Result<()> {
        let pred = insn.bits >> 28;
        let op = insn.bits & 0x0fff_ffff;
        let base = insn.pc & !31;
        let b = op & 2 != 0;
        let dst = op >> 23 & 31;
        let bnop = op & 0x1ffc == 0x120;
        // A predicated-off BNOP still delays issue. An earlier branch
        // may mature in those cycles before the next packet is reached.
        let register_bnop = op & 0x0f83_0ffe == 0x0080_0362;
        if bnop || register_bnop {
            self.wait = self.wait.max((op >> 13) & 7);
        }
        if insn.bits == 0x1000_4000 {
            // DINT saves GIE in TSR.SGIE. CSR.PGIE belongs to interrupt entry.
            self.next.tsr = self.regs.tsr & !2 | ((self.regs.csr & 1) << 1);
            self.next.csr = self.regs.csr & !1;
        } else if insn.bits == 0x1000_6000 {
            self.next.csr = self.regs.csr & !1 | ((self.regs.tsr >> 1) & 1);
            self.next.tsr = self.regs.tsr & !2;
        } else if pred == 1 && op & 0x7c == 0x10 {
            // CALLP links to the start of the *next execute packet*.
            ensure!(self.branches.is_empty(), "pending branch at CALLP");
            self.link = Some(b);
            self.wait = self.wait.max(5);
            self.branch(base.wrapping_add(signed(op >> 7, 21) << 2))?;
        } else if pred == 1 && op & 0xfc == 0xfc {
            // Only the B15 form of long ADDAW.D is supported.
            let ptr = self.regs.read(true, 15)?;
            self.next
                .write(b, dst, ptr.wrapping_add((op >> 8 & 0x7fff) * 4))?;
        } else if !self.regs.live(pred)? {
            return Ok(());
        } else if op & 0x1ffc == 0x1020 {
            // BDEC tests both the instruction predicate and the signed
            // destination. Its ten-bit fetch-relative offset is in words.
            let count = self.regs.read(b, dst)?;
            if count.cast_signed() >= 0 {
                self.next.write(b, dst, count.wrapping_sub(1))?;
                self.branch(base.wrapping_add(signed(op >> 13, 10) << 2))?;
            }
        } else if register_bnop {
            self.branch(self.regs.read(op & 0x1000 == 0, op >> 18 & 31)?)?;
        } else if bnop {
            let scale = if insn.header == 0 { 2 } else { 1 };
            self.branch(base.wrapping_add(signed(op >> 16, 12) << scale))?;
        } else if op & 0x7c == 0x10 {
            self.branch(base.wrapping_add(signed(op >> 7, 21) << 2))?;
        } else if op & 0x7c == 0x50 {
            self.next.write(
                b,
                dst,
                self.regs.read(b, dst)?.wrapping_add(signed(op >> 7, 16)),
            )?;
        } else if op & 0xfc == 8 {
            // EXTU.S uses two five-bit shifts. Bit 12 belongs to
            // the second shift, so both operands use the same bank.
            let source = self.regs.read(b, op >> 18 & 31)?;
            let left = op >> 13 & 31;
            let right = op >> 8 & 31;
            self.next.write(b, dst, (source << left) >> right)?;
        } else if op & 0x3c == 0x28 {
            let imm = op >> 7 & 0xffff;
            let value = if op & 0x40 == 0 {
                signed(imm, 16)
            } else {
                (imm << 16) | (self.regs.read(b, dst)? & 0xffff)
            };
            self.next.write(b, dst, value)?;
        } else if op & 0xffc == 0x570 {
            self.multiply_long(op, b, dst)?;
        } else if op & 0xc == 4 {
            self.transfer(op)?;
        } else if op & 0xc == 12 && matches!(op >> 4 & 7, 1 | 5 | 6 | 7) {
            let width = match op & 0x70 {
                0x10 => 1,
                0x50 => 2,
                _ => 4,
            };
            let load = matches!(op & 0x70, 0x10 | 0x60);
            let base = self.regs.read(true, 14 + ((op >> 7) & 1))?;
            self.access(
                base.wrapping_add((op >> 8 & 0x7fff) * width),
                width as usize,
                b,
                dst,
                load,
                Access::Aligned,
            )?;
        } else if op & 0x1ffe == 0x0162 {
            self.next
                .write(true, dst, base.wrapping_add(signed(op >> 16, 7) << 2))?;
            self.wait = self.wait.max((op >> 13) & 7);
        } else if op & 0x0f83_effe == 0x362 {
            let target = self.regs.read(op & 0x1000 == 0, op >> 18 & 31)?;
            if matches!(insn.pc, 0x1181_c710 | 0x1181_c798) {
                self.progress.callbacks.push(target);
            }
            self.branch(target)?;
        } else if op & !0x1e000 == 0 {
            self.wait = self.wait.max(op >> 13);
        } else {
            self.control(insn, op)?;
        }
        self.progress.wide += 1;
        Ok(())
    }

    fn multiply_long(&mut self, op: u32, b: bool, dst: u32) -> Result<()> {
        // MPYLI uses a signed low halfword and a full word. The
        // pair becomes visible one cycle before a parallel load.
        let m = signed(self.regs.read(b, op >> 13 & 31)?, 16).cast_signed();
        let n = self
            .regs
            .read(b ^ (op & 0x1000 != 0), op >> 18 & 31)?
            .cast_signed();
        self.loads.push_back(Load {
            due: self.clock + 4,
            bank: b,
            reg: dst,
            pair: true,
            value: (i64::from(m) * i64::from(n)).cast_unsigned(),
        });
        Ok(())
    }

    // Named control registers, bit fields and software loop markers.
    fn control(&mut self, insn: Op, op: u32) -> Result<()> {
        match op {
            0x0210_0f8a | 0x0294_0f8a | 0x0318_0f8a => {
                let reg = op >> 23 & 31;
                self.next
                    .write(true, reg, self.regs.read(true, reg)? | 0xffff)?;
            }
            0x0193_ff48 => {
                self.next
                    .write(false, 3, 0u32.wrapping_sub(self.regs.read(false, 4)? & 1))?;
            }
            0x018c_06c8 => self
                .next
                .write(false, 3, self.regs.read(false, 3)? & !127)?,
            0x0190_03a2 => ensure!(
                self.regs.read(true, 4)? == 0xffff,
                "unexpected interrupt clear mask"
            ),
            0x0284_03e2 => self.next.write(true, 5, self.regs.csr)?,
            0x0210_03e2 => self.next.write(true, 4, self.regs.ier)?,
            0x0210_03a2 => self.next.ier = self.regs.read(true, 4)?,
            0x0094_03a2 => self.next.csr = self.regs.read(true, 5)?,
            0x0404_03e2 => self.next.write(true, 8, self.regs.csr)?,
            0x00a0_03a2 => self.next.csr = self.regs.read(true, 8)?,
            0x0680_13a2 => self.next.ilc = self.regs.read(false, 0)?,
            0x0384_03e2 => self.next.write(true, 7, self.regs.csr)?,
            0x0318_04ca => self.next.write(true, 6, self.regs.read(true, 6)? & !31)?,
            0x01f4_13a2 => ensure!(
                self.regs.read(false, 29)?.is_power_of_two(),
                "invalid interrupt clear"
            ),
            0x009c_03a2 => self.next.csr = self.regs.read(true, 7)?,
            0x094b_1888 => self
                .next
                .write(false, 18, self.regs.read(false, 18)? | 1 << 24)?,
            // Predicated SPLOOPW 9. The one-time SPMASK move is
            // outside the repeated byte store/increment/test body.
            0x0403_e000 if insn.pc == 0x1182_5f74 => (),
            0x0003_4000 if insn.pc == 0x1182_5f98 => {
                self.progress.filled += 1;
                if self.regs.read(false, 0)? != 0 {
                    self.pc = 0x1182_5f84;
                }
            }
            0x06c0_13a2 => self.next.ilc = self.regs.read(false, 16)?,
            0x0510_03a2 => ensure!(self.regs.read(true, 4)? == 0, "expected TSCL restart"),
            0x0204_03e2 => self.next.write(true, 4, self.regs.csr)?,
            0x0090_03a2 => self.next.csr = self.regs.read(true, 4)?,
            0x018d_ef88 => self
                .next
                .write(false, 3, self.regs.read(false, 3)? | 0x8000)?,
            0x0268_03e2 => self
                .next
                .write(true, 4, self.regs.tsr & !1 | (self.regs.csr & 1))?,
            0x0d10_03a2 => {
                let value = self.regs.read(true, 4)?;
                self.next.tsr = value & !1;
                self.next.csr = self.regs.csr & !1 | (value & 1);
            }
            0x0211_4aca => self
                .next
                .write(true, 4, self.regs.read(true, 4)? & !(1 << 10))?,
            0x0290_13a2 => self.next.istp = self.regs.read(false, 4)?,
            0x06a4_03a2 => self.next.ilc = self.regs.read(true, 9)?,
            0x0698_13a2 => self.next.ilc = self.regs.read(false, 6)?,
            0x0690_03a2 => self.next.ilc = self.regs.read(true, 4)?,
            0x0003_8000 => self.loop_start = Some(insn.next),
            0x0083_8000 => self.loop_start = Some(insn.pc + 8),
            0x0210_0788 => self
                .next
                .write(false, 4, self.regs.read(false, 4)? | 0xff)?,
            _ if self.completion.is_some() => self.interrupt_control(op)?,
            _ => self.alu(op)?,
        }
        Ok(())
    }
}
