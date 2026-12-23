// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Full-width C674x instructions used by V1.03 startup.

use super::{Access, Cpu, Load, Op, fetch, signed};
use anyhow::{Context as _, Result, bail, ensure};

// Once branches, immediates and NOPs are resolved, bits 11 through 2 select
// the instruction family. Exclude the unit bit and the parallel bit.
// Individual decoders retain their full operand and PC checks. The
// delayed integer form with 0x340f0 requires bits above this table.
// Its low field 0x0f0 falls into Other.
#[derive(Clone, Copy)]
enum Group {
    Single,
    Product,
    Transfer,
    Relative,
    Other,
}

static COMPUTE: [Group; 1024] = {
    let mut groups = [Group::Other; 1024];
    let mut remaining = groups.as_mut_slice();
    let mut op = 0_u32;
    while let [family, rest @ ..] = remaining {
        *family = match op {
            0xe00 | 0x218 | 0xe18 | 0x238 | 0x2b8 | 0xe38 | 0xeb8 | 0x158 | 0x178 | 0x958
            | 0x938 | 0xea0 | 0xe60 | 0xe20 | 0xf60 | 0xfa0 => Group::Single,
            0x030 | 0x070 | 0x080 | 0x100 | 0x180 | 0x1b0 | 0x280 | 0x330 | 0x380 | 0x480
            | 0x500 | 0x570 | 0x580 | 0x630 | 0x670 | 0x680 | 0x6b0 | 0x730 | 0x780 | 0x7b0
            | 0x800 | 0x880 | 0x900 | 0x980 | 0xa00 | 0xa80 | 0xb00 | 0xb80 | 0xc00 | 0xc80
            | 0xd00 | 0xd80 | 0xe80 | 0xf00 | 0xf80 => Group::Product,
            _ if op & 0xc == 4 => Group::Transfer,
            _ if op & 0xc == 12 && matches!(op >> 4 & 7, 0 | 1 | 3 | 5 | 6 | 7) => Group::Relative,
            _ => Group::Other,
        };
        remaining = rest;
        op += 4;
    }
    groups
};

const fn low_signed(value: u32) -> i32 {
    signed(value, 16).cast_signed()
}

const fn high_signed(value: u32) -> i32 {
    signed(value >> 16, 16).cast_signed()
}

const fn low_unsigned(value: u32) -> i32 {
    (value & 0xffff).cast_signed()
}

const fn high_unsigned(value: u32) -> i32 {
    (value >> 16).cast_signed()
}

struct Product {
    value: u64,
    pair: bool,
    saturate: bool,
}

const fn result(value: u64, pair: bool, saturate: bool) -> Product {
    Product {
        value,
        pair,
        saturate,
    }
}

const fn product(a: i32, b: i32) -> u32 {
    a.wrapping_mul(b).cast_unsigned()
}

const fn smpy_lane(a: i32, b: i32) -> (u32, bool) {
    let product = a.wrapping_mul(b);
    let shifted = product.saturating_mul(2);
    (shifted.cast_unsigned(), shifted != product.wrapping_mul(2))
}

fn mul(a: i32, b: i32) -> Product {
    Product {
        value: u64::from(product(a, b)),
        pair: false,
        saturate: false,
    }
}

fn smpy(a: i32, b: i32) -> Product {
    let (value, saturate) = smpy_lane(a, b);
    Product {
        value: u64::from(value),
        pair: false,
        saturate,
    }
}

// TI SPRUFE8B DOTPU4: four unsigned byte products summed into one
// 32-bit result. The sum of four 8x8 products fits 18 unsigned bits.
fn dotpu4(left: u32, right: u32) -> Product {
    let mut sum = 0_u32;
    let mut shift = 0;
    while shift < 32 {
        let a = (left >> shift) & 0xff;
        let b = (right >> shift) & 0xff;
        sum += a * b;
        shift += 8;
    }
    result(u64::from(sum), false, false)
}

// TI SPRUFE8B Figure E-4 signed and unsigned 16x16 products.
fn multiply_16(op: u32, left: u32, right: u32) -> Result<Product> {
    Ok(match op & 0xffc {
        0x030 | 0x330 => {
            // MPY2 retains both signed products. DOTP2 adds them.
            let lane =
                |shift: u32| signed(left >> shift, 16).wrapping_mul(signed(right >> shift, 16));
            let (lo, hi) = (lane(0), lane(16));
            if op & 0xffc == 0x030 {
                Product {
                    value: u64::from(lo) | u64::from(hi) << 32,
                    pair: true,
                    saturate: false,
                }
            } else {
                Product {
                    value: u64::from(lo.wrapping_add(hi)),
                    pair: false,
                    saturate: false,
                }
            }
        }
        0x070 => {
            // SMPY2 doubles both signed halfword products with saturation.
            let lane = |shift: u32| {
                let a = signed(left >> shift, 16).cast_signed();
                let b = signed(right >> shift, 16).cast_signed();
                smpy_lane(a, b)
            };
            let (lo, lo_sat) = lane(0);
            let (hi, hi_sat) = lane(16);
            Product {
                value: u64::from(lo) | u64::from(hi) << 32,
                pair: true,
                saturate: lo_sat || hi_sat,
            }
        }
        0x080 => mul(high_signed(left), high_signed(right)),
        0x100 => smpy(high_signed(left), high_signed(right)),
        0x180 => mul(high_signed(left), high_unsigned(right)),
        0x280 => mul(high_unsigned(left), high_signed(right)),
        0x380 => mul(high_unsigned(left), high_unsigned(right)),
        0x480 => mul(high_signed(left), low_signed(right)),
        0x500 => smpy(high_signed(left), low_signed(right)),
        0x580 => mul(high_signed(left), low_unsigned(right)),
        0x680 => mul(high_unsigned(left), low_signed(right)),
        0x780 => mul(high_unsigned(left), low_unsigned(right)),
        0x880 => mul(low_signed(left), high_signed(right)),
        0x900 => smpy(low_signed(left), high_signed(right)),
        0x980 => mul(low_signed(left), high_unsigned(right)),
        0xa80 => mul(low_unsigned(left), high_signed(right)),
        0xb80 => mul(low_unsigned(left), high_unsigned(right)),
        0xc00 => mul(signed(op >> 13 & 31, 5).cast_signed(), low_signed(right)),
        0xc80 => mul(low_signed(left), low_signed(right)),
        0xd00 => smpy(low_signed(left), low_signed(right)),
        0xd80 => mul(low_signed(left), low_unsigned(right)),
        0xe80 => mul(low_unsigned(left), low_signed(right)),
        0xf00 => mul(signed(op >> 13 & 31, 5).cast_signed(), low_unsigned(right)),
        0xf80 => mul(low_unsigned(left), low_unsigned(right)),
        _ => bail!("unsupported delayed DSP operation"),
    })
}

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
            0xf20 if lhs == 0 => r & 0x7fff_ffff,
            0x040 if rhs == 0 => k,
            0x358 if lhs == 0 => r.cast_signed().saturating_abs().cast_unsigned(), // ABS.L
            0x358 if lhs == 5 => signed(rhs, 5),                                   // MVK.L
            0x0a0 if lhs == 0 => r,
            0xfd8 | 0x6a0 | 0x8f0 => k | r,
            0xf58 | 0x7a0 | 0x9f0 => k & r,
            0xf78 | 0x7e0 | 0x9b0 => l & r,
            0x058 | 0x1a0 | 0xaf0 => r.wrapping_add(k),
            // SADD.L and SADD.S saturate the signed sum to 32 bits.
            0x278 | 0x820 => self.saturating_sum(l.cast_signed(), r.cast_signed())?,
            0x840 | 0x078 | 0x1e0 | 0xab0 => r.wrapping_add(l),
            // PACKHL2 takes the upper half of src1 and the lower half
            // of src2. ADD2 wraps in each lane without carrying across.
            0x398 | 0x220 => (l & 0xffff_0000) | (r & 0xffff),
            0x0b8 | 0x060 | 0x930 => {
                (l.wrapping_add(r) & 0xffff) | (l & 0xffff_0000).wrapping_add(r & 0xffff_0000)
            }
            0xde0 => (r.cast_signed() >> (l & 63).min(31)).cast_unsigned(),
            0x9e0 => r.checked_shr(l & 63).unwrap_or(0),
            0xce0 => r.checked_shl(l & 63).unwrap_or(0),
            0xaf8 => u32::from(l.cast_signed() < r.cast_signed()),
            0xff8 | 0x6e0 | 0x8b0 => l | r,
            0xf98 | 0xdb0 => l & !r,
            0xda0 => (r.cast_signed() >> lhs).cast_unsigned(),
            0x9d8 => u32::from(lhs > r),
            0x9f8 => u32::from(l > r),
            0xa40 => local.wrapping_add(l << 1),
            0xac0 => local.wrapping_sub(l << 1),
            0xb40 => local.wrapping_add(lhs << 1),
            0xc40 => local.wrapping_add(l << 2),
            0xcc0 if op & 0x1000 != 0 => local.wrapping_sub(l << 2),
            0xd40 => local.wrapping_add(lhs << 2),
            0xdc0 => local.wrapping_sub(lhs << 2),
            0xe40 => local.wrapping_add(l << 3),
            0xec0 => local.wrapping_add(lhs << 3),
            0x9a0 => r >> lhs,
            // TI SPRUFE8B SSHL: signed left shift with 32-bit saturation.
            // Stock V1.03 uses the shift-16 form.
            0x8a0 => self.saturating_shift(r.cast_signed(), lhs)?,
            // MAX2.L/MAX2.S and MIN2.L/MIN2.S compare signed halfwords
            // independently. TI SPRUFE8B pp. 306, 311.
            0x858 | 0xf70 => {
                let low = signed(r, 16).cast_signed().max(signed(l, 16).cast_signed());
                let high = (r.cast_signed() >> 16).max(l.cast_signed() >> 16);
                (low.cast_unsigned() & 0xffff) | (high.cast_unsigned() << 16)
            }
            0x838 | 0xf30 => {
                let low = signed(r, 16).cast_signed().min(signed(l, 16).cast_signed());
                let high = (r.cast_signed() >> 16).min(l.cast_signed() >> 16);
                (low.cast_unsigned() & 0xffff) | (high.cast_unsigned() << 16)
            }
            0x940 => r.wrapping_add(lhs),
            0x9c0 => r.wrapping_sub(lhs),
            0x0d8 | 0x5a0 => k.wrapping_sub(r),
            0x018 | 0xff0 => (l << 16) | (r & 0xffff),
            0x3d8 => (l & 0xffff_0000) | (r >> 16),
            0xd18 => {
                ((l & 0x00ff_0000) << 8)
                    | ((l & 0xff) << 16)
                    | ((r & 0x00ff_0000) >> 8)
                    | (r & 0xff)
            }
            0x2f8 => self.regs.read(cross, lhs)?.wrapping_sub(local),
            0x8c0 => local.wrapping_sub(l),
            0xd70 | 0x5e0 | 0x0f8 => l.wrapping_sub(r),
            0xca0 => r << lhs,
            0xbd8 => u32::from(lhs < r),
            0x2a0 | 0xdd8 | 0xbf0 => k ^ r,
            0x2e0 | 0xdf8 => l ^ r,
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
        } else if pred == 1 && matches!(op & 0xffc, 0x5b0 | 0x5f0) {
            self.delayed_integer(op, b, dst)?;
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
        } else if matches!(op & 0xfc, 0x88 | 0xc8) {
            self.bit_field(op, b, dst)?;
        } else if matches!(op & 0xfc, 8 | 0x48) {
            // EXT and EXTU.S use two five-bit shifts. Bit 12 belongs to
            // the second shift, so both operands use the same bank.
            let source = self.regs.read(b, op >> 18 & 31)?;
            let left = op >> 13 & 31;
            let right = op >> 8 & 31;
            let value = source << left;
            self.next.write(
                b,
                dst,
                if op & 0x40 == 0 {
                    value >> right
                } else {
                    (value.cast_signed() >> right).cast_unsigned()
                },
            )?;
        } else if op & 0x3c == 0x28 {
            let imm = op >> 7 & 0xffff;
            let value = if op & 0x40 == 0 {
                signed(imm, 16)
            } else {
                (imm << 16) | (self.regs.read(b, dst)? & 0xffff)
            };
            self.next.write(b, dst, value)?;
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
        } else if op == 0x0001_e000 {
            // IDLE waits for a scheduled interrupt. It is never NOP 16.
            ensure!(
                insn.pc == 0x8000_8d10 && !insn.parallel && self.completion.is_some(),
                "DSP IDLE without a pending event"
            );
        } else if op & !0x1e000 == 0 {
            self.wait = self.wait.max(op >> 13);
        } else {
            self.compute(insn, op, b, dst)?;
        }
        self.progress.wide += 1;
        Ok(())
    }

    fn compute(&mut self, insn: Op, op: u32, b: bool, dst: u32) -> Result<()> {
        if op == 0x0244_8dfa && insn.pc == 0x1180_0470 {
            self.frame_continue_loop_packet(insn)?;
        }
        if matches!(
            (insn.pc, op),
            (0x1180_04ec, 0x037b_edfa) | (0x1180_1b48, 0x0344_9dfa) | (0x1180_1b74, 0x0344_ddfa)
        ) {
            self.frame_decode_loop_packet(insn)?;
        }
        match COMPUTE.get((op >> 2 & 1023) as usize) {
            Some(Group::Single) => self.single(op, b, dst)?,
            Some(Group::Product) => self.delayed_integer(op, b, dst)?,
            Some(Group::Transfer)
                if matches!(
                    (insn.pc, op),
                    (0x1181_bf2c, 0x0a48_3564) | (0x1181_bf38, 0x0b44_3564)
                ) =>
            {
                // The 17-coefficient descriptor places these reverse LDDW
                // pointers four bytes into each doubleword. Model reads of
                // the containing doubleword only at these two sites. Keep
                // the low bits on writeback and all other alignment checks.
                let reg = op >> 18 & 31;
                let ptr = self.regs.read(false, reg)?;
                ensure!(ptr & 7 == 4, "wrong DSP FIR reverse alignment");
                self.access(ptr & !7, 8, false, dst, true, Access::Aligned)?;
                self.next.write(false, reg, ptr.wrapping_sub(8))?;
            }
            Some(Group::Transfer) => self.transfer(op)?,
            Some(Group::Relative) => {
                let width = match op & 0x70 {
                    0x10 | 0x30 => 1,
                    0x00 | 0x50 => 2,
                    _ => 4,
                };
                let load = matches!(op & 0x70, 0x00 | 0x10 | 0x60);
                let base = self.regs.read(true, 14 + ((op >> 7) & 1))?;
                self.access(
                    base.wrapping_add((op >> 8 & 0x7fff) * width),
                    width as usize,
                    b,
                    dst,
                    load,
                    Access::Aligned,
                )?;
            }
            _ if op & 0x3_fffc == 0x3_40f0 => self.delayed_integer(op, b, dst)?,
            // Figure E-2 unary .M format. The low field 0x0f0 is shared
            // with MVD (opfield 11010), handled above; the other E-2
            // opfields remain unsupported.
            _ if op & 0xffc == 0x0f0 && op >> 13 & 31 == 0x1e => self.bitc4(op, b, dst)?,
            _ if self.power_op(insn.pc, op)? => (),
            _ => self.control(insn, op)?,
        }
        Ok(())
    }

    // SET and CLR.S use inclusive bit indices. The high index includes
    // bit 12, so even fields above bit 15 use the local register bank.
    fn bit_field(&mut self, op: u32, b: bool, dst: u32) -> Result<()> {
        let high = op >> 8 & 31;
        let low = op >> 13 & 31;
        ensure!(low <= high, "invalid DSP bit field");
        let mask = (u32::MAX >> (31 - high)) & (u32::MAX << low);
        let r = self.regs.read(b, op >> 18 & 31)?;
        self.next
            .write(b, dst, if op & 0x40 == 0 { r | mask } else { r & !mask })
    }

    // TI SPRUFE8B BITC4: count the set bits in each byte of src2.
    // Figure E-2 unary .M format, opfield 11110, two-cycle with one
    // delay slot. Bit 12 selects the opposite bank for src2.
    fn bitc4(&mut self, op: u32, b: bool, dst: u32) -> Result<()> {
        let source = self.regs.read(b ^ (op & 0x1000 != 0), op >> 18 & 31)?;
        let mut result = 0_u32;
        for shift in (0..32_u32).step_by(8) {
            result |= (source >> shift & 0xff).count_ones() << shift;
        }
        self.loads.push_back(Load {
            due: self.clock + 2,
            bank: b,
            reg: dst,
            pair: false,
            value: u64::from(result),
        });
        Ok(())
    }

    // The 16x16 .M products have one delay slot. MVD and the wider
    // integer products retire one cycle before a parallel load.
    fn delayed_integer(&mut self, op: u32, b: bool, dst: u32) -> Result<()> {
        let left = self.regs.read(b, op >> 13 & 31)?;
        let right = self.regs.read(b ^ (op & 0x1000 != 0), op >> 18 & 31)?;
        let Product {
            value,
            pair,
            saturate,
        } = self.integer_product(op, b, left, right)?;
        if pair {
            ensure!(dst & 1 == 0, "unpaired DSP multiply destination");
        }
        let due = self.clock
            + if matches!(
                op & 0xffc,
                0x080
                    | 0x100
                    | 0x180
                    | 0x280
                    | 0x380
                    | 0x480
                    | 0x500
                    | 0x580
                    | 0x680
                    | 0x6b0
                    | 0x730
                    | 0x780
                    | 0x7b0
                    | 0x880
                    | 0x900
                    | 0x980
                    | 0xa80
                    | 0xb80
                    | 0xc00
                    | 0xc80
                    | 0xd00
                    | 0xd80
                    | 0xe80
                    | 0xf00
                    | 0xf80
            ) {
                2
            } else {
                4
            };
        if saturate {
            self.schedule_saturation(due + 1)?;
        }
        self.loads.push_back(Load {
            due,
            bank: b,
            reg: dst,
            pair,
            value,
        });
        Ok(())
    }

    fn integer_product(&self, op: u32, b: bool, left: u32, right: u32) -> Result<Product> {
        match op & 0xffc {
            0x030 | 0x070 | 0x080 | 0x100 | 0x180 | 0x280 | 0x330 | 0x380 | 0x480 | 0x500
            | 0x580 | 0x680 | 0x780 | 0x880 | 0x900 | 0x980 | 0xa80 | 0xb80 | 0xc00 | 0xc80
            | 0xd00 | 0xd80 | 0xe80 | 0xf00 | 0xf80 => multiply_16(op, left, right),
            _ => self.other_product(op, b, left, right),
        }
    }

    fn saturating_sum(&mut self, left: i32, right: i32) -> Result<u32> {
        let sum = left.saturating_add(right);
        if sum != left.wrapping_add(right) {
            self.schedule_saturation(self.clock + 2)?;
        }
        Ok(sum.cast_unsigned())
    }

    fn saturating_shift(&mut self, value: i32, shift: u32) -> Result<u32> {
        let shifted = (i64::from(value) << shift).clamp(i64::from(i32::MIN), i64::from(i32::MAX));
        if shifted != i64::from(value.wrapping_shl(shift)) {
            self.schedule_saturation(self.clock + 2)?;
        }
        Ok(i32::try_from(shifted)
            .context("SSHL saturation")?
            .cast_unsigned())
    }

    // TI SPRUFE8B SSHVL/SSHVR: signed shift count clamped to -31..31,
    // with saturating left shifts and arithmetic right shifts. Both are
    // two-cycle .M instructions with one delay slot.
    fn sshv(op: u32, left: u32, right: u32) -> Result<Product> {
        let shift = left.cast_signed().clamp(-31, 31);
        let left_shift = |amount: i32| -> Result<(u32, bool)> {
            let shifted = (i64::from(right.cast_signed()) << amount)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
            let value = i32::try_from(shifted)
                .context("SSHVL/SSHVR saturation")?
                .cast_unsigned();
            let amount = u32::try_from(amount).context("SSHVL/SSHVR shift")?;
            let unsaturated = right.cast_signed().wrapping_shl(amount);
            Ok((value, shifted != i64::from(unsaturated)))
        };
        let (value, saturate) = if op & 0xffc == 0x730 {
            if shift >= 0 {
                left_shift(shift)?
            } else {
                ((right.cast_signed() >> -shift).cast_unsigned(), false)
            }
        } else if shift >= 0 {
            ((right.cast_signed() >> shift).cast_unsigned(), false)
        } else {
            left_shift(-shift)?
        };
        Ok(result(u64::from(value), false, saturate))
    }

    // DDOTPL2 and DDOTPH2 select adjacent, overlapping pairs of signed
    // halfwords from a register pair. Each dot product saturates
    // separately before the later ADD.
    fn ddotp(&self, op: u32, b: bool, left: u32, right: u32) -> Result<Product> {
        let reg = op >> 13 & 31;
        ensure!(reg & 1 == 0, "unpaired DSP double dot product");
        let hi = self.regs.read(b, reg + 1)?;
        let mid = (hi << 16) | (left >> 16);
        let (a, b) = if op & 0xffc == 0x5b0 {
            (left, mid)
        } else {
            (mid, hi)
        };
        let dot = |x: u32| {
            let lane = |w: u32| signed(w, 16).cast_signed();
            let lo = lane(x) * lane(right);
            let hi = lane(x >> 16) * lane(right >> 16);
            let sum = lo.saturating_add(hi);
            (sum.cast_unsigned(), sum != lo.wrapping_add(hi))
        };
        let (low, low_sat) = dot(a);
        let (high, high_sat) = dot(b);
        Ok(result(
            u64::from(low) | u64::from(high) << 32,
            true,
            low_sat || high_sat,
        ))
    }

    fn other_product(&self, op: u32, b: bool, left: u32, right: u32) -> Result<Product> {
        Ok(match op & 0xffc {
            0x7b0 => result(u64::from(right.rotate_left(op >> 13 & 31)), false, false),
            0x730 | 0x6b0 => Self::sshv(op, left, right)?,
            0x5b0 | 0x5f0 => self.ddotp(op, b, left, right)?,
            0x570 => {
                // MPYLI sign extends only the first operand's low halfword.
                let m = i64::from(signed(left, 16).cast_signed());
                let n = i64::from(right.cast_signed());
                result((m * n).cast_unsigned(), true, false)
            }
            0x630 => result(u64::from(left) * u64::from(right), true, false),
            0x670 => result(
                i64::from(left)
                    .wrapping_mul(i64::from(right.cast_signed()))
                    .cast_unsigned(),
                true,
                false,
            ),
            0x800 => result(u64::from(left.wrapping_mul(right)), false, false),
            0xa00 => result(
                i64::from(left.cast_signed())
                    .wrapping_mul(i64::from(right.cast_signed()))
                    .cast_unsigned(),
                true,
                false,
            ),
            0xb00 => result(
                i64::from(left.cast_signed())
                    .wrapping_mul(i64::from(right))
                    .cast_unsigned(),
                true,
                false,
            ),
            0x0f0 => result(u64::from(right), false, false),
            0x1b0 => dotpu4(left, right),
            _ => bail!("unsupported delayed DSP operation"),
        })
    }

    // The body begins after the execute packet that carries the marker
    // and its parallel setup operations.
    fn loop_body_start(&self, insn: Op) -> Result<u32> {
        let mut next = insn.next;
        let mut parallel = insn.parallel;
        for _ in 0..7 {
            if !parallel {
                break;
            }
            let op = fetch(&self.memory.bytes, next)?;
            next = op.next;
            parallel = op.parallel;
        }
        Ok(next)
    }

    // The D-STAR frame continue marker is only valid with its parallel
    // setup packet and the expected loop body start.
    fn frame_continue_loop_packet(&self, insn: Op) -> Result<()> {
        let marker = fetch(&self.memory.bytes, 0x1180_046e)?;
        let setup = fetch(&self.memory.bytes, insn.next)?;
        ensure!(
            insn.pc == 0x1180_0470
                && insn.bits == 0x0244_8dfa
                && !insn.short
                && insn.parallel
                && insn.header == 0xed00_3880
                && insn.next == 0x1180_0474
                && marker.pc == 0x1180_046e
                && marker.bits == 0x0ce7
                && marker.short
                && marker.parallel
                && marker.header == 0xed00_3880
                && marker.next == 0x1180_0470
                && setup.pc == 0x1180_0474
                && setup.bits == 0xdaef
                && setup.short
                && !setup.parallel
                && setup.header == 0xed00_3880
                && setup.next == 0x1180_0476,
            "unexpected DSP D-STAR frame continue loop packet"
        );
        Ok(())
    }

    // The D-STAR frame decode marker is only valid with its parallel
    // setup packet and the expected loop body start.
    fn frame_decode_loop_packet(&self, insn: Op) -> Result<()> {
        if insn.pc == 0x1180_1b74 {
            let marker = fetch(&self.memory.bytes, 0x1180_1b70)?;
            let setup1 = fetch(&self.memory.bytes, 0x1180_1b72)?;
            let setup3 = fetch(&self.memory.bytes, 0x1180_1b78)?;
            ensure!(
                insn.bits == 0x0344_ddfa
                    && !insn.short
                    && insn.parallel
                    && insn.header == 0xeac0_2308
                    && insn.next == 0x1180_1b78
                    && marker.pc == 0x1180_1b70
                    && marker.bits == 0x0ce7
                    && marker.short
                    && marker.parallel
                    && marker.header == 0xeac0_2308
                    && marker.next == 0x1180_1b72
                    && setup1.pc == 0x1180_1b72
                    && setup1.bits == 0x73c6
                    && setup1.short
                    && setup1.parallel
                    && setup1.header == 0xeac0_2308
                    && setup1.next == 0x1180_1b74
                    && setup3.pc == 0x1180_1b78
                    && setup3.bits == 0x0393
                    && setup3.short
                    && !setup3.parallel
                    && setup3.header == 0xeac0_2308
                    && setup3.next == 0x1180_1b7a
                    && self.loop_body_start(marker)? == 0x1180_1b7a,
                "unexpected DSP frame decode loop packet"
            );
            return Ok(());
        }
        let (marker_pc, header, entry) = match insn.pc {
            0x1180_04ec => (0x1180_04e8, 0xe240_0300, 0x1180_04f0),
            0x1180_1b48 => (0x1180_1b44, 0xe900_30c0, 0x1180_1b4c),
            _ => bail!("unexpected DSP frame decode setup"),
        };
        let marker = fetch(&self.memory.bytes, marker_pc)?;
        ensure!(
            !insn.short
                && !insn.parallel
                && insn.header == header
                && insn.next == entry
                && marker.pc == marker_pc
                && marker.bits == 0x0083_a000
                && !marker.short
                && marker.parallel
                && marker.header == header
                && marker.next == insn.pc
                && self.loop_body_start(marker)? == entry,
            "unexpected DSP frame decode loop packet"
        );
        Ok(())
    }

    // The D-STAR frame tail marker is only valid with its parallel
    // setup packet and the expected loop body start.
    fn frame_tail_loop_packet(&self, insn: Op) -> Result<()> {
        let setup = fetch(&self.memory.bytes, insn.next)?;
        ensure!(
            !insn.short
                && insn.parallel
                && insn.header == 0xe480_0c00
                && insn.next == 0x1180_0310
                && setup.pc == 0x1180_0310
                && setup.bits == 0x0297_edf8
                && !setup.short
                && !setup.parallel
                && setup.header == 0xe480_0c00
                && setup.next == 0x1180_0314,
            "unexpected DSP D-STAR frame tail loop packet"
        );
        Ok(())
    }

    // Named control registers, bit fields and software loop markers.
    fn control(&mut self, insn: Op, op: u32) -> Result<()> {
        match op {
            0x077c_03a2 if insn.pc == 0x1181_bef8 => {
                ensure!(
                    matches!(self.regs.read(true, 31)?, 4 | 8),
                    "wrong DSP FIR reload count"
                );
            }
            0x077c_03a2 if insn.pc == 0x1181_e354 => {
                ensure!(
                    self.regs.read(true, 31)? == 20,
                    "unexpected DSP reload count"
                );
            }
            0x0193_ff48 => {
                self.next
                    .write(false, 3, 0u32.wrapping_sub(self.regs.read(false, 4)? & 1))?;
            }
            0x0190_03a2 => ensure!(
                self.regs.read(true, 4)? == 0xffff,
                "unexpected interrupt clear mask"
            ),
            0x0284_03e2 => self.next.write(true, 5, self.regs.csr)?,
            0x0904_03e2 => self.next.write(true, 18, self.regs.csr)?,
            0x0210_03e2 => self.next.write(true, 4, self.regs.ier)?,
            0x0210_03a2 => self.next.ier = self.regs.read(true, 4)?,
            0x0094_03a2 => self.next.csr = self.regs.read(true, 5)?,
            0x00d4_03a2 => self.next.csr = self.regs.read(true, 21)?,
            0x0404_03e2 => self.next.write(true, 8, self.regs.csr)?,
            0x00a0_03a2 => self.next.csr = self.regs.read(true, 8)?,
            0x0504_03e2 => self.next.write(true, 10, self.regs.csr)?,
            0x00a8_03a2 => self.next.csr = self.regs.read(true, 10)?,
            0x0848_03e2 | 0x02c8_03e2 => self.next.write(true, op >> 23, self.regs.fadcr)?,
            0x0914_03a2 | 0x0940_03a2 => self.next.fadcr = self.regs.read(true, op >> 18 & 31)?,
            0x068c_13a2 => self.next.ilc = self.regs.read(false, 3)?,
            0x0684_13a2 => self.next.ilc = self.regs.read(false, 1)?,
            0x0698_03a2 => self.next.ilc = self.regs.read(true, 6)?,
            0x06c0_03a2 => self.next.ilc = self.regs.read(true, 16)?,
            0x0680_13a2 => self.next.ilc = self.regs.read(false, 0)?,
            0x0384_03e2 => self.next.write(true, 7, self.regs.csr)?,
            0x01f4_13a2 => ensure!(
                self.regs.read(false, 29)?.is_power_of_two(),
                "invalid interrupt clear"
            ),
            0x009c_03a2 => self.next.csr = self.regs.read(true, 7)?,
            // Predicated SPLOOPW 9. The one-time SPMASK move is
            // outside the repeated byte store/increment/test body.
            0x0403_e000 if insn.pc == 0x1182_5f74 => (),
            0x0003_4000 if insn.pc == 0x1182_5f98 => {
                self.progress.filled += 1;
                if self.regs.read(false, 0)? != 0 {
                    self.pc = 0x1182_5f84;
                }
            }
            0x06a4_13a2 => self.next.ilc = self.regs.read(false, 9)?,
            0x06c0_13a2 => self.next.ilc = self.regs.read(false, 16)?,
            0x06c4_13a2 if insn.pc == 0x1180_84f0 => self.next.ilc = self.regs.read(false, 17)?,
            0x0510_03a2 => ensure!(self.regs.read(true, 4)? == 0, "expected TSCL restart"),
            0x0204_03e2 => self.next.write(true, 4, self.regs.csr)?,
            0x0090_03a2 => self.next.csr = self.regs.read(true, 4)?,
            0x0268_03e2 => self
                .next
                .write(true, 4, self.regs.tsr & !1 | (self.regs.csr & 1))?,
            0x0d10_03a2 => {
                let value = self.regs.read(true, 4)?;
                self.next.tsr = value & !1;
                self.next.csr = self.regs.csr & !1 | (value & 1);
            }
            0x0290_13a2 => self.next.istp = self.regs.read(false, 4)?,
            0x0694_13a2 => self.next.ilc = self.regs.read(false, 5)?,
            0x0694_03a2 => self.next.ilc = self.regs.read(true, 5)?,
            0x0774_03a2 if insn.pc == 0x1181_cf84 => {
                ensure!(
                    matches!(self.regs.read(true, 29)?, 2 | 5 | 14),
                    "wrong DSP Q15 FIR reload"
                );
            }
            0x06a4_03a2 => self.next.ilc = self.regs.read(true, 9)?,
            0x06a0_13a2 => self.next.ilc = self.regs.read(false, 8)?,
            0x0690_13a2 => self.next.ilc = self.regs.read(false, 4)?,
            0x06f8_03a2 => self.next.ilc = self.regs.read(true, 30)?,
            0x06f0_03a2 => self.next.ilc = self.regs.read(true, 28)?,
            0x06f4_03a2 => self.next.ilc = self.regs.read(true, 29)?,
            0x06fc_13a2 => self.next.ilc = self.regs.read(false, 31)?,
            0x0698_13a2 => self.next.ilc = self.regs.read(false, 6)?,
            0x06fc_03a2 => self.next.ilc = self.regs.read(true, 31)?,
            0x06dc_03a2 => self.next.ilc = self.regs.read(true, 23)?,
            0x0680_03a2 => self.next.ilc = self.regs.read(true, 0)?,
            0x0690_03a2 => self.next.ilc = self.regs.read(true, 4)?,
            0x0003_8000 => self.loop_start = Some(insn.next),
            0x0083_8000 => self.loop_start = Some(insn.pc + 8),
            0x0083_a000 => self.loop_start = Some(self.loop_body_start(insn)?),
            0x0003_a000 if insn.pc == 0x1180_030c => {
                self.frame_tail_loop_packet(insn)?;
                self.loop_start = Some(self.loop_body_start(insn)?);
            }
            _ if self.completion.is_some() => self.interrupt_control(op)?,
            _ => self.alu(op)?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::CSR_SAT;
    use super::*;
    use crate::dsp::reset::{packet::BASE, prefix::Trace};

    #[test]
    fn sshl_saturates_signed_left_shifts_without_wrapping() -> Result<(), Box<dyn std::error::Error>>
    {
        for (value, shift, expected) in [
            (0_i32, 0, 0),
            (5, 0, 5),
            (-5, 1, -10),
            (0x0000_8000, 16, i32::MAX),
            (-0x0000_8000, 16, i32::MIN),
            (1, 31, i32::MAX),
            (-1, 31, i32::MIN),
            (-2, 31, i32::MIN),
            (0, 31, 0),
        ] {
            // A4 = SSHL(A3, immediate shift), TI SPRUFE8B opcode 0x8a0.
            let op = (4 << 23) | (3 << 18) | (shift << 13) | 0x8a0;
            let data: Vec<u8> = [op, 0, 0, 0, 0, 0, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 3, value.cast_unsigned())?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 4)?,
                expected.cast_unsigned(),
                "SSHL {value} << {shift}"
            );
        }
        Ok(())
    }

    fn delayed_shift(op: u32, bank: bool, src1: u32, src2: u32) -> Result<(u32, u32, u32)> {
        let data: Vec<u8> = [op, 0, 0, 0, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(bank, 4, src1)?;
        cpu.regs.write(bank, 6, src2)?;
        cpu.issue()?;
        let after_issue = cpu.regs.read(bank, 6)?;
        cpu.issue()?;
        let after_delay = cpu.regs.read(bank, 6)?;
        cpu.issue()?;
        let after_retire = cpu.regs.read(bank, 6)?;
        Ok((after_issue, after_delay, after_retire))
    }

    #[test]
    fn sshvl_shifts_with_clamped_signed_counts_and_one_delay_slot()
    -> Result<(), Box<dyn std::error::Error>> {
        // SSHVL .M2 B6, B4, B6 from TI SPRUFE8B p. 495.
        let op = 0x0318_8732;
        for (shift, value, expected) in [
            (0_i32, 5_i32, 5_i32),
            (1, -5, -10),
            (31, 1, i32::MAX),
            (31, -1, i32::MIN),
            (31, i32::MIN, i32::MIN),
            (32, 1, i32::MAX),
            (-1, 0x187A_65FC, 0x0C3D_32FE),
            (-31, -4096, -1),
            (-32, i32::MIN, -1),
            (0, i32::MIN, i32::MIN),
        ] {
            let (after_issue, after_delay, after_retire) =
                delayed_shift(op, true, shift.cast_unsigned(), value.cast_unsigned())?;
            assert_eq!(after_issue, value.cast_unsigned(), "SSHVL issue {shift}");
            assert_eq!(after_delay, value.cast_unsigned(), "SSHVL delay {shift}");
            assert_eq!(
                after_retire,
                expected.cast_unsigned(),
                "SSHVL {value} << {shift}"
            );
        }
        Ok(())
    }

    #[test]
    fn sshvr_shifts_with_clamped_signed_counts_and_one_delay_slot()
    -> Result<(), Box<dyn std::error::Error>> {
        // SSHVR .M1 A6, A4, A6 from TI SPRUFE8B p. 497.
        let op = (6 << 23) | (6 << 18) | (4 << 13) | 0x6b0;
        for (shift, value, expected) in [
            (0_i32, i32::MIN, i32::MIN),
            (1, i32::MIN, 0xC000_0000_u32.cast_signed()),
            (31, i32::MIN, -1),
            (32, i32::MIN, -1),
            (-1, 1, 2),
            (-31, 1, i32::MAX),
            (-31, 2, i32::MAX),
            (-32, 1, i32::MAX),
            (-1, 0x4000_0000, i32::MAX),
            (-1, -0x4000_0000, i32::MIN),
        ] {
            let (after_issue, after_delay, after_retire) =
                delayed_shift(op, false, shift.cast_unsigned(), value.cast_unsigned())?;
            assert_eq!(after_issue, value.cast_unsigned(), "SSHVR issue {shift}");
            assert_eq!(after_delay, value.cast_unsigned(), "SSHVR delay {shift}");
            assert_eq!(
                after_retire,
                expected.cast_unsigned(),
                "SSHVR {value} >> {shift}"
            );
        }
        Ok(())
    }

    #[test]
    fn sshvl_cross_path_reads_the_opposite_bank() -> Result<(), Box<dyn std::error::Error>> {
        // SSHVL .M2X B6, B4, A6: x selects A6 as src2.
        let op = 0x0318_8732 | 0x1000;
        let data: Vec<u8> = [op, 0, 0, 0, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 4, 4)?;
        cpu.regs.write(false, 6, 3)?;
        cpu.regs.write(true, 6, 0xffff_ffff)?;
        for _ in 0..3 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(true, 6)?, 48, "SSHVL cross-path result");
        Ok(())
    }

    fn single(op: u32) -> Result<Cpu> {
        let data: Vec<u8> = [op, 0, 0, 0, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )
    }

    #[test]
    fn min2_selects_signed_halfword_minimum() -> Result<(), Box<dyn std::error::Error>> {
        // MIN2 .L1 A2, A8, A9 and MIN2 .S1 A2, A8, A9 (SPRUFE8B p. 311).
        for (op, label) in [
            ((9 << 23) | (8 << 18) | (2 << 13) | 0x838, "MIN2.L"),
            ((9 << 23) | (8 << 18) | (2 << 13) | 0xf30, "MIN2.S"),
        ] {
            let mut cpu = single(op)?;
            cpu.regs.write(false, 2, 0x3789_f23a)?;
            cpu.regs.write(false, 8, 0x04b8_4975)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 9)?, 0x04b8_f23a, "{label}");
        }
        // MIN2 .L2X B8, A2, B12 reads src2 from the opposite bank.
        let op = (12 << 23) | (2 << 18) | (8 << 13) | 0x1000 | 2 | 0x838;
        let mut cpu = single(op)?;
        cpu.regs.write(true, 8, 0x0a37_8001)?;
        cpu.regs.write(false, 2, 0x0124_8003)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 12)?, 0x0124_8001, "MIN2.L2X");
        Ok(())
    }

    #[test]
    fn sadd_s_saturates_signed_sums() -> Result<(), Box<dyn std::error::Error>> {
        // SADD .S1 A1, A2, A3 (SPRUFE8B p. 422).
        let op = (3 << 23) | (2 << 18) | (1 << 13) | 0x820;
        for (a, b, expected) in [
            (0x5a2e_51a3_u32, 0x012a_3fa2_u32, 0x5b58_9145_u32),
            (0x4367_71f2, 0x5a2e_51a3, 0x7fff_ffff),
            (0x8000_0000, 0x8000_0000, 0x8000_0000),
            (0x8000_0000, 0xffff_ffff, 0x8000_0000),
        ] {
            let mut cpu = single(op)?;
            cpu.regs.write(false, 1, a)?;
            cpu.regs.write(false, 2, b)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 3)?, expected, "SADD.S {a:#x} + {b:#x}");
        }
        Ok(())
    }

    #[test]
    fn mpysu_immediate_multiplies_signed_constant_by_unsigned_low_half()
    -> Result<(), Box<dyn std::error::Error>> {
        // MPYSU .M1 scst5, A1, A2 (SPRUFE8B p. 356).
        for (imm, value, expected) in [
            (2_i32, 0x0000_ffff_u32, 2_u32 * 0xffff),
            (-3, 0x0001_0002, (-3_i32 * 2).cast_unsigned()),
            (15, 0x8000_8000, 15_u32 * 0x8000),
        ] {
            let op = (2 << 23) | (1 << 18) | ((imm.cast_unsigned() & 31) << 13) | 0xf00;
            let mut cpu = single(op)?;
            cpu.regs.write(false, 1, value)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 2)?, 0, "MPYSU issue");
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 2)?, 0, "MPYSU delay");
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 2)?,
                expected,
                "MPYSU {imm} * {value:#x}"
            );
        }
        // MPYSU .M1X scst5, B1, A2 uses the cross path for src2.
        let op = (2 << 23) | (1 << 18) | (2 << 13) | 0x1000 | 0xf00;
        let mut cpu = single(op)?;
        cpu.regs.write(true, 1, 0xffff)?;
        cpu.issue()?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 2)?, 2 * 0xffff, "MPYSU cross path");
        Ok(())
    }

    #[test]
    fn mvc_csr_encodings_are_single_cycle() -> Result<(), Box<dyn std::error::Error>> {
        // MVC .S2 CSR, B18 (0x090403e2) and MVC .S2 B21, CSR (0x00d403a2).
        let mut cpu = single(0x0904_03e2)?;
        cpu.regs.csr = 0x0001_0300;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 18)?, 0x0001_0300, "MVC CSR read");
        let mut cpu = single(0x00d4_03a2)?;
        cpu.regs.write(true, 21, 0x0001_0100)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.csr, 0x0001_0100, "MVC CSR write");
        Ok(())
    }

    #[test]
    fn sshvr_cross_path_reads_the_opposite_bank() -> Result<(), Box<dyn std::error::Error>> {
        // SSHVR .M2X B6, B4, A6: x selects A6 as src2.
        let op = (6 << 23) | (6 << 18) | (4 << 13) | 0x6b0 | 0x1000 | 2;
        let mut cpu = single(op)?;
        cpu.regs.write(true, 4, 4)?;
        cpu.regs.write(false, 6, 0x8000_0000)?;
        cpu.regs.write(true, 6, 0xffff_ffff)?;
        for _ in 0..3 {
            cpu.issue()?;
        }
        assert_eq!(
            cpu.regs.read(true, 6)?,
            0xf800_0000,
            "SSHVR cross-path result"
        );
        Ok(())
    }

    fn multiply_insn(op: u32, dst: u32, src1: u32, src2: u32, x: bool, side: bool) -> u32 {
        (dst << 23)
            | (src2 << 18)
            | (src1 << 13)
            | (u32::from(x) << 12)
            | op
            | (u32::from(side) << 1)
    }

    fn multiply_result(
        insn: u32,
        side: bool,
        src1: u32,
        src2: u32,
        x: bool,
        left: u32,
        right: u32,
    ) -> Result<u32> {
        let mut cpu = single(insn)?;
        let dst = insn >> 23 & 31;
        cpu.regs.write(side, dst, 0xdead_beef)?;
        cpu.regs.write(side, src1, left)?;
        cpu.regs.write(side ^ x, src2, right)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(side, dst)?,
            0xdead_beef,
            "multiply wrote at issue"
        );
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(side, dst)?,
            0xdead_beef,
            "multiply wrote in delay slot"
        );
        cpu.issue()?;
        cpu.regs.read(side, dst)
    }

    fn immediate_multiply(insn: u32, src2: u32, value: u32) -> Result<u32> {
        let mut cpu = single(insn)?;
        let dst = insn >> 23 & 31;
        cpu.regs.write(false, dst, 0xdead_beef)?;
        cpu.regs.write(false, 13, 0x1234_5678)?;
        cpu.regs.write(false, src2, value)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, dst)?,
            0xdead_beef,
            "immediate multiply wrote at issue"
        );
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, dst)?,
            0xdead_beef,
            "immediate multiply wrote in delay slot"
        );
        cpu.issue()?;
        cpu.regs.read(false, dst)
    }

    fn packet(words: &[u32]) -> Result<Cpu> {
        let image: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        Cpu::start(
            &image,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )
    }

    #[test]
    fn wide_multiply_family_matches_ti_examples() -> Result<(), Box<dyn std::error::Error>> {
        // TI SPRUFE8B instruction examples. Each destination is distinct
        // from its sources so the one delay slot is visible.
        for (op, name, left, right, expected) in [
            (0x0c80, "MPY", 0x0000_0123, 0x01e0_fa81, 0xfff9_c0a3),
            (0x0080, "MPYH", 0x0023_0000, 0xffa7_1234, 0xffff_f3d5),
            (0x0480, "MPYHL", 0x008a_003e, 0x21ff_00a7, 0x0000_5a06),
            (0x0880, "MPYLH", 0x0900_000e, 0x0029_00a7, 0x0000_023e),
            (0x0180, "MPYHSU", 0x0023_0000, 0xffa7_ffff, 0x0022_f3d5),
            (0x0380, "MPYHU", 0x0023_0000, 0xffa7_1234, 0x0022_f3d5),
            (0x0f80, "MPYU", 0x0000_0123, 0x0f12_fa81, 0x011c_c0a3),
            (0x0e80, "MPYUS", 0x1234_ffa1, 0x1234_ffa1, 0xffa1_2341),
            (0x0d00, "SMPY", 0x0000_0123, 0x01e0_fa81, 0xfff3_8146),
            (0x0500, "SMPYHL", 0x008a_0000, 0x0000_00a7, 0x0000_b40c),
            (0x0900, "SMPYLH", 0x0000_8000, 0x8000_0000, 0x7fff_ffff),
        ] {
            let insn = multiply_insn(op, 3, 1, 2, false, false);
            let result = multiply_result(insn, false, 1, 2, false, left, right)?;
            assert_eq!(result, expected, "{name} TI example");
        }
        Ok(())
    }

    #[test]
    fn wide_multiply_family_handles_mixed_signs_and_halves()
    -> Result<(), Box<dyn std::error::Error>> {
        // left has hi=0x1234, lo=0x8001; right has hi=0xabcd,
        // lo=0x8001. Every half differs between signed and unsigned.
        let left = 0x1234_8001;
        let right = 0xabcd_8001;
        for (op, name, expected) in [
            (0x0080, "MPYH", 0xfa03_4fa4),
            (0x0100, "SMPYH", 0xf406_9f48),
            (0x0180, "MPYHSU", 0x0c37_4fa4),
            (0x0280, "MPYHUS", 0xfa03_4fa4),
            (0x0380, "MPYHU", 0x0c37_4fa4),
            (0x0480, "MPYHL", 0xf6e6_1234),
            (0x0500, "SMPYHL", 0xedcc_2468),
            (0x0580, "MPYHSLU", 0x091a_1234),
            (0x0680, "MPYHULS", 0xf6e6_1234),
            (0x0780, "MPYHLU", 0x091a_1234),
            (0x0880, "MPYLH", 0x2a19_2bcd),
            (0x0900, "SMPYLH", 0x5432_579a),
            (0x0980, "MPYLSHU", 0xaa1a_2bcd),
            (0x0a80, "MPYLUHS", 0xd5e6_2bcd),
            (0x0b80, "MPYLHU", 0x55e7_2bcd),
            (0x0c80, "MPY", 0x3fff_0001),
            (0x0d00, "SMPY", 0x7ffe_0002),
            (0x0d80, "MPYSU", 0xc000_0001),
            (0x0e80, "MPYUS", 0xc000_0001),
            (0x0f80, "MPYU", 0x4001_0001),
        ] {
            let insn = multiply_insn(op, 3, 1, 2, false, false);
            let result = multiply_result(insn, false, 1, 2, false, left, right)?;
            assert_eq!(result, expected, "{name} mixed halves");
        }
        Ok(())
    }

    #[test]
    fn wide_multiply_immediate_forms_use_scst5() -> Result<(), Box<dyn std::error::Error>> {
        // MPY .M1 13,A1,A2 and MPYSU .M1 13,A1,A2 (SPRUFE8B p. 316, 356).
        for (op, name, value, expected) in [
            (0x0c00, "MPY", 0x3497_fff3, 0xffff_ff57),
            (0x0f00, "MPYSU", 0x3497_fff3, 0x000c_ff57),
        ] {
            let insn = multiply_insn(op, 2, 13, 1, false, false);
            let result = immediate_multiply(insn, 1, value)?;
            assert_eq!(result, expected, "{name} immediate 13");
        }
        // Negative scst5 values sign-extend. A13 holds an unrelated
        // value so using the register field instead of the immediate fails.
        for (op, name, imm, value, expected) in [
            (0x0c00, "MPY", 0x1f, 0x0000_0005, 0xffff_fffb),
            (0x0f00, "MPYSU", 0x1f, 0x0000_ffff, 0xffff_0001),
        ] {
            let insn = multiply_insn(op, 2, imm, 1, false, false);
            let result = immediate_multiply(insn, 1, value)?;
            assert_eq!(result, expected, "{name} immediate -1");
        }
        // MPY .M1X 13,B1,A2 reads the low half from B and ignores A1.
        let insn = multiply_insn(0x0c00, 2, 13, 1, true, false);
        let mut cpu = single(insn)?;
        cpu.regs.write(true, 1, 3)?;
        cpu.regs.write(false, 1, 7)?;
        cpu.regs.write(false, 2, 0xdead_beef)?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, 2)?,
            0xdead_beef,
            "MPY immediate cross-path delay"
        );
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 2)?, 39, "MPY immediate cross-path");
        Ok(())
    }

    #[test]
    fn wide_multiply_cross_path_and_high_registers() -> Result<(), Box<dyn std::error::Error>> {
        // MPY .M1X A31, B30, A31 reads src2 from B and leaves B31 alone.
        let insn = multiply_insn(0x0c80, 31, 31, 30, true, false);
        let mut cpu = single(insn)?;
        cpu.regs.write(false, 31, 3)?;
        cpu.regs.write(true, 30, 4)?;
        cpu.regs.write(true, 31, 0x5555_5555)?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 31)?, 3, "MPY high cross-path delay");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 31)?, 12, "MPY high cross-path result");
        assert_eq!(cpu.regs.read(true, 31)?, 0x5555_5555, "MPY changed B31");
        // MPY .M2X B31, A30, B31 reads src2 from A and leaves A31 alone.
        let insn = multiply_insn(0x0c80, 31, 31, 30, true, true);
        let mut cpu = single(insn)?;
        cpu.regs.write(true, 31, 5)?;
        cpu.regs.write(false, 30, 6)?;
        cpu.regs.write(false, 31, 0xaaaa_aaaa)?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 31)?, 5, "MPY high B delay");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 31)?, 30, "MPY high B result");
        assert_eq!(cpu.regs.read(false, 31)?, 0xaaaa_aaaa, "MPY changed A31");
        // MPYH .M2 B31, B30, B29 uses the high halves of high registers.
        let insn = multiply_insn(0x0080, 31, 30, 29, false, true);
        let mut cpu = single(insn)?;
        cpu.regs.write(true, 30, 0x0002_0000)?;
        cpu.regs.write(true, 29, 0x0003_0000)?;
        cpu.issue()?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 31)?, 6, "MPYH high register result");
        // MPYH .M1X A3, B2, A3 reads the high half from B and ignores A2.
        let insn = multiply_insn(0x0080, 3, 3, 2, true, false);
        let mut cpu = single(insn)?;
        cpu.regs.write(false, 3, 0x0002_0000)?;
        cpu.regs.write(true, 2, 0x0003_0000)?;
        cpu.regs.write(false, 2, 0x0007_0000)?;
        cpu.issue()?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 3)?, 6, "MPYH cross-path high half");
        Ok(())
    }

    #[test]
    fn wide_multiply_predicate_and_parallel_bits() -> Result<(), Box<dyn std::error::Error>> {
        // Predicate 2 tests B0 nonzero; predicate 3 tests B0 zero.
        for (pred, b0, expected) in [
            (2_u32, 1_u32, 12_u32),
            (2, 0, 0xdead_beef),
            (3, 0, 12),
            (3, 1, 0xdead_beef),
        ] {
            let insn = (pred << 28) | multiply_insn(0x0c80, 3, 1, 2, false, false);
            let mut cpu = single(insn)?;
            cpu.regs.write(false, 3, 0xdead_beef)?;
            cpu.regs.write(false, 1, 3)?;
            cpu.regs.write(false, 2, 4)?;
            cpu.regs.write(true, 0, b0)?;
            for _ in 0..3 {
                cpu.issue()?;
            }
            assert_eq!(
                cpu.regs.read(false, 3)?,
                expected,
                "predicate {pred} with B0={b0}"
            );
        }
        // The parallel bit issues both multiplies in one packet.
        let first = multiply_insn(0x0c80, 3, 1, 2, false, false) | 1;
        let second = multiply_insn(0x0c80, 4, 1, 2, false, false);
        let mut cpu = packet(&[first, second, 0, 0, 0, 0, 0, 0])?;
        cpu.regs.write(false, 1, 3)?;
        cpu.regs.write(false, 2, 4)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, 3)?,
            0xdead_beef,
            "parallel first issue"
        );
        assert_eq!(
            cpu.regs.read(false, 4)?,
            0xdead_beef,
            "parallel second issue"
        );
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, 3)?,
            0xdead_beef,
            "parallel first delay"
        );
        assert_eq!(
            cpu.regs.read(false, 4)?,
            0xdead_beef,
            "parallel second delay"
        );
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 3)?, 12, "parallel first result");
        assert_eq!(cpu.regs.read(false, 4)?, 12, "parallel second result");
        Ok(())
    }

    #[test]
    fn wide_multiply_saturates_signed_products() -> Result<(), Box<dyn std::error::Error>> {
        for (op, name, left, right, expected) in [
            (0x0d00, "SMPY", 0x0000_8000, 0x0000_8000, 0x7fff_ffff),
            (0x0d00, "SMPY min", 0x0000_8000, 0x0000_7fff, 0x8001_0000),
            (0x0100, "SMPYH", 0x8000_0000, 0x8000_0000, 0x7fff_ffff),
            (0x0500, "SMPYHL", 0x8000_0000, 0x0000_8000, 0x7fff_ffff),
            (0x0900, "SMPYLH", 0x0000_8000, 0x8000_0000, 0x7fff_ffff),
        ] {
            let insn = multiply_insn(op, 3, 1, 2, false, false);
            let result = multiply_result(insn, false, 1, 2, false, left, right)?;
            assert_eq!(result, expected, "{name} saturation");
        }
        // SMPY2 doubles both lanes independently after three delay slots.
        let insn = multiply_insn(0x0070, 8, 5, 6, false, false);
        let mut cpu = single(insn)?;
        cpu.regs.write(false, 5, 0x6a32_1193)?;
        cpu.regs.write(false, 6, 0xb174_6ca4)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 8)?, 0, "SMPY2 wrote before delay");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 8)?, 0x0eea_8c58, "SMPY2 low lane");
        assert_eq!(cpu.regs.read(false, 9)?, 0xbed5_6150, "SMPY2 high lane");
        Ok(())
    }

    #[test]
    fn wide_multiply_pairs_and_masks() -> Result<(), Box<dyn std::error::Error>> {
        // MPYSU and MPYUS mask the unsigned half while MPYU keeps both.
        for (op, name, left, right, expected) in [
            (0x0d80, "MPYSU", 0x1234_ffff, 0xabcd_ffff, 0xffff_0001),
            (0x0e80, "MPYUS", 0x1234_ffff, 0xabcd_ffff, 0xffff_0001),
            (0x0f80, "MPYU", 0x1234_ffff, 0xabcd_ffff, 0xfffe_0001),
            (0x0c80, "MPY", 0x1234_ffff, 0xabcd_ffff, 0x0000_0001),
        ] {
            let insn = multiply_insn(op, 3, 1, 2, false, false);
            let result = multiply_result(insn, false, 1, 2, false, left, right)?;
            assert_eq!(result, expected, "{name} masking");
        }
        // 32x32 products: the pair forms write both words after three
        // delay slots.
        for (op, name, left, right, low, high) in [
            (0x0a00, "MPY32", 0x8000_0000, 0x8000_0000, 0, 0x4000_0000),
            (0x0b00, "MPY32SU", 0xffff_ffff, 0xffff_ffff, 1, 0xffff_ffff),
            (0x0670, "MPY32US", 0xffff_ffff, 0xffff_ffff, 1, 0xffff_ffff),
            (0x0630, "MPY32U", 0xffff_ffff, 0xffff_ffff, 1, 0xffff_fffe),
        ] {
            let insn = multiply_insn(op, 8, 1, 2, false, false);
            let mut cpu = single(insn)?;
            cpu.regs.write(false, 1, left)?;
            cpu.regs.write(false, 2, right)?;
            cpu.regs.write(false, 8, 0xdead_beef)?;
            cpu.regs.write(false, 9, 0xdead_beef)?;
            for _ in 0..4 {
                cpu.issue()?;
            }
            assert_eq!(cpu.regs.read(false, 8)?, 0xdead_beef, "{name} wrote early");
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 8)?, low, "{name} low word");
            assert_eq!(cpu.regs.read(false, 9)?, high, "{name} high word");
        }
        // MPY32 into a single register writes the low 32 bits only.
        let insn = multiply_insn(0x0800, 3, 1, 2, false, false);
        let mut cpu = single(insn)?;
        cpu.regs.write(false, 1, 0xffff_ffff)?;
        cpu.regs.write(false, 2, 0xffff_ffff)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 3)?, 0xdead_beef, "MPY32 wrote early");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 3)?, 1, "MPY32 low word");
        Ok(())
    }

    #[test]
    fn wide_multiply_rejects_invalid_encodings() -> Result<(), Box<dyn std::error::Error>> {
        // Neighbor opcodes that are not part of the multiply map.
        for op in [0x00c0_u32, 0x0200, 0x0600, 0x0cc0, 0x0f40] {
            let insn = multiply_insn(op, 3, 1, 2, false, false);
            let error = single(insn)?
                .issue()
                .err()
                .context("accepted invalid multiply")?;
            assert!(
                format!("{error:#}").contains("unsupported DSP arithmetic"),
                "unexpected error for {op:#05x}: {error:#}"
            );
        }
        // Predicate 1 is reserved for the nonconditional format. The
        // Figure E-3 forms CMPYR1, DDOTP4 and SMPY32 share these low
        // opcodes and must not be decoded as predicated products.
        for op in [0x0c80_u32, 0x0330, 0x0630, 0x0670] {
            let insn = (1 << 28) | multiply_insn(op, 3, 1, 2, false, false);
            let error = single(insn)?
                .issue()
                .err()
                .context("accepted predicate 1")?;
            assert!(
                format!("{error:#}").contains("unknown predicate 1"),
                "unexpected predicate error for {op:#05x}: {error:#}"
            );
        }
        // Pair destinations must be even.
        for op in [0x0030_u32, 0x0070, 0x0570, 0x0630, 0x0670, 0x0a00, 0x0b00] {
            let insn = multiply_insn(op, 3, 1, 2, false, false);
            let error = single(insn)?.issue().err().context("accepted odd pair")?;
            assert!(
                format!("{error:#}").contains("unpaired DSP multiply destination"),
                "unexpected pair error for {op:#05x}: {error:#}"
            );
        }
        Ok(())
    }

    #[test]
    fn wide_multiply_live_block_encoding_multiplies_a3_by_a5()
    -> Result<(), Box<dyn std::error::Error>> {
        // V1.03 block 411 at 0x118001c4: MPY .M1 A3, A5, A3.
        for (a3, a5, expected) in [
            (0x0000_0003_u32, 0x0000_0004_u32, 12_u32),
            (0x0000_ffff, 0x0000_0002, 0xffff_fffe),
            (0x1234_8000, 0xabcd_8000, 0x4000_0000),
        ] {
            let mut cpu = single(0x0194_6c80)?;
            cpu.regs.write(false, 3, a3)?;
            cpu.regs.write(false, 5, a5)?;
            cpu.regs.write(true, 3, 0x5555_5555)?;
            cpu.issue()?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 3)?, a3, "MPY live delay");
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 3)?, expected, "MPY live result");
            assert_eq!(cpu.regs.read(false, 5)?, a5, "MPY changed A5");
            assert_eq!(cpu.regs.read(true, 3)?, 0x5555_5555, "MPY changed B3");
        }
        Ok(())
    }

    #[test]
    fn smpy_forms_set_csr_sat_only_when_saturated() -> Result<(), Box<dyn std::error::Error>> {
        // TI SPRUFE8B SMPY, SMPYH, SMPYHL and SMPYLH set CSR.SAT when
        // the doubled product overflows 0x8000_0000h.
        for (op, name, left, right) in [
            (0x0d00, "SMPY", 0x0000_8000, 0x0000_8000),
            (0x0100, "SMPYH", 0x8000_0000, 0x8000_0000),
            (0x0500, "SMPYHL", 0x8000_0000, 0x0000_8000),
            (0x0900, "SMPYLH", 0x0000_8000, 0x8000_0000),
        ] {
            let insn = multiply_insn(op, 3, 1, 2, false, false);
            let mut cpu = single(insn)?;
            cpu.regs.csr = 0;
            cpu.regs.write(false, 1, left)?;
            cpu.regs.write(false, 2, right)?;
            for _ in 0..4 {
                cpu.issue()?;
            }
            assert_eq!(cpu.regs.read(false, 3)?, 0x7fff_ffff, "{name} result");
            assert_eq!(cpu.regs.csr & CSR_SAT, CSR_SAT, "{name} CSR.SAT");
        }
        // A non-saturating SMPY leaves CSR.SAT clear.
        let insn = multiply_insn(0x0d00, 3, 1, 2, false, false);
        let mut cpu = single(insn)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 1, 3)?;
        cpu.regs.write(false, 2, 4)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 3)?, 24, "SMPY result");
        assert_eq!(
            cpu.regs.csr & CSR_SAT,
            0,
            "SMPY set CSR.SAT without saturation"
        );
        // A predicated-off SMPY must not set CSR.SAT.
        let insn = (2 << 28) | multiply_insn(0x0d00, 3, 1, 2, false, false);
        let mut cpu = single(insn)?;
        cpu.regs.csr = 0;
        cpu.regs.write(true, 0, 0)?;
        cpu.regs.write(false, 1, 0x8000)?;
        cpu.regs.write(false, 2, 0x8000)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.csr & CSR_SAT, 0, "predicated-off SMPY set CSR.SAT");
        Ok(())
    }

    #[test]
    fn smpy2_sets_csr_sat_when_either_lane_saturates() -> Result<(), Box<dyn std::error::Error>> {
        // Low lane saturates, high lane does not.
        let insn = multiply_insn(0x0070, 8, 5, 6, false, false);
        let mut cpu = single(insn)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 5, 0x0001_8000)?;
        cpu.regs.write(false, 6, 0x0002_8000)?;
        for _ in 0..6 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 8)?, 0x7fff_ffff, "SMPY2 low lane");
        assert_eq!(cpu.regs.read(false, 9)?, 4, "SMPY2 high lane");
        assert_eq!(cpu.regs.csr & CSR_SAT, CSR_SAT, "SMPY2 CSR.SAT");
        // Neither lane saturates.
        let mut cpu = single(insn)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 5, 0x0001_0002)?;
        cpu.regs.write(false, 6, 0x0003_0004)?;
        for _ in 0..6 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 8)?, 16, "SMPY2 low lane");
        assert_eq!(cpu.regs.read(false, 9)?, 6, "SMPY2 high lane");
        assert_eq!(
            cpu.regs.csr & CSR_SAT,
            0,
            "SMPY2 set CSR.SAT without saturation"
        );
        Ok(())
    }

    #[test]
    fn saturating_alu_and_shift_forms_set_csr_sat() -> Result<(), Box<dyn std::error::Error>> {
        // SADD.S saturates and sets CSR.SAT.
        let op = (3 << 23) | (2 << 18) | (1 << 13) | 0x820;
        let mut cpu = single(op)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 1, 0x4367_71f2)?;
        cpu.regs.write(false, 2, 0x5a2e_51a3)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 3)?, 0x7fff_ffff, "SADD.S result");
        assert_eq!(cpu.regs.csr & CSR_SAT, CSR_SAT, "SADD.S CSR.SAT");
        // SSHL saturates and sets CSR.SAT.
        let op = (4 << 23) | (3 << 18) | (16 << 13) | 0x8a0;
        let mut cpu = single(op)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 3, 0x0000_8000)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 4)?, 0x7fff_ffff, "SSHL result");
        assert_eq!(cpu.regs.csr & CSR_SAT, CSR_SAT, "SSHL CSR.SAT");
        // SSHVL saturates and sets CSR.SAT.
        let op = 0x0318_8732;
        let mut cpu = single(op)?;
        cpu.regs.csr = 0;
        cpu.regs.write(true, 4, 31)?;
        cpu.regs.write(true, 6, 1)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(true, 6)?, 0x7fff_ffff, "SSHVL result");
        assert_eq!(cpu.regs.csr & CSR_SAT, CSR_SAT, "SSHVL CSR.SAT");
        // SSHVR saturates and sets CSR.SAT.
        let op = (6 << 23) | (6 << 18) | (4 << 13) | 0x6b0;
        let mut cpu = single(op)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 4, (-31_i32).cast_unsigned())?;
        cpu.regs.write(false, 6, 1)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 6)?, 0x7fff_ffff, "SSHVR result");
        assert_eq!(cpu.regs.csr & CSR_SAT, CSR_SAT, "SSHVR CSR.SAT");
        // DDOTPL2 saturates and sets CSR.SAT.
        let op = (1 << 28) | (8 << 23) | (6 << 18) | (4 << 13) | 0x5b0;
        let mut cpu = single(op)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 4, 0x8000_8000)?;
        cpu.regs.write(false, 5, 0)?;
        cpu.regs.write(false, 6, 0x8000_8000)?;
        for _ in 0..6 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 8)?, 0x7fff_ffff, "DDOTPL2 result");
        assert_eq!(cpu.regs.csr & CSR_SAT, CSR_SAT, "DDOTPL2 CSR.SAT");
        Ok(())
    }

    const fn bitc4_op(dst: u32, src2: u32, x: bool, side: bool) -> u32 {
        let x_bit = if x { 1_u32 } else { 0 };
        let side_bit = if side { 1_u32 } else { 0 };
        (dst << 23) | (src2 << 18) | (0x1e << 13) | (x_bit << 12) | 0x0f0 | (side_bit << 1)
    }

    #[test]
    fn bitc4_counts_packed_bytes_with_one_delay_slot() -> Result<(), Box<dyn std::error::Error>> {
        // TI SPRUFE8B p. 161: BITC4 .M1 A1, A2. Bytes are unsigned and
        // count independently; the instruction is two-cycle with one
        // delay slot and never sets CSR.SAT.
        let op = bitc4_op(2, 1, false, false);
        for (source, expected) in [
            (0x9e52_6e30_u32, 0x0503_0502_u32),
            (0x0000_0000, 0x0000_0000),
            (0x0000_0001, 0x0000_0001),
            (0x0000_007f, 0x0000_0007),
            (0x0000_0080, 0x0000_0001),
            (0x0000_00ff, 0x0000_0008),
            (0x0000_7fff, 0x0000_0708),
            (0x0000_8000, 0x0000_0100),
            (0x7fff_ffff, 0x0708_0808),
            (0x8000_0000, 0x0100_0000),
            (0xffff_ffff, 0x0808_0808),
            (0x55aa_0ff0, 0x0404_0404),
        ] {
            let mut cpu = single(op)?;
            cpu.regs.csr = 0;
            cpu.regs.write(false, 1, source)?;
            cpu.regs.write(false, 2, 0xdead_beef)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 2)?,
                0xdead_beef,
                "BITC4 wrote at issue"
            );
            assert_eq!(cpu.loads.len(), 1, "BITC4 did not schedule a delay");
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 2)?,
                0xdead_beef,
                "BITC4 wrote in delay slot"
            );
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 2)?, expected, "BITC4 {source:#010x}");
            assert_eq!(cpu.regs.csr & CSR_SAT, 0, "BITC4 set CSR.SAT");
        }
        // Reading and writing the same register uses the issue-time value.
        let op = bitc4_op(1, 1, false, false);
        let mut cpu = single(op)?;
        cpu.regs.write(false, 1, 0x9e52_6e30)?;
        for _ in 0..3 {
            cpu.issue()?;
        }
        assert_eq!(
            cpu.regs.read(false, 1)?,
            0x0503_0502,
            "BITC4 in-place result"
        );
        Ok(())
    }

    #[test]
    fn bitc4_cross_path_reads_the_opposite_bank() -> Result<(), Box<dyn std::error::Error>> {
        // BITC4 .M1X B1, A2: x selects B1 as src2.
        let op = bitc4_op(2, 1, true, false);
        let mut cpu = single(op)?;
        cpu.regs.write(false, 1, 0)?;
        cpu.regs.write(true, 1, 0xffff_ffff)?;
        cpu.regs.write(true, 2, 0xdead_beef)?;
        for _ in 0..3 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 2)?, 0x0808_0808, "BITC4 .M1X result");
        assert_eq!(
            cpu.regs.read(true, 2)?,
            0xdead_beef,
            "BITC4 .M1X changed B2"
        );
        // BITC4 .M2X A31, B31: x selects A31 and writes B31.
        let op = bitc4_op(31, 31, true, true);
        let mut cpu = single(op)?;
        cpu.regs.write(true, 31, 0)?;
        cpu.regs.write(false, 31, 0x0000_00ff)?;
        for _ in 0..3 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(true, 31)?, 0x0000_0008, "BITC4 .M2X result");
        Ok(())
    }

    #[test]
    fn bitc4_predicate_parallel_and_live_pc() -> Result<(), Box<dyn std::error::Error>> {
        // Predicate 2 tests B0 nonzero; predicate 3 tests B0 zero.
        let op = bitc4_op(2, 1, false, false);
        for (pred, b0, expected) in [
            (2_u32, 1_u32, 0x0503_0502_u32),
            (2, 0, 0xdead_beef),
            (3, 0, 0x0503_0502),
            (3, 1, 0xdead_beef),
        ] {
            let mut cpu = single((pred << 28) | op)?;
            cpu.regs.write(false, 1, 0x9e52_6e30)?;
            cpu.regs.write(false, 2, 0xdead_beef)?;
            cpu.regs.write(true, 0, b0)?;
            for _ in 0..3 {
                cpu.issue()?;
            }
            assert_eq!(
                cpu.regs.read(false, 2)?,
                expected,
                "BITC4 predicate {pred} B0={b0}"
            );
        }
        // Parallel BITC4 .M1 A2, A3 || ADD .L1 A3, A1, A4. The ADD reads
        // the old A3 while BITC4's delayed result arrives two cycles later.
        let bitc4 = bitc4_op(3, 2, false, false) | 1;
        let add = (4 << 23) | (1 << 18) | (3 << 13) | 0x078;
        let mut cpu = packet(&[bitc4, add, 0, 0, 0, 0, 0, 0])?;
        cpu.regs.write(false, 1, 0x10)?;
        cpu.regs.write(false, 2, 0xffff_ffff)?;
        cpu.regs.write(false, 3, 1)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 3)?, 1, "BITC4 wrote at issue");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            0x11,
            "ADD read delayed BITC4 result"
        );
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 3)?, 1, "BITC4 wrote in delay slot");
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, 3)?,
            0x0808_0808,
            "BITC4 parallel result"
        );
        // The live V1.03 word at 0x80008d84 is BITC4 .M2 B4, B5 with
        // the parallel bit set. It must decode at its actual PC.
        let mut data = vec![0_u8; 0x40000 + 0x8d84 + 32];
        let offset = 0x40000 + 0x8d84;
        data.get_mut(offset..offset + 4)
            .context("short live DSP image")?
            .copy_from_slice(&0x0293_c0f3_u32.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x8000_8d84,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 4, 0x9e52_6e30)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        for _ in 0..3 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(true, 5)?, 0x0503_0502, "live BITC4 result");
        assert_eq!(cpu.regs.read(false, 5)?, 0, "live BITC4 changed A5");
        Ok(())
    }

    #[test]
    fn bitc4_rejects_other_unary_opfields_and_keeps_mvd() -> Result<(), Box<dyn std::error::Error>>
    {
        // Other Figure E-2 opfields share the 0x0f0 low field and must
        // not decode as BITC4.
        for opfield in [0x18_u32, 0x19, 0x1c, 0x1d, 0x1f] {
            let op = (2 << 23) | (1 << 18) | (opfield << 13) | 0x0f0;
            let error = single(op)?
                .issue()
                .err()
                .context("accepted unsupported unary opfield")?;
            assert!(
                format!("{error:#}").contains("unsupported DSP arithmetic"),
                "unexpected error for opfield {opfield:#x}: {error:#}"
            );
        }
        // Wrong fixed bits in the low field are not BITC4.
        for low in [0x1f0_u32, 0x4f0] {
            let op = (2 << 23) | (1 << 18) | (0x1e << 13) | low;
            let error = single(op)?
                .issue()
                .err()
                .context("accepted invalid BITC4 low field")?;
            assert!(
                format!("{error:#}").contains("unsupported DSP arithmetic"),
                "unexpected error for low field {low:#x}: {error:#}"
            );
        }
        // MVD .M2 B0, B1 shares the 0x0f0 low field with opfield 11010.
        let mut cpu = single(0x0083_40f2)?;
        cpu.regs.write(true, 0, 0x1234_5678)?;
        cpu.regs.write(true, 1, 0xdead_beef)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(true, 1)?, 0xdead_beef, "MVD wrote early");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 1)?, 0x1234_5678, "MVD result");
        Ok(())
    }

    const fn dotpu4_op(dst: u32, src2: u32, src1: u32, x: bool, side: bool) -> u32 {
        let x_bit = if x { 1_u32 } else { 0 };
        let side_bit = if side { 1_u32 } else { 0 };
        (dst << 23) | (src2 << 18) | (src1 << 13) | (x_bit << 12) | 0x1b0 | (side_bit << 1)
    }

    #[test]
    fn dotpu4_matches_ti_example_with_three_delay_slots() -> Result<(), Box<dyn std::error::Error>>
    {
        // TI SPRUFE8B p. 252: DOTPU4 .M1 A5, A6, A8. The result is
        // written four cycles after issue, with three delay slots.
        let op = dotpu4_op(8, 6, 5, false, false);
        let mut cpu = single(op)?;
        cpu.regs.csr = 0;
        cpu.regs.write(false, 5, 0x6a32_1193)?;
        cpu.regs.write(false, 6, 0xb174_6ca4)?;
        cpu.regs.write(false, 8, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, 8)?,
            0xdead_beef,
            "DOTPU4 wrote at issue"
        );
        assert_eq!(
            cpu.loads.len(),
            1,
            "DOTPU4 did not schedule a delayed write"
        );
        for delay in 1..=3 {
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 8)?,
                0xdead_beef,
                "DOTPU4 wrote in delay slot {delay}"
            );
        }
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 8)?, 0x0000_c54a, "DOTPU4 TI example");
        assert_eq!(cpu.regs.csr & CSR_SAT, 0, "DOTPU4 set CSR.SAT");
        Ok(())
    }

    #[test]
    fn dotpu4_multiplies_unsigned_bytes_and_reads_cross_path()
    -> Result<(), Box<dyn std::error::Error>> {
        // Live V1.03 word at 0x118004e0: DOTPU4 .M1X A3, B6, A3.
        let op = 0x0198_71b0;
        for (left, right, expected) in [
            (0x0000_0000_u32, 0x0000_0000_u32, 0_u32),
            (0xffff_ffff, 0xffff_ffff, 0x0003_f804),
            (0x7f7f_7f7f, 0x8080_8080, 0x0000_fe00),
            (0x80ff_7f01, 0x0102_80ff, 0x0000_42fd),
            (0x8000_0000, 0x8000_0000, 0x0000_4000),
        ] {
            let mut cpu = single(op)?;
            cpu.regs.write(false, 3, left)?;
            cpu.regs.write(true, 6, right)?;
            cpu.regs.write(false, 6, 0x1234_5678)?;
            cpu.regs.write(true, 3, 0x8765_4321)?;
            for _ in 0..5 {
                cpu.issue()?;
            }
            assert_eq!(
                cpu.regs.read(false, 3)?,
                expected,
                "DOTPU4 .M1X {left:#010x} * {right:#010x}"
            );
            assert_eq!(cpu.regs.read(false, 6)?, 0x1234_5678, "DOTPU4 changed A6");
            assert_eq!(cpu.regs.read(true, 3)?, 0x8765_4321, "DOTPU4 changed B3");
        }
        // DOTPU4 .M2X B3, A6, B3 reads src2 from A and writes B3.
        let op = dotpu4_op(3, 6, 3, true, true);
        let mut cpu = single(op)?;
        cpu.regs.write(true, 3, 0x6a32_1193)?;
        cpu.regs.write(false, 6, 0xb174_6ca4)?;
        cpu.regs.write(true, 6, 0x1234_5678)?;
        cpu.regs.write(false, 3, 0x8765_4321)?;
        for _ in 0..5 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(true, 3)?, 0x0000_c54a, "DOTPU4 .M2X result");
        assert_eq!(
            cpu.regs.read(true, 6)?,
            0x1234_5678,
            "DOTPU4 .M2X changed B6"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            0x8765_4321,
            "DOTPU4 .M2X changed A3"
        );
        Ok(())
    }

    #[test]
    fn dotpu4_honors_predicates() -> Result<(), Box<dyn std::error::Error>> {
        let op = dotpu4_op(8, 6, 5, false, false);
        for (pred, b0, expected) in [
            (2_u32, 1_u32, 0x0000_c54a_u32),
            (2, 0, 0xdead_beef),
            (3, 0, 0x0000_c54a),
            (3, 1, 0xdead_beef),
        ] {
            let mut cpu = single((pred << 28) | op)?;
            cpu.regs.write(false, 5, 0x6a32_1193)?;
            cpu.regs.write(false, 6, 0xb174_6ca4)?;
            cpu.regs.write(false, 8, 0xdead_beef)?;
            cpu.regs.write(true, 0, b0)?;
            cpu.issue()?;
            assert_eq!(
                cpu.loads.len(),
                usize::from(expected != 0xdead_beef),
                "DOTPU4 predicate {pred} B0={b0} scheduled the wrong write"
            );
            for _ in 0..4 {
                cpu.issue()?;
            }
            assert_eq!(
                cpu.regs.read(false, 8)?,
                expected,
                "DOTPU4 predicate {pred} B0={b0}"
            );
        }
        // Predicate 8/9 tests A1 nonzero/zero.
        for (pred, a1, expected) in [
            (8_u32, 1_u32, 0x0000_c54a_u32),
            (8, 0, 0xdead_beef),
            (9, 0, 0x0000_c54a),
            (9, 1, 0xdead_beef),
        ] {
            let mut cpu = single((pred << 28) | op)?;
            cpu.regs.write(false, 5, 0x6a32_1193)?;
            cpu.regs.write(false, 6, 0xb174_6ca4)?;
            cpu.regs.write(false, 8, 0xdead_beef)?;
            cpu.regs.write(false, 1, a1)?;
            for _ in 0..5 {
                cpu.issue()?;
            }
            assert_eq!(
                cpu.regs.read(false, 8)?,
                expected,
                "DOTPU4 predicate {pred} A1={a1}"
            );
        }
        Ok(())
    }

    #[test]
    fn dotpu4_issue_hazards_use_the_issue_snapshot_and_delay_slots()
    -> Result<(), Box<dyn std::error::Error>> {
        // DOTPU4 .M1 A5, A6, A8 followed by ADD .L1 A0, A8, A9.
        // The following packets read the pre-DOTPU4 A8 until the result
        // retires after three delay slots.
        let multiply = dotpu4_op(8, 6, 5, false, false);
        let copy_a8_a9 = (9 << 23) | (8 << 13) | 0x078;
        let mut cpu = packet(&[
            multiply, copy_a8_a9, copy_a8_a9, copy_a8_a9, copy_a8_a9, 0, 0, 0,
        ])?;
        cpu.regs.write(false, 0, 0)?;
        cpu.regs.write(false, 5, 0x6a32_1193)?;
        cpu.regs.write(false, 6, 0xb174_6ca4)?;
        cpu.regs.write(false, 8, 0xdead_beef)?;
        cpu.regs.write(false, 9, 0x1111_1111)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 9)?, 0x1111_1111, "DOTPU4 issue");
        for delay in 1..=3 {
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 9)?,
                0xdead_beef,
                "DOTPU4 delay slot {delay} read the result early"
            );
        }
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 8)?, 0x0000_c54a, "DOTPU4 result");
        assert_eq!(cpu.regs.read(false, 9)?, 0x0000_c54a, "DOTPU4 hazard read");
        // A write to a source during the delay slots must not change
        // the product. DOTPU4 .M1 A5, A6, A8 followed by ADD .L1 A0, A0, A5.
        let clear_source = (5 << 23) | 0x078;
        let mut cpu = packet(&[multiply, clear_source, 0, 0, 0, 0, 0, 0])?;
        cpu.regs.write(false, 0, 0)?;
        cpu.regs.write(false, 5, 0x6a32_1193)?;
        cpu.regs.write(false, 6, 0xb174_6ca4)?;
        cpu.regs.write(false, 8, 0xdead_beef)?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 5)?, 0, "DOTPU4 source write");
        for _ in 0..3 {
            cpu.issue()?;
        }
        assert_eq!(
            cpu.regs.read(false, 8)?,
            0x0000_c54a,
            "DOTPU4 source hazard"
        );
        // A parallel write to src1 uses the pre-packet snapshot.
        let mut cpu = packet(&[multiply | 1, clear_source, 0, 0, 0, 0, 0, 0])?;
        cpu.regs.write(false, 0, 0)?;
        cpu.regs.write(false, 5, 0x6a32_1193)?;
        cpu.regs.write(false, 6, 0xb174_6ca4)?;
        cpu.regs.write(false, 8, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 5)?, 0, "parallel DOTPU4 source write");
        assert_eq!(
            cpu.regs.read(false, 8)?,
            0xdead_beef,
            "parallel DOTPU4 wrote early"
        );
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(
            cpu.regs.read(false, 8)?,
            0x0000_c54a,
            "parallel DOTPU4 snapshot"
        );
        // A parallel immediate write to dst commits first; the delayed
        // DOTPU4 result then overwrites it.
        let clear_destination = (8 << 23) | 0x078;
        let mut cpu = packet(&[multiply | 1, clear_destination, 0, 0, 0, 0, 0, 0])?;
        cpu.regs.write(false, 0, 0)?;
        cpu.regs.write(false, 5, 0x6a32_1193)?;
        cpu.regs.write(false, 6, 0xb174_6ca4)?;
        cpu.regs.write(false, 8, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 8)?, 0, "parallel dst write");
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(
            cpu.regs.read(false, 8)?,
            0x0000_c54a,
            "DOTPU4 delayed overwrite"
        );
        // DOTPU4 .M1X A3, B6, A3 reads B6 before a parallel write to B6.
        let cross = 0x0198_71b0;
        let clear_cross = (6 << 23) | 0x078 | 2;
        let mut cpu = packet(&[cross | 1, clear_cross, 0, 0, 0, 0, 0, 0])?;
        cpu.regs.write(true, 0, 0)?;
        cpu.regs.write(false, 3, 0x6a32_1193)?;
        cpu.regs.write(true, 6, 0xb174_6ca4)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 6)?, 0, "parallel cross-path write");
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(
            cpu.regs.read(false, 3)?,
            0x0000_c54a,
            "parallel cross-path snapshot"
        );
        Ok(())
    }

    fn subaw_insn(dst: u32, src2: u32, src1: u32, side: bool) -> u32 {
        (dst << 23) | (src2 << 18) | (src1 << 13) | (0x39 << 7) | 0x40 | (u32::from(side) << 1)
    }

    #[test]
    fn subaw_subtracts_scaled_source_and_wraps() -> Result<(), Box<dyn std::error::Error>> {
        // TI SPRUFE8B SUBAW .D1 src2, src1, dst: src2 - (src1 << 2).
        // Bit 12 is part of the .D opfield, not a cross path selector.
        for (src2, src1, expected) in [
            (0_u32, 0_u32, 0_u32),
            (0x0000_0100, 2, 0x0000_00f8),
            (0x0000_0000, 1, 0xffff_fffc),
            (0xffff_ffff, 1, 0xffff_fffb),
            (0x8000_0000, 0x4000_0000, 0x8000_0000),
            (0x0000_0001, 0xffff_ffff, 0x0000_0005),
            (0x1234_5678, 1, 0x1234_5674),
        ] {
            let mut cpu = single(subaw_insn(4, 4, 9, false))?;
            cpu.regs.write(false, 4, src2)?;
            cpu.regs.write(false, 9, src1)?;
            cpu.regs.write(true, 4, 0xdead_beef)?;
            cpu.regs.write(true, 9, 0xdead_beef)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 4)?,
                expected,
                "SUBAW {src2:#x} - ({src1:#x} << 2)"
            );
            assert_eq!(cpu.regs.read(true, 4)?, 0xdead_beef, "SUBAW changed B4");
            assert_eq!(cpu.regs.read(true, 9)?, 0xdead_beef, "SUBAW changed B9");
        }
        // SUBAW .D2 B4, B9, B4 uses the B register file.
        let mut cpu = single(subaw_insn(4, 4, 9, true))?;
        cpu.regs.write(true, 4, 0x100)?;
        cpu.regs.write(true, 9, 2)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.regs.write(false, 9, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 4)?, 0xf8, "SUBAW .D2 result");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            0xdead_beef,
            "SUBAW .D2 changed A4"
        );
        assert_eq!(
            cpu.regs.read(false, 9)?,
            0xdead_beef,
            "SUBAW .D2 changed A9"
        );
        Ok(())
    }

    #[test]
    fn subaw_predicate_parallel_and_live_packet() -> Result<(), Box<dyn std::error::Error>> {
        // Predicate 2 tests B0 nonzero; predicate 3 tests B0 zero.
        for (pred, b0, expected) in [
            (2_u32, 1_u32, 0xf8_u32),
            (2, 0, 0xdead_beef),
            (3, 0, 0xf8),
            (3, 1, 0xdead_beef),
        ] {
            let op = (pred << 28) | subaw_insn(5, 4, 9, false);
            let mut cpu = single(op)?;
            cpu.regs.write(false, 4, 0x100)?;
            cpu.regs.write(false, 9, 2)?;
            cpu.regs.write(false, 5, 0xdead_beef)?;
            cpu.regs.write(true, 0, b0)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 5)?,
                expected,
                "SUBAW predicate {pred} B0={b0}"
            );
        }
        // Parallel SUBAW .D1 A4, A9, A4 || ADD .L1 A4, A1, A5 reads
        // the old A4 in the second instruction and commits both writes.
        let subaw = subaw_insn(4, 4, 9, false) | 1;
        let add = (5 << 23) | (1 << 18) | (4 << 13) | 0x078;
        let mut cpu = packet(&[subaw, add, 0, 0, 0, 0, 0, 0])?;
        cpu.regs.write(false, 4, 0x100)?;
        cpu.regs.write(false, 9, 2)?;
        cpu.regs.write(false, 1, 7)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 4)?, 0xf8, "parallel SUBAW result");
        assert_eq!(cpu.regs.read(false, 5)?, 0x107, "parallel ADD read old A4");
        // The live V1.03 packet at 0x11800240 is SUBAW .D1 A4, A9, A4
        // || OR .L2X A10, 0, B8. Decode it at its actual PC.
        let mut data = vec![0_u8; 0x240 + 32];
        let words = [0x0211_3cc1_u32, 0x0428_1fda];
        let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        data.get_mut(0x240..0x240 + bytes.len())
            .context("short live DSP image")?
            .copy_from_slice(&bytes);
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_0240,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 4, 0x100)?;
        cpu.regs.write(false, 9, 2)?;
        cpu.regs.write(false, 10, 0x1234_5678)?;
        cpu.regs.write(true, 8, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 4)?, 0xf8, "live SUBAW result");
        assert_eq!(cpu.regs.read(true, 8)?, 0x1234_5678, "live parallel move");
        Ok(())
    }

    #[test]
    fn subaw_rejects_invalid_low_bits_and_keeps_immediate_form()
    -> Result<(), Box<dyn std::error::Error>> {
        // SUBAW immediate form .D1 A5, A4, 2 (opfield 11 1011).
        let imm = (5 << 23) | (4 << 18) | (2 << 13) | (0x3b << 7) | 0x40;
        let mut cpu = single(imm)?;
        cpu.regs.write(false, 4, 0x100)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 5)?, 0xf8, "SUBAW immediate result");
        // Wrong fixed bits in the low field are not SUBAW.
        for low in [0x18_u32, 0x2c, 0x30, 0x58] {
            let op = (5 << 23) | (4 << 18) | (9 << 13) | (0x39 << 7) | low;
            let error = single(op)?
                .issue()
                .err()
                .with_context(|| format!("accepted invalid SUBAW low field {low:#x}"))?;
            assert!(
                format!("{error:#}").contains("unsupported DSP arithmetic"),
                "unexpected error for low field {low:#x}: {error:#}"
            );
        }
        Ok(())
    }
}
