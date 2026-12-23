// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact instruction forms reached on the V1.03 path.
//! Unknown forms stop the probe at the issuing PC.

mod audio;
mod channel;
#[cfg(test)]
mod command;
mod dind;
#[cfg(test)]
mod loop_form;
mod lsdx1;
mod mixer;
mod transfer;

use super::{Access, Cpu, Op, fetch, signed};
use anyhow::{Result, ensure};

const fn dsz(insn: Op) -> u32 {
    insn.header >> 16 & 7
}

// Doff4 and Doff4DW share bit 10 clear and bits 2:1 = 10
// (SPRUFE8B Figures C-8 and C-9).
const fn doff4(op: u32) -> bool {
    op & 0x406 == 4
}

// Dinc and DincDW share bits 15:14 = 00, bits 11:10 = 11 and
// bits 2:1 = 10 (SPRUFE8B Figures C-12 and C-13).
const fn dinc(op: u32) -> bool {
    op & 0xcc06 == 0x0c04
}

// LSDmvto and LSDmvfr share bit 5 clear, bits 2:1 = 11 and a
// non-reserved unit field (SPRUFE8B Figures G-1 and G-2).
const fn mv(op: u32) -> bool {
    op & 0x26 == 6 && op & 0x18 != 0x18
}

// Sx1b (SPRUFE8B Figure F-32): bits 12:11 = 00, bits 6:1 = 110111
// and s = 1 select BNOP B(ucst4), N3. The source is B0-B15.
const fn sx1b(op: u32) -> bool {
    op & 0x187f == 0x006f
}

// Lx3c (SPRUFE8B Figure D-9) and Lx1c (Figure D-10) share bit 10
// clear and bits 6:1 = 010011. Bit 12 selects the immediate compare.
const fn lx3c(op: u32) -> bool {
    op & 0x147e == 0x0026
}

const fn lx1c(op: u32) -> bool {
    op & 0x147e == 0x1026
}

// RS only extends the short register fields of the forms below.
// Other RS encodings must stop before reading the wrong bank.
fn high_register_form(op: u32, dsz: u32) -> Result<()> {
    const FORMS: &[u32] = &[
        0x0034, 0x0035, 0x00cc, 0x0113, 0x012d, 0x01bc, 0x01ef, 0x0215, 0x0284, 0x0294, 0x02a4,
        0x02b5, 0x0304, 0x0324, 0x0392, 0x03c4, 0x03d3, 0x0426, 0x0427, 0x0451, 0x04a7, 0x0527,
        0x05d7, 0x0627, 0x0726, 0x0834, 0x0835, 0x0ca0, 0x0f56, 0x1075, 0x10b2, 0x10d3, 0x10f5,
        0x111d, 0x1133, 0x1135, 0x1206, 0x1214, 0x1225, 0x1313, 0x1325, 0x1345, 0x13d5, 0x1407,
        0x140f, 0x16a7, 0x18b3, 0x18f6, 0x18f7, 0x1c15, 0x1c95, 0x1cb6, 0x1ccd, 0x1f47, 0x208c,
        0x2132, 0x21b2, 0x2393, 0x2416, 0x2442, 0x2844, 0x29c6, 0x314d, 0x340f, 0x39c7, 0x3c2c,
        0x3c8d, 0x4014, 0x4090, 0x44a6, 0x46a6, 0x49cf, 0x4d06, 0x5306, 0x5384, 0x5407, 0x6004,
        0x6346, 0x634e, 0x64aa, 0x65a6, 0x664c, 0x7407, 0x7915, 0x818e, 0x81cf, 0x81ef, 0x8346,
        0x8401, 0x8a66, 0x8a67, 0x8e26, 0x9012, 0x9073, 0x9254, 0x92cf, 0x9b47, 0xa856, 0xab56,
        0xb013, 0xb2ce, 0xc014, 0xd1c1, 0xd387, 0xd407, 0xdb4f, 0xdca5, 0xe386, 0xec01, 0xec25,
        0x27a7,
    ];
    let generic_dinc = dinc(op) && (op & 0x200 != 0 || dsz < 4);
    ensure!(
        FORMS.contains(&op)
            || op & 0x40e == 0
            || op & 0x40e == 0x400
            || op & 0x40e == 0x402
            || op & 0x40e == 0x408
            || op & 0x40e == 0x40a
            || op & 0x40e == 0x00a
            || op & 0x1e == 0x12
            || op & 0x47e == 0x426
            || op & 0x47e == 0x42e
            || op & 0x47e == 0x2e
            || op & 0x47e == 0x36
            || op & 0x47e == 0x436
            || op & 0x47e == 0x62
            || op & 0x87f == 0x77
            || op & 0x1fff == 0x0c6e
            || op & 0xbc7e == 0x0c66
            || op & 0x1c66 == 0x866
            || op & 0x1c66 == 0x1866
            || lx3c(op)
            || lx1c(op)
            || op & 0x8c07 == 0x8c05
            || op & 0x3e == 0x0a
            || op & 0x2e == 0x2a
            || doff4(op)
            || generic_dinc
            || dind::is_dind(op)
            || mv(op)
            || sx1b(op),
        "unsupported compact high-register form"
    );
    Ok(())
}

impl Cpu {
    pub(super) fn compact(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let rs = (insn.header & 0x8_0000) >> 15;
        if rs != 0 {
            high_register_form(op, dsz(insn))?;
        }
        let b = op & 1 != 0;
        let x = op & 0x1000 != 0;
        let dst = op >> 13;
        let src = op >> 7 & 7;
        if insn.pc == 0x1181_bf66 && op == 0x111d && rs == 16 && dsz(insn) == 0 {
            // See the receive FIR's two reverse loads. B6 points two
            // bytes into the aligned word containing the centre tap.
            let ptr = self.regs.read(true, 6)?;
            ensure!(ptr & 3 == 2, "wrong DSP FIR centre alignment");
            self.access(ptr & !3, 4, true, 17, true, Access::Aligned)?;
        } else if (op & 0x2e == 0x2a || op & 0x3e == 0x0a) && insn.header & 0x8000 != 0 {
            // F-17/F-18 and F-20/F-21. Sbs7/Sbs7c are signed even for a
            // backward branch near the start of a fetch packet; Sbu8/Sbu8c
            // use an unsigned byte. A compact packet scales BNOP by two.
            let delta = if dst >= 6 {
                (op >> 6) & 255
            } else {
                signed(op >> 6, 7)
            };
            self.wait = self.wait.max(dst.min(5));
            let taken = if op & 0x20 == 0 {
                true
            } else {
                (self.regs.read(b, 0)? != 0) ^ (op & 16 != 0)
            };
            if taken {
                self.branch((insn.pc & !31).wrapping_add(delta.wrapping_mul(2)))?;
            } else {
                return Ok(());
            }
        } else if sx1b(op) {
            // Sx1b (SPRUFE8B Figure F-32): BNOP B(ucst4), N3.
            self.wait = self.wait.max(op >> 13);
            self.branch(self.regs.read(true, (op >> 7) & 0xf)?)?;
        } else if op & 0x1e == 0x12 || op & 0x47e == 0x426 {
            // SPRUFE8B F-24 and D-8. MVK.S assembles an unsigned byte
            // from four fields. MVK.L sign-extends just the low five bits.
            let low = dst | ((op >> 8) & 0x18);
            let immediate = if op & 0x1e == 0x12 {
                low | (op & 0x60) | ((op >> 3) & 0x80)
            } else {
                signed(low, 5)
            };
            self.next.write(b, src | rs, immediate)?;
        } else if op & 0x47e == 0x42e {
            // Sx5 ADDK, unsigned five-bit constant (SPRUFE8B Figure F-30).
            let amount = dst | ((op >> 8) & 0x18);
            let reg = src | rs;
            self.next
                .write(b, reg, self.regs.read(b, reg)?.wrapping_add(amount))?;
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
                (op >> 4 & 7) | rs,
                self.regs.read(b ^ x, src | rs)?.wrapping_add(amount),
            )?;
        } else if op & 0x87f == 0x77 {
            self.stack(op)?;
        } else if mv(op) {
            let high = (op >> 7) & 0x18;
            let (src, dst) = if op & 0x40 == 0 {
                (src | high, dst | rs)
            } else {
                (src | rs, dst | high)
            };
            self.next.write(b, dst, self.regs.read(b ^ x, src)?)?;
        } else if op & 0x1fff == 0x0c6e {
            self.wait = self.wait.max(dst);
        } else if lsdx1::is_lsdx1(op) && lsdx1::is_simple(op) {
            self.lsdx1_form(insn)?;
        } else if dind::is_dind(op) {
            // DSZ bit 18 selects DindDW (Figure C-11) when sz is clear;
            // otherwise the form is Dind (Figure C-10).
            self.dind_form(insn)?;
        } else if rs != 0 && (doff4(op) || (dinc(op) && (op & 0x200 != 0 || dsz(insn) < 4))) {
            // RS extends the generic Doff4/Dinc data register fields;
            // bypass observed-form shortcuts that hardcode low registers.
            self.short_transfer(insn)?;
        } else if !self.filter_form(insn)? {
            return Ok(());
        }
        self.progress.compact += 1;
        Ok(())
    }

    fn register_sum(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let rs = (insn.header & 0x8_0000) >> 15;
        let b = op & 1 != 0;
        let src = op >> 7 & 7;
        let left = self.regs.read(b, (op >> 13) | rs)?;
        let right = self.regs.read(b ^ (op & 0x1000 != 0), src | rs)?;
        let value = if op & 0x800 == 0 {
            left.wrapping_add(right)
        } else {
            left.wrapping_sub(right)
        };
        self.next.write(b, (op >> 4 & 7) | rs, value)?;
        Ok(())
    }

    // Exact compact forms used by the startup code. A false predicate
    // skips the operation without counting a register write.
    fn short_form(&mut self, insn: Op) -> Result<bool> {
        if let Some(active) = self.channel_form(insn)? {
            return Ok(active);
        }
        if let Some(active) = self.mixer_form(insn)? {
            return Ok(active);
        }
        let op = insn.bits;
        let b = op & 1 != 0;
        let src = op >> 7 & 7;
        match op {
            // L3 (SPRUFE8B D-4) and S3 (Figure F-22) register arithmetic.
            // Only the second source can use the opposite bank. S3
            // requires BR=0; with BR=1 the S-unit opcodes are branches.
            _ if op & 0x40e == 0 || (op & 0x40e == 0x00a && insn.header & 0x8000 == 0) => {
                self.register_sum(insn)?;
            }
            0x7876 => self
                .next
                .write(false, 0, self.regs.read(false, 0)?.wrapping_sub(1))?,
            0x4a76 if self.regs.read(false, 0)? == 0 => self.next.write(false, 4, 0)?,
            0x4b6e if self.regs.read(false, 0)? == 0 => self.next.write(false, 6, 0)?,
            0x29e6 if self.regs.read(false, 0)? != 0 => self.next.write(false, 3, 1)?,
            0xc86e if self.regs.read(true, 0)? == 0 => self.next.write(false, 0, 0)?,
            0x4a76 | 0x4b6e | 0x29e6 | 0xc86e => return Ok(false),
            0xcaef | 0xcb67 | 0xcbef | 0xca66 | 0xcae6 | 0x88e6 => {
                if (self.regs.read(true, 0)? == 0) == (op != 0x88e6) {
                    self.next.write(b, src, 0)?;
                }
            }
            0x8223 | 0x8323 => self
                .next
                .write(true, src, self.regs.read(true, src)? | 16)?,
            0x6867 | 0x686f | 0x6a67 | 0x6a6f if self.regs.read(false, 0)? == 0 => {
                self.next.write(true, src, 1)?;
            }
            0xba63 => self.next.write(true, 5, self.regs.read(true, 4)? & 0xff)?,
            0x2ce6 if insn.pc == 0x1182_5f7a => (), // SPMASK
            0x8967 | 0x8866 | 0x886e | 0x88ee | 0x88e7 | 0x8ae6
                if self.regs.read(true, 0)? != 0 =>
            {
                self.next.write(b, src, 0)?;
            }
            _ => return self.loop_form(insn),
        }
        Ok(true)
    }
    // An execute packet holds at most eight operations; the last clears
    // the parallel bit. Return the PC after the packet containing insn.
    fn packet_end(&self, insn: Op) -> Result<u32> {
        let mut next = insn.next;
        let mut parallel = insn.parallel;
        for _ in 0..7 {
            if !parallel {
                return Ok(next);
            }
            let op = fetch(&self.memory.bytes, next)?;
            next = op.next;
            parallel = op.parallel;
        }
        ensure!(!parallel, "DSP execute packet too long");
        Ok(next)
    }

    fn loop_form(&mut self, insn: Op) -> Result<bool> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let src = op >> 7 & 7;
        match op {
            _ if op & 0xbc7e == 0x0c66 => self.loop_start = Some(self.packet_end(insn)?),
            0x3d45 if dsz(insn) == 4 => {
                let base = self.regs.read(true, 6)?;
                self.access(base, 8, true, 4, false, Access::Aligned)?;
                self.next.write(true, 6, base.wrapping_add(16))?;
            }
            0x48e6 | 0x49e6 | 0x4b66 | 0x4be6 | 0x4be7 | 0x4b67 | 0x4976 | 0x4867 | 0x4876
            | 0x4a66
                if self.regs.read(false, 0)? != 0 =>
            {
                return Ok(false);
            }
            0x48e6 | 0x49e6 | 0x4b66 | 0x4be6 | 0x4be7 | 0x4b67 | 0x4976 | 0x4867 | 0x4876
            | 0x4a66 | 0x1a76 | 0x1a77 | 0x1b77 | 0x1b76 | 0x19f6 | 0x1af6 | 0x1af7 | 0x1bf7
            | 0x1bf6 => {
                self.next.write(b, src, 0)?;
            }
            0x2867 | 0x2967 if self.regs.read(false, 0)? != 0 => self.next.write(true, src, 1)?,
            0xdbef | 0xd86f | 0xda6f | 0xdb6f | 0xdaef => {
                self.next.ilc = self.regs.read(true, src)?;
            }
            0xf9e6 | 0xfa66 | 0xfa67 | 0xfaee | 0xfaef | 0xfae6 => {
                self.next.write(b, src, self.regs.read(b, src)? ^ 1)?;
            }
            // During the Battery Saver countdown the predicated move
            // in the branch delay slots is annulled (B0 is zero).
            0xaa6e if insn.pc == 0x1181_4a9a && self.regs.read(true, 0)? == 0 => return Ok(false),
            0xa86e if self.regs.read(true, 0)? == 0 => return Ok(false),
            0xa86e => self.next.write(false, 0, 1)?,
            0xe9e6 | 0xe9ee if self.regs.read(true, 0)? != 0 => return Ok(false),
            0x69e6 | 0x486e if self.regs.read(false, 0)? != 0 => return Ok(false),
            0xe9e6 | 0xe9ee | 0x69e6 => self.next.write(false, 3, 1)?,
            0x486e => self.next.write(false, 0, 0)?,
            0x2a66 | 0x2a67 if self.regs.read(false, 0)? != 0 => self.next.write(b, 4, 1)?,
            0xca6f if self.regs.read(true, 0)? == 0 => self.next.write(true, 4, 0)?,
            0x6ae6 if self.regs.read(false, 0)? == 0 => self.next.write(false, 5, 1)?,
            0xa636 => self
                .next
                .write(false, 4, self.regs.read(true, 15)?.wrapping_add(20))?,
            0x68e6 if self.regs.read(false, 0)? == 0 => self.next.write(false, 1, 1)?,
            0x2ae7 if self.regs.read(false, 0)? != 0 => self.next.write(true, 5, 1)?,
            0xe866 | 0xea66 | 0xea67 | 0xe9f6 if self.regs.read(true, 0)? == 0 => {
                self.next.write(b, src, 1)?;
            }
            0x6867 | 0x686f | 0x6a67 | 0x6a6f | 0x8967 | 0x8866 | 0x886e | 0x88ee | 0x8ae6
            | 0x2867 | 0x2967 | 0x2a66 | 0x6ae6 | 0x68e6 | 0x2ae7 | 0xe866 | 0xea66 | 0xe9f6
            | 0x2a67 | 0xca6f | 0xea67 | 0x88e7 => {
                return Ok(false);
            }
            _ => return self.task_form(insn),
        }
        Ok(true)
    }

    // Remaining forms for selector setup and task creation.
    fn task_form(&mut self, insn: Op) -> Result<bool> {
        match insn.bits {
            0x7976 => self
                .next
                .write(false, 2, self.regs.read(false, 2)?.wrapping_sub(1))?,
            0xa9e6 if self.regs.read(true, 0)? != 0 => self.next.write(false, 3, 1)?,
            0x39f6 => self.next.write(false, 3, 1)?,
            0x6b66 if self.regs.read(false, 0)? == 0 => self.next.write(false, 6, 1)?,
            0x0a66 | 0x0a67 if self.regs.read(false, 0)? != 0 => {
                self.next.write(insn.bits & 1 != 0, 4, 0)?;
            }
            0x3b76 => self.next.write(false, 6, 1)?,
            0x4b6f if self.regs.read(false, 0)? == 0 => self.next.write(true, 6, 0)?,
            0xc8e7 if self.regs.read(true, 0)? == 0 => self.next.write(true, 1, 0)?,
            0x0b66 | 0x086f | 0x08e6 if self.regs.read(false, 0)? != 0 => {
                self.next.write(insn.bits & 1 != 0, insn.bits >> 7 & 7, 0)?;
            }
            0x0b66 | 0x086f | 0x08e6 | 0xc8e7 | 0x4b6f | 0x0a66 | 0x0a67 | 0x6b66 | 0xa9e6 => {
                return Ok(false);
            }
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
            0xc866 if self.regs.read(true, 0)? == 0 => self.next.write(false, 0, 0)?,
            0xfa23 => self
                .next
                .write(true, 4, self.regs.read(true, 4)? | 1 << 31)?,
            0xea23 => self
                .next
                .write(true, 4, self.regs.read(true, 4)? | 1 << 15)?,
            0xe8e7 if self.regs.read(true, 0)? == 0 => self.next.write(true, 1, 1)?,
            0xc866 | 0xe8e7 => return Ok(false),
            _ => self.region_form(insn)?,
        }
        Ok(true)
    }

    fn region_form(&mut self, insn: Op) -> Result<()> {
        match insn.bits {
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
            0x4cf7 | 0xccf7 => self.next.write(
                true,
                15,
                self.regs
                    .read(true, 15)?
                    .wrapping_sub((insn.bits >> 13) * 4),
            )?,
            0x2637 => self
                .next
                .write(true, 4, self.regs.read(true, 15)?.wrapping_add(4))?,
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
            0x3a62 => self
                .next
                .write(false, 1, self.regs.read(false, 4)? & 0xff)?,
            0x1263 | 0x1363 | 0x13e3 => {
                self.next
                    .write(true, 0, self.regs.read(true, insn.bits >> 7 & 7)? & 0xffff)?;
            }
            0x4737 => self
                .next
                .write(true, 6, self.regs.read(true, 15)?.wrapping_add(8))?,
            0x81ae => self.next.write(
                false,
                4,
                self.regs
                    .read(false, 4)?
                    .wrapping_add(self.regs.read(false, 3)?),
            )?,
            0x0b0a if insn.pc == 0x1181_4a94 && insn.header & 0x8000 != 0 => {
                self.branch(0x1181_4ad8)?;
            }
            0x090a if insn.pc == 0x1181_54e8 && insn.header & 0x8000 != 0 => {
                self.branch(0x1181_5528)?;
            }
            0x868a | 0x044a | 0x070a | 0x098a | 0x860a | 0x8a0a | 0x650a | 0x690a | 0x6d0a
                if insn.header & 0x8000 != 0 =>
            {
                self.wait = self.wait.max(insn.bits >> 13);
                self.branch((insn.pc & !31).wrapping_add((insn.bits >> 6 & 127) * 2))?;
            }
            _ => self.interrupt_form(insn)?,
        }
        Ok(())
    }

    fn interrupt_form(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        match op {
            0x7b62 | 0xbb62 => self
                .next
                .write(false, op >> 13, self.regs.read(false, 6)? & 255)?,
            0xdba2 => self
                .next
                .write(false, 7, self.regs.read(false, 7)? | (1 << 30))?,
            0x79e2 | 0x7a62 | 0x1a62 | 0x1a63 | 0x1ae3 | 0x1b62 | 0x9a62 | 0x9b63 | 0xbae3
            | 0xbbe3 => {
                let b = op & 1 != 0;
                self.next
                    .write(b, op >> 13, self.regs.read(b, op >> 7 & 7)? & 255)?;
            }
            0x1dec if dsz(insn) == 4 => {
                let ptr = self.regs.read(false, 7)?;
                self.access(ptr, 8, true, 6, true, Access::Aligned)?;
                self.next.write(false, 7, ptr.wrapping_add(8))?;
            }
            0x0dcc if dsz(insn) == 4 => {
                let ptr = self.regs.read(false, 7)?;
                self.access(ptr, 8, false, 4, true, Access::Aligned)?;
                self.next.write(false, 7, ptr.wrapping_add(8))?;
            }
            _ => self.bit_form(insn)?,
        }
        Ok(())
    }
    fn bit_form(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        match op {
            // Single bit EXTU has a split five-bit left shift count.
            0x7a82 | 0x7982 | 0x7182 | 0x9182 | 0xb182 | 0xd182 | 0x0982 | 0x2982 | 0x4982
            | 0x6982 | 0x8982 | 0xa982 | 0xc982 | 0xe982 | 0xa302 | 0xf182 | 0xe182 | 0xc182
            | 0x8302 => {
                let shift = (op >> 13) | (op >> 8 & 0x18);
                let source = self.regs.read(false, op >> 7 & 7)?;
                self.next.write(false, 0, (source << shift) >> 31)?;
            }
            // SET and CLR use the same split bit index as EXTU.
            0xdba3 | 0xd9a2 | 0xbb22 | 0x4aa3 | 0xc2a3 | 0xdaa3 | 0xeaa3 | 0x2a22 | 0x4a22
            | 0x8a22 | 0xfa42 | 0xf223 | 0xc243 | 0xea43 | 0x81c2 | 0x51c2 | 0xa1c2 | 0x0ac3
            | 0x4ac3 | 0xb9c2 | 0xd9c2 => {
                let b = op & 1 != 0;
                let reg = op >> 7 & 7;
                let mask = 1 << ((op >> 13) | (op >> 8 & 0x18));
                let value = self.regs.read(b, reg)?;
                self.next.write(
                    b,
                    reg,
                    if op & 0x20 != 0 {
                        value | mask
                    } else {
                        value & !mask
                    },
                )?;
            }
            _ => self.short_transfer(insn)?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::CSR_SAT;
    use super::*;
    use crate::dsp::reset::{packet::BASE, prefix::Trace};
    use anyhow::Context as _;

    fn packet(op: u32, header: u32) -> Result<Cpu> {
        let image: Vec<_> = [op, 0, 0, 0, 0, 0, 0, header]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        Cpu::start(
            &image,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )
    }

    #[test]
    fn compact_l3_0xd1c1_adds_b6_and_a3_into_b4() -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure D-4: 0xd1c1 is ADD.L2X B6,A3,B4
        // (src1=6, x=1, op=0 ADD, src2=3, dst=4, s=1).
        let mut cpu = packet(0xd1c1, 0xe020_0000)?;
        cpu.regs.write(true, 6, 0x1234_5678)?;
        cpu.regs.write(false, 3, 0x0fed_cba9)?;
        cpu.regs.write(true, 4, 0xdead_beef)?;
        cpu.regs.write(false, 4, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(true, 4)?,
            0x1234_5678_u32.wrapping_add(0x0fed_cba9),
            "cross-bank ADD did not write B4"
        );
        assert_eq!(
            cpu.regs.read(false, 4)?,
            0xcafe_f00d,
            "cross-bank ADD wrote the wrong bank"
        );
        assert_eq!(cpu.regs.read(true, 6)?, 0x1234_5678, "ADD clobbered B6");
        assert_eq!(cpu.regs.read(false, 3)?, 0x0fed_cba9, "ADD clobbered A3");
        Ok(())
    }

    #[test]
    fn compact_l3_0xd1c1_rs_selects_high_registers() -> Result<(), Box<dyn std::error::Error>> {
        // RS=1 moves all three 3-bit fields to the high register set:
        // ADD.L2X B22,A19,B20.
        let mut cpu = packet(0xd1c1, 0xe028_0000)?;
        cpu.regs.write(true, 22, 0x1111_1111)?;
        cpu.regs.write(false, 19, 0x2222_2222)?;
        cpu.regs.write(true, 20, 0xdead_beef)?;
        cpu.regs.write(true, 6, 0x3333_3333)?;
        cpu.regs.write(false, 3, 0x4444_4444)?;
        cpu.regs.write(true, 4, 0x5555_5555)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(true, 20)?,
            0x1111_1111_u32.wrapping_add(0x2222_2222),
            "RS=1 ADD did not write B20"
        );
        assert_eq!(cpu.regs.read(true, 4)?, 0x5555_5555, "RS=1 wrote B4");
        assert_eq!(cpu.regs.read(true, 6)?, 0x3333_3333, "RS=1 clobbered B6");
        assert_eq!(cpu.regs.read(false, 3)?, 0x4444_4444, "RS=1 clobbered A3");
        Ok(())
    }

    #[test]
    fn compact_l3_0xf1f1_wraps_across_banks_and_honors_rs() -> Result<(), Box<dyn std::error::Error>>
    {
        // SPRUFE8B Figure D-4: 0xf1f1 is ADD.L2X B7,A3,B7
        // (src1=7, x=1, op=0 ADD, src2=3, dst=7, s=1).
        for (header, bank) in [(0xe020_0000, 0), (0xe028_0000, 16)] {
            let mut cpu = packet(0xf1f1, header)?;
            let lhs = 0x7fff_ffff;
            let rhs = 1;
            cpu.regs.write(true, 7 + bank, lhs)?;
            cpu.regs.write(false, 3 + bank, rhs)?;
            cpu.regs.write(false, 7 + bank, 0xdead_beef)?;
            cpu.regs.write(true, 3 + bank, 0xcafe_f00d)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(true, 7 + bank)?,
                lhs.wrapping_add(rhs),
                "RS={bank} ADD did not wrap into B{}",
                7 + bank
            );
            assert_eq!(
                cpu.regs.read(false, 7 + bank)?,
                0xdead_beef,
                "RS={bank} wrote the opposite bank"
            );
            assert_eq!(
                cpu.regs.read(true, 3 + bank)?,
                0xcafe_f00d,
                "RS={bank} clobbered the opposite src2"
            );
            assert_eq!(
                cpu.regs.read(false, 3 + bank)?,
                rhs,
                "RS={bank} clobbered src2"
            );
        }
        Ok(())
    }

    #[test]
    fn compact_l3_sub_uses_src1_minus_src2() -> Result<(), Box<dyn std::error::Error>> {
        // 0x2930 is SUB.L1 A1,A2,A3
        // (src1=1, x=0, op=1 SUB, src2=2, dst=3, s=0).
        let mut cpu = packet(0x2930, 0xe020_0000)?;
        cpu.regs.write(false, 1, 0x8000_0000)?;
        cpu.regs.write(false, 2, 1)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, 3)?,
            0x7fff_ffff,
            "SUB did not compute src1 - src2 with wrapping"
        );
        Ok(())
    }

    #[test]
    fn compact_l3_rejects_sat_expansion() -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Table 3-14: SAT selects SADD/SSUB, which fetch rejects.
        let mut cpu = packet(0xf1f1, 0xe020_4000)?;
        let error = cpu
            .issue()
            .err()
            .context("accepted compact SAT expansion")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unsupported compact expansion"),
            "unexpected SAT error: {error:#}"
        );
        Ok(())
    }

    #[test]
    fn compact_l3_rejects_unrelated_encoding() -> Result<(), Box<dyn std::error::Error>> {
        // Bit 1 set is not an L3 form.
        let mut cpu = packet(0x0002, 0xe020_0000)?;
        assert!(
            cpu.issue().is_err(),
            "accepted non-L3 compact encoding 0x0002"
        );
        Ok(())
    }

    #[test]
    fn compact_mvk_l_0x8a67_honors_predicate_side_and_rs() -> Result<(), Box<dyn std::error::Error>>
    {
        // SPRUFE8B Figure G-3: 0x8a66/0x8a67 is [B0] MVK.L 0,dst.
        // s selects the side and RS extends dst to the high registers.
        for (op, bank) in [(0x8a66_u32, false), (0x8a67_u32, true)] {
            for (header, rs) in [(0xe020_0000_u32, 0_u32), (0xe028_0000_u32, 16_u32)] {
                let dst = 4 + rs;
                for active in [false, true] {
                    let mut cpu = packet(op, header)?;
                    cpu.regs.write(true, 0, u32::from(active))?;
                    cpu.regs.write(bank, dst, 0xdead_beef)?;
                    cpu.regs.write(!bank, dst, 0xcafe_f00d)?;
                    cpu.regs.write(bank, dst + 1, 0x1234_5678)?;
                    cpu.issue()?;
                    let expected = if active { 0 } else { 0xdead_beef };
                    assert_eq!(
                        cpu.regs.read(bank, dst)?,
                        expected,
                        "op {op:#06x} header {header:#010x} active {active} wrote the wrong value"
                    );
                    assert_eq!(
                        cpu.regs.read(!bank, dst)?,
                        0xcafe_f00d,
                        "op {op:#06x} header {header:#010x} active {active} wrote the opposite side"
                    );
                    assert_eq!(
                        cpu.regs.read(bank, dst + 1)?,
                        0x1234_5678,
                        "op {op:#06x} header {header:#010x} active {active} clobbered a neighbor"
                    );
                    assert_eq!(
                        cpu.regs.read(true, 0)?,
                        u32::from(active),
                        "op {op:#06x} header {header:#010x} clobbered B0"
                    );
                    assert_eq!(
                        cpu.progress.compact,
                        u32::from(active),
                        "op {op:#06x} header {header:#010x} active {active} counted a skipped write"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_g3_supports_neighboring_units_predicates_and_rs()
    -> Result<(), Box<dyn std::error::Error>> {
        // Figure G-3 defines .L/.S/.D units and all four predicates.
        // RS extends dst and s selects the destination side.
        for (op, pred_bank, pred_invert, bank, dst, value) in [
            (0x2977_u32, false, false, true, 2_u32, 1_u32), // [A0] MVK.D 1,B2
            (0x6977, false, true, true, 2, 1),              // [!A0] MVK.D 1,B2
            (0xa977, true, false, true, 2, 1),              // [B0] MVK.D 1,B2
            (0xe977, true, true, true, 2, 1),               // [!B0] MVK.D 1,B2
            (0x8a6e, true, false, false, 4, 0),             // [B0] MVK.S 0,A4
            (0x8a6f, true, false, true, 4, 0),              // [B0] MVK.S 0,B4
            (0x8a76, true, false, false, 4, 0),             // [B0] MVK.D 0,A4
            (0x8a77, true, false, true, 4, 0),              // [B0] MVK.D 0,B4
            (0x4a67, false, true, true, 4, 0),              // [!A0] MVK.L 0,B4
            (0xca67, true, true, true, 4, 0),               // [!B0] MVK.L 0,B4
        ] {
            for (header, rs) in [(0xe020_0000_u32, 0_u32), (0xe028_0000_u32, 16_u32)] {
                for active in [false, true] {
                    let mut cpu = packet(op, header)?;
                    let predicate = if pred_invert {
                        u32::from(!active)
                    } else {
                        u32::from(active)
                    };
                    cpu.regs.write(pred_bank, 0, predicate)?;
                    let dst = dst + rs;
                    cpu.regs.write(bank, dst, 0xdead_beef)?;
                    cpu.regs.write(!bank, dst, 0xcafe_f00d)?;
                    cpu.regs.write(bank, dst + 1, 0x1234_5678)?;
                    cpu.issue()?;
                    let expected = if active { value } else { 0xdead_beef };
                    assert_eq!(
                        cpu.regs.read(bank, dst)?,
                        expected,
                        "op {op:#06x} header {header:#010x} active {active} wrote the wrong value"
                    );
                    assert_eq!(
                        cpu.regs.read(!bank, dst)?,
                        0xcafe_f00d,
                        "op {op:#06x} header {header:#010x} active {active} wrote the opposite side"
                    );
                    assert_eq!(
                        cpu.regs.read(bank, dst + 1)?,
                        0x1234_5678,
                        "op {op:#06x} header {header:#010x} active {active} clobbered a neighbor"
                    );
                    assert_eq!(
                        cpu.progress.compact,
                        u32::from(active),
                        "op {op:#06x} header {header:#010x} active {active} counted a skipped write"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_s3_and_l2c_forms_match_ti_figures() -> Result<(), Box<dyn std::error::Error>> {
        // S3 ADD A3, A5, A5 (SPRUFE8B Figure F-22): 0x62da.
        let mut cpu = packet(0x62da, 0xe020_0000)?;
        cpu.regs.write(false, 3, 7)?;
        cpu.regs.write(false, 5, 5)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 5)?, 12, "S3 ADD A3,A5,A5");

        // S3 ADD A6, A6, A4: 0xc34a.
        let mut cpu = packet(0xc34a, 0xe020_0000)?;
        cpu.regs.write(false, 6, 9)?;
        cpu.regs.write(false, 4, 0)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 4)?, 18, "S3 ADD A6,A6,A4");

        // S3 SUB.L1X A3, B5, A5: 0x7ada (x=1, op=1).
        let mut cpu = packet(0x7ada, 0xe020_0000)?;
        cpu.regs.write(false, 3, 10)?;
        cpu.regs.write(true, 5, 3)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 5)?, 7, "S3 SUB.L1X A3,B5,A5");

        // RS=1 extends all three S3 register fields: ADD A19, A21, A21.
        let mut cpu = packet(0x62da, 0xe028_0000)?;
        cpu.regs.write(false, 19, 7)?;
        cpu.regs.write(false, 21, 5)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 21)?, 12, "S3 RS ADD A19,A21,A21");
        assert_eq!(cpu.regs.read(false, 5)?, 0xdead_beef, "S3 RS wrote A5");

        // BR=1 decodes S-unit compact opcodes as branches. 0xc34a is
        // Sbu8 BNOP .S1 13, 5 (SPRUFE8B Figure F-18).
        let mut cpu = packet(0xc34a, 0xe020_8000)?;
        cpu.issue()?;
        assert_eq!(cpu.wait, 5, "Sbu8 wait");
        assert_eq!(cpu.pc, BASE + 26, "Sbu8 branch target");

        // 0x62da with BR=1 is Scs10 CALLP (Figure F-19), which is not
        // modeled; it must stop instead of executing as S3 ADD.
        let mut cpu = packet(0x62da, 0xe020_8000)?;
        cpu.regs.write(false, 5, 5)?;
        let error = cpu
            .issue()
            .err()
            .context("accepted compact CALLP as S3 ADD")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unsupported compact"),
            "unexpected BR=1 S3 error: {error:#}"
        );
        assert_eq!(cpu.regs.read(false, 5)?, 5, "BR=1 S3 wrote A5");
        assert_eq!(cpu.progress.compact, 0, "BR=1 S3 counted an instruction");

        // L2c CMPEQ A4, A6, A0 (SPRUFE8B Figure D-7): 0x8768.
        for (left, right, expected) in [(9_u32, 9_u32, 1_u32), (9, 8, 0)] {
            let mut cpu = packet(0x8768, 0xe020_0000)?;
            cpu.regs.write(false, 4, left)?;
            cpu.regs.write(false, 6, right)?;
            cpu.regs.write(false, 0, 0xdead_beef)?;
            cpu.regs.write(true, 0, 0xcafe_f00d)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 0)?, expected, "L2c CMPEQ 0x8768");
            assert_eq!(cpu.regs.read(true, 0)?, 0xcafe_f00d, "L2c wrote B0");
        }

        // L2c CMPEQ A4, A3, A0: 0x85e8.
        for (left, right, expected) in [(4_u32, 4_u32, 1_u32), (4, 3, 0)] {
            let mut cpu = packet(0x85e8, 0xe020_0000)?;
            cpu.regs.write(false, 4, left)?;
            cpu.regs.write(false, 3, right)?;
            cpu.regs.write(false, 0, 0xdead_beef)?;
            cpu.regs.write(true, 0, 0xcafe_f00d)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 0)?, expected, "L2c CMPEQ 0x85e8");
            assert_eq!(cpu.regs.read(true, 0)?, 0xcafe_f00d, "L2c wrote B0");
        }

        // RS=1 extends L2c fields: 0x8768 is CMPEQ A20, A22, A16.
        let mut cpu = packet(0x8768, 0xe028_0000)?;
        cpu.regs.write(false, 20, 9)?;
        cpu.regs.write(false, 22, 9)?;
        cpu.regs.write(false, 16, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 16)?, 1, "L2c RS CMPEQ A20,A22,A16");
        Ok(())
    }

    #[test]
    fn compact_high_register_forms_accept_observed_mvk_and_mv()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0x27a7 is MVK.L 1, B7 (SPRUFE8B Figure D-8, Lx5). RS selects B23.
        for (header, dst, other) in [(0xe020_0000, 7, 23), (0xe028_0000, 23, 7)] {
            let mut cpu = packet(0x27a7, header)?;
            cpu.regs.write(true, dst, 0xdead_beef)?;
            cpu.regs.write(true, other, 0xcafe_f00d)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(true, dst)?, 1, "MVK.L dst {dst}");
            assert_eq!(
                cpu.regs.read(true, other)?,
                0xcafe_f00d,
                "MVK.L other {other}"
            );
        }

        // 0xd407 is MV.L2X A8, B6 (SPRUFE8B Figure G-1, LSDmvto).
        // RS selects B22 while srcms keeps the source in A8.
        for (header, dst, other) in [(0xe020_0000, 6, 22), (0xe028_0000, 22, 6)] {
            let mut cpu = packet(0xd407, header)?;
            cpu.regs.write(false, 8, 0x1234_5678)?;
            cpu.regs.write(true, dst, 0xdead_beef)?;
            cpu.regs.write(true, other, 0xcafe_f00d)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(true, dst)?, 0x1234_5678, "MV dst {dst}");
            assert_eq!(cpu.regs.read(true, other)?, 0xcafe_f00d, "MV other {other}");
        }

        // 0x0007 is a valid LSDmvto; RS extends the destination to B16
        // while srcms keeps the source in B0.
        let mut cpu = packet(0x0007, 0xe028_0000)?;
        cpu.regs.write(true, 0, 0x1234_5678)?;
        cpu.regs.write(true, 16, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 16)?, 0x1234_5678, "MV B0->B16");
        assert_eq!(cpu.regs.read(true, 0)?, 0x1234_5678, "MV clobbered B0");
        Ok(())
    }

    #[test]
    fn compact_mv_forms_decode_rs_ms_bank_and_cross_path() -> Result<(), Box<dyn std::error::Error>>
    {
        // SPRUFE8B Figures G-1 and G-2. RS extends the register without an
        // ms field; the 2-bit ms field selects any of the four register
        // banks for the other operand. x selects the cross path and s
        // selects the destination side.
        for (op, src_bank, src, dst_bank, dst) in [
            // 0xb847: MV.L2X A16,B21 (G-2 dstms=2, src2=0, x=1, s=1).
            (0xb847_u32, false, 16_u32, true, 21_u32),
            // 0x7bc7: MV.L2X A23,B19 (G-2 dstms=2, src2=7, x=1, s=1).
            (0x7bc7, false, 23, true, 19),
            // 0x5b47: MV.L2X A22,B18 (G-2 dstms=2, src2=6, x=1, s=1).
            (0x5b47, false, 22, true, 18),
            // 0x1187: MV.L2X A3,B16 (G-1 srcms=0, src2=3, x=1, s=1).
            (0x1187, false, 3, true, 16),
        ] {
            let mut cpu = packet(op, 0xe028_0000)?;
            let value = 0x1234_5678;
            cpu.regs.write(src_bank, src, value)?;
            cpu.regs.write(dst_bank, dst, 0xdead_beef)?;
            cpu.regs.write(!dst_bank, dst, 0x8765_4321)?;
            cpu.regs.write(!src_bank, src, 0x1111_2222)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(dst_bank, dst)?, value, "op {op:#06x}");
            assert_eq!(
                cpu.regs.read(!dst_bank, dst)?,
                0x8765_4321,
                "op {op:#06x} wrote the opposite side"
            );
            assert_eq!(
                cpu.regs.read(!src_bank, src)?,
                0x1111_2222,
                "op {op:#06x} clobbered the opposite source"
            );
            assert_eq!(
                cpu.regs.read(src_bank, src)?,
                value,
                "op {op:#06x} clobbered the source"
            );
            assert_eq!(cpu.clock, 1, "op {op:#06x} latency");
            assert_eq!(cpu.wait, 0, "op {op:#06x} wait");
            assert_eq!(cpu.progress.compact, 1, "op {op:#06x} compact count");
            assert!(cpu.loads.is_empty(), "op {op:#06x} queued a load");
            assert!(cpu.memory.changes.is_empty(), "op {op:#06x} wrote memory");
        }

        // G-1 srcms=2 with RS=1: 0x0986 is MV.L1 A19,A16.
        let mut cpu = packet(0x0986, 0xe028_0000)?;
        cpu.regs.write(false, 19, 0x5555_6666)?;
        cpu.regs.write(false, 16, 0xdead_beef)?;
        cpu.regs.write(false, 3, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 16)?, 0x5555_6666, "G-1 srcms=2");
        assert_eq!(cpu.regs.read(false, 3)?, 0xcafe_f00d, "G-1 clobbered A3");

        // G-2 dstms=0 with RS=1: 0x9247 is MV.L2X A20,B4.
        let mut cpu = packet(0x9247, 0xe028_0000)?;
        cpu.regs.write(false, 20, 0x7777_8888)?;
        cpu.regs.write(true, 4, 0xdead_beef)?;
        cpu.regs.write(false, 4, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 4)?, 0x7777_8888, "G-2 dstms=0");
        assert_eq!(cpu.regs.read(false, 4)?, 0xcafe_f00d, "G-2 wrote A4");

        // RS=0 keeps the low bank: 0xb847 is MV.L2X A0,B21.
        let mut cpu = packet(0xb847, 0xe020_0000)?;
        cpu.regs.write(false, 0, 0x9999_aaaa)?;
        cpu.regs.write(true, 21, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 21)?, 0x9999_aaaa, "RS=0 MV");
        assert_eq!(cpu.regs.read(true, 5)?, 0xcafe_f00d, "RS=0 wrote B5");
        Ok(())
    }

    #[test]
    fn compact_dstar_task4_moves_at_0x1180d82c() -> Result<(), Box<dyn std::error::Error>> {
        // Actual V1.03 fetch packet at 0x1180_d820 with header 0xe308_0000
        // (RS=1, layout words 3 and 4 compact). The four moves are
        // MV.L2X A16,B21; MV.L2X A23,B19; MV.L2X A22,B18; MV.L2X A3,B16.
        let mut data = vec![0_u8; 0xd840];
        let base = 0xd820;
        data.get_mut(base + 12..base + 16)
            .context("short packet")?
            .copy_from_slice(&0x7bc7_b847_u32.to_le_bytes());
        data.get_mut(base + 16..base + 20)
            .context("short packet")?
            .copy_from_slice(&0x1187_5b47_u32.to_le_bytes());
        data.get_mut(base + 28..base + 32)
            .context("short packet")?
            .copy_from_slice(&0xe308_0000_u32.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_d82c,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 16, 0x1000_0016)?;
        cpu.regs.write(false, 23, 0x2000_0023)?;
        cpu.regs.write(false, 22, 0x3000_0022)?;
        cpu.regs.write(false, 3, 0x4000_0003)?;
        cpu.regs.write(true, 21, 0xdead_beef)?;
        cpu.regs.write(true, 19, 0xdead_beef)?;
        cpu.regs.write(true, 18, 0xdead_beef)?;
        cpu.regs.write(true, 16, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 21)?, 0x1000_0016, "A16->B21");
        assert_eq!(cpu.pc, 0x1180_d82e, "first move PC");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 19)?, 0x2000_0023, "A23->B19");
        assert_eq!(cpu.pc, 0x1180_d830, "second move PC");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 18)?, 0x3000_0022, "A22->B18");
        assert_eq!(cpu.pc, 0x1180_d832, "third move PC");
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 16)?, 0x4000_0003, "A3->B16");
        assert_eq!(cpu.pc, 0x1180_d834, "fourth move PC");
        assert_eq!(cpu.progress.compact, 4, "compact count");
        Ok(())
    }

    #[test]
    fn compact_mv_rejects_malformed_controls() -> Result<(), Box<dyn std::error::Error>> {
        // Unit 11 is reserved in Figures G-1 and G-2.
        for op in [0xb85f_u32, 0x119f] {
            for header in [0xe020_0000_u32, 0xe028_0000_u32] {
                let mut cpu = packet(op, header)?;
                cpu.regs.write(false, 3, 0xdead_beef)?;
                cpu.regs.write(true, 16, 0xcafe_f00d)?;
                let error = cpu.issue().err().with_context(|| {
                    format!("accepted reserved MV unit {op:#06x} header {header:#010x}")
                })?;
                assert!(
                    error
                        .root_cause()
                        .to_string()
                        .contains("unsupported compact"),
                    "unexpected MV unit error for {op:#06x}: {error:#}"
                );
                assert_eq!(
                    cpu.progress.compact, 0,
                    "op {op:#06x} counted an instruction"
                );
            }
        }
        // Bit 5 set is neither LSDmvto nor LSDmvfr. 0xb827 is Lx1c and
        // 0xb82f is Sx2op, so use 0xb83f to exercise the malformed MV path.
        for header in [0xe020_0000_u32, 0xe028_0000_u32] {
            let mut cpu = packet(0xb83f, header)?;
            cpu.regs.write(false, 3, 0xdead_beef)?;
            cpu.regs.write(true, 16, 0xcafe_f00d)?;
            let error = cpu.issue().err().with_context(|| {
                format!("accepted malformed MV bit 5 with header {header:#010x}")
            })?;
            assert!(
                error
                    .root_cause()
                    .to_string()
                    .contains("unsupported compact"),
                "unexpected malformed MV error: {error:#}"
            );
            assert_eq!(
                cpu.progress.compact, 0,
                "malformed MV counted an instruction"
            );
        }
        Ok(())
    }

    #[test]
    fn compact_sx1b_bnop_uses_b_register_and_n3_delay() -> Result<(), Box<dyn std::error::Error>> {
        // Actual V1.03 task 4 packet at 0x1180_d9a0 with header 0xe100_8000
        // (BR=1, layout word 3 compact). 0xa26f is BNOP B4,5 (Figure F-32).
        let mut data = vec![0_u8; 0xd9c0];
        let base = 0xd9a0;
        data.get_mut(base + 12..base + 16)
            .context("short packet")?
            .copy_from_slice(&0xa26f_3c2a_u32.to_le_bytes());
        data.get_mut(base + 28..base + 32)
            .context("short packet")?
            .copy_from_slice(&0xe100_8000_u32.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_d9ae,
                ..Trace::default()
            },
        )?;
        let target = 0x1180_dc00;
        cpu.regs.write(true, 4, target)?;
        cpu.regs.write(true, 20, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.wait, 5, "BNOP N3 wait");
        assert_eq!(cpu.pc, target, "BNOP B4 target");
        assert_eq!(cpu.clock, 6, "BNOP latency");
        assert_eq!(cpu.progress.compact, 1, "BNOP compact count");
        assert!(cpu.loads.is_empty(), "BNOP queued a load");

        // RS=1 does not extend the Sx1b B0-B15 source field.
        let mut cpu = packet(0xa26f, 0xe028_0000)?;
        cpu.regs.write(true, 4, target)?;
        cpu.regs.write(true, 20, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.pc, target, "RS=1 BNOP B4 target");
        assert_eq!(cpu.wait, 5, "RS=1 BNOP wait");

        // BR=0 does not change Sx1b decoding.
        let mut cpu = packet(0xa26f, 0xe020_0000)?;
        cpu.regs.write(true, 4, target)?;
        cpu.issue()?;
        assert_eq!(cpu.pc, target, "BR=0 BNOP B4 target");

        // s=0 is not the Sx1b B-side form and must not branch.
        let mut cpu = packet(0xa26e, 0xe020_8000)?;
        cpu.regs.write(true, 4, target)?;
        let error = cpu.issue().err().context("accepted Sx1b with s=0")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unsupported compact"),
            "unexpected Sx1b s=0 error: {error:#}"
        );
        assert_eq!(cpu.progress.compact, 0, "Sx1b s=0 counted an instruction");
        Ok(())
    }

    #[test]
    fn compact_dstar_task4_dind_at_0x1180d9f0() -> Result<(), Box<dyn std::error::Error>> {
        // Actual V1.03 packet at 0x1180_d9e0 with header 0xe240_010c
        // (DSZ=0, RS=0, layout word 4 compact). 0x668c is LDBU
        // *A5[A3],A0 and its parallel 0x27f0 is ADD A7,1,A7.
        let mut data = vec![0_u8; 0xda00];
        let base = 0xd9e0;
        data.get_mut(base + 16..base + 20)
            .context("short packet")?
            .copy_from_slice(&0x27f0_668c_u32.to_le_bytes());
        data.get_mut(base + 28..base + 32)
            .context("short packet")?
            .copy_from_slice(&0xe240_010c_u32.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_d9f0,
                ..Trace::default()
            },
        )?;
        let address = 0x1180_0300;
        cpu.regs.write(false, 3, 0)?;
        cpu.regs.write(false, 5, address)?;
        cpu.regs.write(false, 7, 5)?;
        cpu.regs.write(false, 0, 0xdead_beef)?;
        cpu.memory.store(address, 1, 0xab)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 7)?, 6, "parallel ADD A7,1,A7");
        assert_eq!(cpu.pc, 0x1180_d9f4, "packet end");
        cpu.clock += 5;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 0)?, 0xab, "LDBU *A5[A3],A0");
        Ok(())
    }

    #[test]
    fn compact_dind_side_swap_and_secondary_size() -> Result<(), Box<dyn std::error::Error>> {
        // 0x84cd is LDW *B5[B4],A4: s selects the base/index side and t
        // selects the data side. 0x664c with RS=1, DSZ=3 is LDH
        // *A4[A19],A20.
        let base = BASE + 8;
        let mut cpu = packet(0x84cd, 0xe020_0000)?;
        cpu.regs.write(true, 5, base)?;
        cpu.regs.write(true, 4, 0)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.memory.store(base, 4, 0x1234_5678)?;
        cpu.issue()?;
        cpu.clock += 5;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 4)?, 0x1234_5678, "LDW *B5[B4],A4");

        let header: u32 = 0xe020_0000 | 0x8_0000 | (3 << 16);
        let mut data = vec![0_u8; 0x21a40];
        let pc = 0x1182_1a20;
        let off = 0x21a20;
        data.get_mut(off..off + 2)
            .context("short packet")?
            .copy_from_slice(&0x664c_u16.to_le_bytes());
        data.get_mut(off + 28..off + 32)
            .context("short packet")?
            .copy_from_slice(&header.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: pc,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 4, base)?;
        cpu.regs.write(false, 19, 0)?;
        cpu.regs.write(false, 20, 0xdead_beef)?;
        cpu.memory.store(base, 2, 0x8001)?;
        cpu.issue()?;
        cpu.clock += 5;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 20)?, 0xffff_8001, "LDH *A4[A19],A20");
        Ok(())
    }

    #[test]
    fn compact_dind_rs_ptr_side_and_signed_banks() -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure C-10: RS extends src1 and src/dst, not the
        // ptr field (A4-A7/B4-B7). s selects base and index side, t
        // selects the data side, and sz selects the secondary size.
        let base = BASE + 8;
        let mut cpu = packet(0x84cd, 0xe028_0000)?;
        cpu.regs.write(true, 5, base)?;
        cpu.regs.write(true, 20, 1)?;
        cpu.regs.write(false, 20, 0xdead_beef)?;
        cpu.memory.store(base + 4, 4, 0x1234_5678)?;
        cpu.issue()?;
        cpu.clock += 5;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 20)?, 0x1234_5678, "LDW *B5[B20],A20");
        assert_eq!(cpu.regs.read(true, 5)?, base, "Dind changed B5");
        assert_eq!(cpu.regs.read(true, 20)?, 1, "Dind changed B20");

        // 0x775c with RS=1, DSZ=2 is LDHU *A6[A19],B21.
        let mut cpu = packet(0x775c, 0xe02a_0000)?;
        cpu.regs.write(false, 6, base)?;
        cpu.regs.write(false, 19, 1)?;
        cpu.regs.write(true, 21, 0xdead_beef)?;
        cpu.memory.store(base + 2, 2, 0x8081)?;
        cpu.issue()?;
        cpu.clock += 5;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(true, 21)?, 0x8081, "LDHU *A6[A19],B21");
        assert_eq!(cpu.regs.read(false, 6)?, base, "Dind changed A6");
        assert_eq!(cpu.regs.read(false, 19)?, 1, "Dind changed A19");

        // 0x47a5 with RS=1, DSZ=3 is STH A18,*B7[B18].
        let mut data = vec![0_u8; 0x21a40];
        data.get_mut(0x21a20..0x21a22)
            .context("short packet")?
            .copy_from_slice(&0x47a5_u16.to_le_bytes());
        data.get_mut(0x21a3c..0x21a40)
            .context("short packet")?
            .copy_from_slice(&0xe02b_0000_u32.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_1a20,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 7, base)?;
        cpu.regs.write(true, 18, 2)?;
        cpu.regs.write(false, 18, 0x1122_3344)?;
        cpu.memory.store(base + 2, 8, u64::MAX)?;
        cpu.issue()?;
        assert_eq!(cpu.memory.load(base + 4, 2)?, 0x3344, "STH A18,*B7[B18]");
        assert_eq!(cpu.memory.load(base + 2, 2)?, 0xffff, "STH low neighbor");
        assert_eq!(cpu.memory.load(base + 6, 2)?, 0xffff, "STH high neighbor");
        assert_eq!(cpu.regs.read(true, 7)?, base, "Dind changed B7");
        assert_eq!(cpu.regs.read(true, 18)?, 2, "Dind changed B18");
        assert_eq!(cpu.regs.read(false, 18)?, 0x1122_3344, "Dind changed A18");

        // 0x775c with RS=0, DSZ=1 is LDB *A6[A3],B5.
        let mut data = vec![0_u8; 0xe560];
        data.get_mut(0xe540..0xe542)
            .context("short packet")?
            .copy_from_slice(&0x775c_u16.to_le_bytes());
        data.get_mut(0xe55c..0xe560)
            .context("short packet")?
            .copy_from_slice(&0xede1_08e8_u32.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_e540,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 6, base)?;
        cpu.regs.write(false, 3, 3)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.memory.store(base + 3, 1, 0x81)?;
        cpu.issue()?;
        cpu.clock += 5;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(true, 5)?, 0xffff_ff81, "LDB *A6[A3],B5");
        assert_eq!(cpu.regs.read(false, 6)?, base, "Dind changed A6");
        assert_eq!(cpu.regs.read(false, 3)?, 3, "Dind changed A3");
        Ok(())
    }

    #[test]
    fn compact_dinddw_0x84cd_loads_pairs_and_scales_offsets()
    -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure C-11: 0x84cd with DSZ 4..7 and sz=0 is
        // LDDW *B5[B4],A5:A4. Aligned offsets scale by eight; na=1
        // (0x84dd) uses an unscaled byte offset and accepts any alignment.
        let base = BASE + 64;
        for dsz in 4..=7 {
            let mut cpu = packet(0x84cd, 0xe020_0000 | (dsz << 16))?;
            cpu.regs.write(true, 5, base)?;
            cpu.regs.write(true, 4, 1)?;
            cpu.regs.write(false, 4, 0xdead_beef)?;
            cpu.regs.write(false, 5, 0xcafe_f00d)?;
            cpu.memory.store(base + 8, 8, 0x1122_3344_5566_7788)?;
            cpu.issue()?;
            cpu.clock += 5;
            cpu.retire()?;
            assert_eq!(cpu.regs.read(false, 4)?, 0x5566_7788, "dsz {dsz} low word");
            assert_eq!(cpu.regs.read(false, 5)?, 0x1122_3344, "dsz {dsz} high word");
            assert_eq!(cpu.regs.read(true, 5)?, base, "dsz {dsz} changed B5");
            assert_eq!(cpu.regs.read(true, 4)?, 1, "dsz {dsz} changed B4");

            let mut cpu = packet(0x84dd, 0xe020_0000 | (dsz << 16))?;
            cpu.regs.write(true, 5, base)?;
            cpu.regs.write(true, 4, 1)?;
            cpu.memory.store(base + 1, 8, 0x1122_3344_5566_7788)?;
            cpu.issue()?;
            cpu.clock += 5;
            cpu.retire()?;
            assert_eq!(
                cpu.regs.read(false, 4)?,
                0x5566_7788,
                "dsz {dsz} nonaligned low word"
            );
            assert_eq!(
                cpu.regs.read(false, 5)?,
                0x1122_3344,
                "dsz {dsz} nonaligned high word"
            );
        }
        let mut cpu = packet(0x84c5, 0xe024_0000)?;
        cpu.regs.write(true, 5, base)?;
        cpu.regs.write(true, 4, 1)?;
        cpu.regs.write(false, 4, 0x5566_7788)?;
        cpu.regs.write(false, 5, 0x1122_3344)?;
        cpu.issue()?;
        assert_eq!(
            cpu.memory.load(base + 8, 8)?,
            0x1122_3344_5566_7788,
            "DindDW store"
        );
        let mut cpu = packet(0x84cd, 0xe02c_0000)?;
        cpu.regs.write(true, 5, base)?;
        cpu.regs.write(true, 20, 1)?;
        cpu.memory.store(base + 8, 8, 0x1122_3344_5566_7788)?;
        cpu.issue()?;
        cpu.clock += 5;
        cpu.retire()?;
        assert_eq!(cpu.regs.read(false, 20)?, 0x5566_7788, "RS low word");
        assert_eq!(cpu.regs.read(false, 21)?, 0x1122_3344, "RS high word");
        let mut cpu = packet(0x84cd, 0xe024_0000)?;
        let misaligned = BASE + 65;
        cpu.regs.write(true, 5, misaligned)?;
        cpu.regs.write(true, 4, 0)?;
        cpu.memory.store(misaligned, 8, 0x1122_3344_5566_7788)?;
        assert!(cpu.issue().is_err(), "accepted misaligned DindDW");
        Ok(())
    }

    #[test]
    fn compact_dind_secondary_dsz4_to7_selects_sizes() -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure C-10 and Table 3-15: 0x86cd has sz=1 and
        // selects the secondary size from DSZ 4..7.
        let base = BASE + 64;
        for (dsz, width, scale, base_offset, index, raw, expected) in [
            (
                4_u32,
                4_usize,
                4_u32,
                0_u32,
                2_u32,
                0x8081_8283_u32,
                0x8081_8283_u32,
            ),
            (5, 1, 1, 0, 3, 0x81, 0xffff_ff81),
            (6, 4, 4, 1, 0, 0x8081_8283, 0x8081_8283),
            (7, 2, 2, 0, 2, 0x8081, 0xffff_8081),
        ] {
            let address = base + base_offset;
            let mut cpu = packet(0x86cd, 0xe020_0000 | (dsz << 16))?;
            cpu.regs.write(true, 5, address)?;
            cpu.regs.write(true, 4, index)?;
            cpu.regs.write(false, 4, 0xdead_beef)?;
            cpu.memory
                .store(address + index * scale, width, u64::from(raw))?;
            cpu.issue()?;
            cpu.clock += 5;
            cpu.retire()?;
            assert_eq!(
                cpu.regs.read(false, 4)?,
                expected,
                "dsz {dsz} secondary load"
            );
            assert_eq!(cpu.regs.read(true, 5)?, address, "dsz {dsz} changed B5");
        }
        Ok(())
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "table-driven observed Dind opcode coverage"
    )]
    fn compact_dind_observed_opcodes_dispatch_through_fetch()
    -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figures C-10 and C-11. Each opcode previously had an
        // exact handler. The generic Dind/DindDW decoder must preserve
        // the observed register, side, size and alignment behavior.
        let base = BASE + 8;
        for (op, header) in [
            (0xd675_u32, 0xe020_0000_u32),
            (0x84cd, 0xe020_0000),
            (0x94cd, 0xe020_0000),
            (0xb60d, 0xe020_0000),
            (0xb65d, 0xe020_0000),
            (0xd60d, 0xe020_0000),
            (0x970d, 0xe020_0000),
            (0x954d, 0xe022_0000),
            (0x956d, 0xe022_0000),
            (0x86dc, 0xe022_0000),
            (0x96cd, 0xe022_0000),
            (0x96dd, 0xe022_0000),
            (0x6554, 0xe024_0000),
            (0xa5bc, 0xe020_0000),
        ] {
            let mut cpu = packet(op, header)?;
            match op {
                0xd675 => {
                    cpu.regs.write(true, 4, base)?;
                    cpu.regs.write(true, 6, 1)?;
                    cpu.regs.write(true, 7, 0x1122_3344)?;
                    cpu.memory.store(base + 1, 1, 0)?;
                    cpu.issue()?;
                    assert_eq!(cpu.memory.load(base + 1, 1)?, 0x44, "0xd675 STB");
                    assert_eq!(cpu.memory.load(base, 1)?, 0, "0xd675 low neighbor");
                    assert_eq!(cpu.memory.load(base + 2, 1)?, 0, "0xd675 high neighbor");
                    assert_eq!(cpu.regs.read(true, 4)?, base, "0xd675 changed B4");
                    assert_eq!(cpu.regs.read(true, 6)?, 1, "0xd675 changed B6");
                    assert_eq!(cpu.regs.read(true, 7)?, 0x1122_3344, "0xd675 changed B7");
                }
                0x84cd => {
                    cpu.regs.write(true, 5, base)?;
                    cpu.regs.write(true, 4, 1)?;
                    cpu.regs.write(false, 4, 0xdead_beef)?;
                    cpu.memory.store(base + 4, 4, 0x1234_5678)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(false, 4)?, 0x1234_5678, "0x84cd LDW");
                    assert_eq!(cpu.regs.read(true, 5)?, base, "0x84cd changed B5");
                    assert_eq!(cpu.regs.read(true, 4)?, 1, "0x84cd changed B4");
                }
                0x94cd => {
                    cpu.regs.write(true, 5, base)?;
                    cpu.regs.write(true, 4, 1)?;
                    cpu.memory.store(base + 4, 4, 0x1234_5678)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 4)?, 0x1234_5678, "0x94cd LDW");
                    assert_eq!(cpu.regs.read(true, 5)?, base, "0x94cd changed B5");
                }
                0xb60d => {
                    cpu.regs.write(true, 4, base)?;
                    cpu.regs.write(true, 5, 1)?;
                    cpu.regs.write(true, 0, 0xdead_beef)?;
                    cpu.memory.store(base + 1, 1, 0xab)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 0)?, 0xab, "0xb60d LDBU");
                    assert_eq!(cpu.regs.read(true, 4)?, base, "0xb60d changed B4");
                    assert_eq!(cpu.regs.read(true, 5)?, 1, "0xb60d changed B5");
                }
                0xb65d => {
                    cpu.regs.write(true, 4, base)?;
                    cpu.regs.write(true, 5, 1)?;
                    cpu.memory.store(base + 1, 1, 0xcd)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 5)?, 0xcd, "0xb65d LDBU");
                    assert_eq!(cpu.regs.read(true, 4)?, base, "0xb65d changed B4");
                }
                0xd60d => {
                    cpu.regs.write(true, 4, base)?;
                    cpu.regs.write(true, 6, 1)?;
                    cpu.regs.write(true, 0, 0xdead_beef)?;
                    cpu.memory.store(base + 1, 1, 0xef)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 0)?, 0xef, "0xd60d LDBU");
                    assert_eq!(cpu.regs.read(true, 4)?, base, "0xd60d changed B4");
                    assert_eq!(cpu.regs.read(true, 6)?, 1, "0xd60d changed B6");
                }
                0x970d => {
                    cpu.regs.write(true, 6, base)?;
                    cpu.regs.write(true, 4, 1)?;
                    cpu.regs.write(true, 0, 0xdead_beef)?;
                    cpu.memory.store(base + 1, 1, 0x12)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 0)?, 0x12, "0x970d LDBU");
                    assert_eq!(cpu.regs.read(true, 6)?, base, "0x970d changed B6");
                    assert_eq!(cpu.regs.read(true, 4)?, 1, "0x970d changed B4");
                }
                0x954d => {
                    cpu.regs.write(true, 6, base)?;
                    cpu.regs.write(true, 4, 1)?;
                    cpu.memory.store(base + 4, 4, 0x1234_5678)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 4)?, 0x1234_5678, "0x954d LDW");
                    assert_eq!(cpu.regs.read(true, 6)?, base, "0x954d changed B6");
                }
                0x956d => {
                    cpu.regs.write(true, 6, base)?;
                    cpu.regs.write(true, 4, 1)?;
                    cpu.memory.store(base + 4, 4, 0x1234_5678)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 6)?, 0x1234_5678, "0x956d LDW");
                    assert_eq!(cpu.regs.read(true, 4)?, 1, "0x956d changed B4");
                }
                0x86dc => {
                    cpu.regs.write(false, 5, base)?;
                    cpu.regs.write(false, 4, 1)?;
                    cpu.memory.store(base + 2, 2, 0x8081)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(false, 5)?, 0x8081, "0x86dc LDHU");
                    assert_eq!(cpu.regs.read(false, 4)?, 1, "0x86dc changed A4");
                }
                0x96cd => {
                    cpu.regs.write(true, 5, base)?;
                    cpu.regs.write(true, 4, 1)?;
                    cpu.memory.store(base + 2, 2, 0x8081)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 4)?, 0x8081, "0x96cd LDHU");
                    assert_eq!(cpu.regs.read(true, 5)?, base, "0x96cd changed B5");
                }
                0x96dd => {
                    cpu.regs.write(true, 5, base)?;
                    cpu.regs.write(true, 4, 1)?;
                    cpu.memory.store(base + 2, 2, 0x8081)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(true, 5)?, 0x8081, "0x96dd LDHU");
                    assert_eq!(cpu.regs.read(true, 4)?, 1, "0x96dd changed B4");
                }
                0x6554 => {
                    cpu.regs.write(false, 6, base)?;
                    cpu.regs.write(false, 3, 1)?;
                    cpu.regs.write(false, 4, 0x5566_7788)?;
                    cpu.regs.write(false, 5, 0x1122_3344)?;
                    cpu.issue()?;
                    assert_eq!(
                        cpu.memory.load(base + 1, 8)?,
                        0x1122_3344_5566_7788,
                        "0x6554 STNDW"
                    );
                    assert_eq!(cpu.regs.read(false, 6)?, base, "0x6554 changed A6");
                    assert_eq!(cpu.regs.read(false, 3)?, 1, "0x6554 changed A3");
                }
                0xa5bc => {
                    cpu.regs.write(false, 7, base)?;
                    cpu.regs.write(false, 5, 1)?;
                    cpu.regs.write(false, 3, 0xdead_beef)?;
                    cpu.memory.store(base + 4, 4, 0x1234_5678)?;
                    cpu.issue()?;
                    cpu.clock += 5;
                    cpu.retire()?;
                    assert_eq!(cpu.regs.read(false, 3)?, 0x1234_5678, "0xa5bc LDW");
                    assert_eq!(cpu.regs.read(false, 7)?, base, "0xa5bc changed A7");
                    assert_eq!(cpu.regs.read(false, 5)?, 1, "0xa5bc changed A5");
                }
                _ => return Err(format!("unexpected observed Dind opcode {op:#06x}").into()),
            }
            assert_eq!(cpu.pc, BASE + 2, "op {op:#06x} PC");
            assert_eq!(cpu.progress.compact, 1, "op {op:#06x} compact count");
        }
        Ok(())
    }

    #[test]
    fn compact_sx5_and_sx2op_apply_rs() -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figures F-29 and F-30. RS extends both 3-bit
        // register fields of Sx2op and the Sx5 destination. The Sx5
        // constant uses both high bits so a truncated immediate fails.
        let ucst5 = 24_u32;
        let sx5 = ((ucst5 & 7) << 13) | (((ucst5 >> 3) & 3) << 11) | 0x400 | (4_u32 << 7) | 0x2e;
        let mut cpu = packet(sx5, 0xe028_0000)?;
        cpu.regs.write(false, 20, 10)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 20)?, 34, "Sx5 ADDK A20,24,A20");
        assert_eq!(cpu.regs.read(false, 4)?, 0xdead_beef, "Sx5 clobbered A4");

        let sx2op = (4_u32 << 13) | (3_u32 << 7) | 0x2e;
        let mut cpu = packet(sx2op, 0xe028_0000)?;
        cpu.regs.write(false, 20, 10)?;
        cpu.regs.write(false, 19, 7)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 20)?, 17, "Sx2op ADD A20,A19,A20");
        assert_eq!(cpu.regs.read(false, 4)?, 0xdead_beef, "Sx2op clobbered A4");

        let sx2op_sub = (4_u32 << 13) | 0x1000 | 0x800 | (3_u32 << 7) | 0x2e;
        let mut cpu = packet(sx2op_sub, 0xe028_0000)?;
        cpu.regs.write(false, 20, 10)?;
        cpu.regs.write(true, 19, 7)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 20)?, 3, "Sx2op SUB A20,B19,A20");
        Ok(())
    }

    #[test]
    fn compact_dstar_task4_mvk_at_0x1180da90() -> Result<(), Box<dyn std::error::Error>> {
        // Actual V1.03 packet at 0x1180_da80 with header 0xe200_0200
        // (layout word 4 compact). 0x3af7 is MVK.D2 1,B5.
        let mut data = vec![0_u8; 0xdaa0];
        let base = 0xda80;
        data.get_mut(base + 16..base + 20)
            .context("short packet")?
            .copy_from_slice(&0x1b77_3af7_u32.to_le_bytes());
        data.get_mut(base + 28..base + 32)
            .context("short packet")?
            .copy_from_slice(&0xe200_0200_u32.to_le_bytes());
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_da90,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 21, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 5)?, 1, "MVK.D2 1,B5");
        assert_eq!(cpu.regs.read(true, 21)?, 0xcafe_f00d, "MVK clobbered B21");
        assert_eq!(cpu.pc, 0x1180_da92, "MVK PC");
        assert_eq!(cpu.progress.compact, 1, "compact count");

        // 0x1b77 is MVK.D2 0,B6.
        let mut cpu = packet(0x1b77, 0xe020_0000)?;
        cpu.regs.write(true, 6, 0xdead_beef)?;
        cpu.regs.write(true, 22, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 6)?, 0, "MVK.D2 0,B6");
        assert_eq!(cpu.regs.read(true, 22)?, 0xcafe_f00d, "MVK clobbered B22");
        Ok(())
    }

    #[test]
    fn compact_mvk_d_0x18f6_and_0x18f7_rs_select_high_registers()
    -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure G-4: 0x18f6 is MVK.D1 0,A17 and 0x18f7 is
        // MVK.D2 0,B17 when RS=1. MVK ignores DSZ, BR and SAT.
        for (op, bank, other_bank) in [(0x18f6_u32, false, true), (0x18f7, true, false)] {
            let mut cpu = packet(op, 0xe028_0000)?;
            cpu.regs.write(bank, 17, 0xdead_beef)?;
            cpu.regs.write(bank, 1, 0xcafe_f00d)?;
            cpu.regs.write(other_bank, 17, 0x1234_5678)?;
            cpu.regs.write(!bank, 1, 0x8765_4321)?;
            cpu.regs.csr = 0;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(bank, 17)?,
                0,
                "op {op:#06x} did not clear the high register"
            );
            assert_eq!(
                cpu.regs.read(bank, 1)?,
                0xcafe_f00d,
                "op {op:#06x} clobbered the low register"
            );
            assert_eq!(
                cpu.regs.read(other_bank, 17)?,
                0x1234_5678,
                "op {op:#06x} clobbered the opposite high register"
            );
            assert_eq!(
                cpu.regs.read(!bank, 1)?,
                0x8765_4321,
                "op {op:#06x} clobbered the opposite low register"
            );
            assert_eq!(cpu.clock, 1, "op {op:#06x} latency");
            assert_eq!(cpu.wait, 0, "op {op:#06x} wait");
            assert_eq!(cpu.progress.compact, 1, "op {op:#06x} compact count");
            assert!(cpu.loads.is_empty(), "op {op:#06x} queued a load");
            assert_eq!(cpu.regs.csr & CSR_SAT, 0, "op {op:#06x} set CSR.SAT");
        }
        Ok(())
    }

    #[test]
    fn compact_mvk_d_rs_zero_selects_low_bank_and_rejects_reserved_unit()
    -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure G-4: RS=0 selects A1/B1, while RS=1 selects
        // A17/B17. Unit 11 is reserved.
        for (op, bank) in [(0x18f6_u32, false), (0x18f7, true)] {
            let mut cpu = packet(op, 0xe020_0000)?;
            cpu.regs.write(bank, 1, 0xdead_beef)?;
            cpu.regs.write(bank, 17, 0xcafe_f00d)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(bank, 1)?, 0, "{op:#06x} RS=0 low bank");
            assert_eq!(
                cpu.regs.read(bank, 17)?,
                0xcafe_f00d,
                "{op:#06x} RS=0 high bank"
            );
            assert_eq!(cpu.progress.compact, 1, "{op:#06x} RS=0 compact count");
        }
        for (op, bank) in [(0x18fe_u32, false), (0x18ff, true)] {
            for header in [0xe020_0000_u32, 0xe028_0000_u32] {
                let mut cpu = packet(op, header)?;
                cpu.regs.write(bank, 1, 0xdead_beef)?;
                let error = cpu.issue().err().context("accepted reserved G-4 unit")?;
                assert!(
                    error
                        .root_cause()
                        .to_string()
                        .contains("unsupported compact G-4 unit"),
                    "unexpected G-4 unit error for {op:#06x} header {header:#010x}: {error:#}"
                );
                assert_eq!(cpu.regs.read(bank, 1)?, 0xdead_beef, "{op:#06x} wrote");
                assert_eq!(cpu.progress.compact, 0, "{op:#06x} counted");
            }
        }
        Ok(())
    }

    #[test]
    fn compact_g4_lsdx1_honors_rs() -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure G-4: op 001 is MVK 1, op 101 is ADD 1 and
        // op 111 is XOR 1. RS extends the 3-bit src/dst field.
        let mut cpu = packet(0x38e6, 0xe028_0000)?;
        cpu.regs.write(false, 17, 0xdead_beef)?;
        cpu.regs.write(false, 1, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 17)?, 1, "MVK.L1 1,A17");
        assert_eq!(cpu.regs.read(false, 1)?, 0xcafe_f00d, "MVK clobbered A1");

        let mut cpu = packet(0xb96f, 0xe028_0000)?;
        cpu.regs.write(true, 18, 0x1111_2222)?;
        cpu.regs.write(true, 2, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 18)?, 0x1111_2223, "ADD.S2 B18,1,B18");
        assert_eq!(cpu.regs.read(true, 2)?, 0xdead_beef, "ADD clobbered B2");

        let mut cpu = packet(0xf9e6, 0xe028_0000)?;
        cpu.regs.write(false, 19, 0x1111_2222)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 19)?, 0x1111_2223, "XOR.L1 A19,1,A19");
        assert_eq!(cpu.regs.read(false, 3)?, 0xdead_beef, "XOR clobbered A3");
        Ok(())
    }

    #[test]
    fn compact_high_register_forms_accept_generic_rs_forms()
    -> Result<(), Box<dyn std::error::Error>> {
        // L3i, MVK.S/L, Dx2op, Dx5 and S2ext all extend their 3-bit
        // register fields with RS (SPRUFE8B Figures D-5, D-8, F-24,
        // C-17, C-18 and F-28).
        let mut cpu = packet(0x4400, 0xe028_0000)?;
        cpu.regs.write(false, 16, 5)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 16)?, 7, "L3i ADD A16,2,A16");

        let mut cpu = packet(0x4092, 0xe028_0000)?;
        cpu.regs.write(false, 17, 0xdead_beef)?;
        cpu.regs.write(false, 1, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 17)?, 2, "MVK.S 2,A17");
        assert_eq!(cpu.regs.read(false, 1)?, 0xcafe_f00d, "MVK.S clobbered A1");

        let mut cpu = packet(0x64a6, 0xe028_0000)?;
        cpu.regs.write(false, 17, 0xdead_beef)?;
        cpu.regs.write(false, 1, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 17)?, 3, "MVK.L 3,A17");
        assert_eq!(cpu.regs.read(false, 1)?, 0xcafe_f00d, "MVK.L clobbered A1");

        let mut cpu = packet(0x81b6, 0xe028_0000)?;
        cpu.regs.write(false, 20, 5)?;
        cpu.regs.write(false, 19, 7)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 20)?, 12, "Dx2op ADD A20,A19,A20");

        let mut cpu = packet(0x4636, 0xe028_0000)?;
        cpu.regs.write(true, 15, 0x1000)?;
        cpu.regs.write(false, 20, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 20)?, 0x1008, "Dx5 ADDAW B15,2,A20");
        assert_eq!(cpu.regs.read(true, 15)?, 0x1000, "Dx5 changed B15");

        let mut cpu = packet(0x82e2, 0xe028_0000)?;
        cpu.regs.write(false, 21, 0x0000_8081)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 20)?, 0xffff_8081, "S2ext A21,A20");
        assert_eq!(cpu.regs.read(false, 5)?, 0xdead_beef, "S2ext clobbered A5");
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn firmware_packet_at_0x1180d6c0_clears_a16_and_a17() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_d6c0,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 16, 0x1111_1111)?;
        cpu.regs.write(false, 17, 0x2222_2222)?;
        cpu.regs.write(false, 1, 0x3333_3333)?;
        cpu.regs.write(true, 17, 0x4444_4444)?;
        cpu.regs.write(true, 16, 0x5555_5555)?;
        cpu.regs.write(false, 3, 0x6666_6666)?;
        cpu.regs.write(true, 31, 0x7777_7777)?;
        cpu.regs.csr = 0;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 16)?, 0, "packet did not clear A16");
        assert_eq!(cpu.regs.read(false, 17)?, 0, "packet did not clear A17");
        assert_eq!(cpu.regs.read(false, 3)?, 0x2c4, "packet did not load A3");
        assert_eq!(cpu.regs.read(true, 31)?, 20, "packet did not load B31");
        assert_eq!(cpu.regs.read(false, 1)?, 0x3333_3333, "packet clobbered A1");
        assert_eq!(
            cpu.regs.read(true, 17)?,
            0x4444_4444,
            "packet clobbered B17"
        );
        assert_eq!(
            cpu.regs.read(true, 16)?,
            0x5555_5555,
            "packet clobbered B16"
        );
        assert_eq!(cpu.pc, 0x1180_d6cc, "packet ended at the wrong PC");
        assert_eq!(cpu.clock, 1, "packet latency");
        assert_eq!(cpu.wait, 0, "packet wait");
        assert_eq!(cpu.progress.compact, 2, "compact count");
        assert_eq!(cpu.progress.wide, 2, "wide count");
        assert!(cpu.loads.is_empty(), "packet queued a load");
        assert!(cpu.memory.changes.is_empty(), "packet wrote memory");
        assert_eq!(cpu.regs.csr & CSR_SAT, 0, "packet set CSR.SAT");
        Ok(())
    }
    const fn lx3c_op(ucst3: u32, dst: u32, src: u32, side: bool) -> u32 {
        (ucst3 << 13) | (dst << 11) | (src << 7) | 0x26 | if side { 1 } else { 0 }
    }

    const fn lx1c_op(op: u32, ucst1: u32, dst: u32, src: u32, side: bool) -> u32 {
        (op << 14)
            | (ucst1 << 13)
            | 0x1000
            | (dst << 11)
            | (src << 7)
            | 0x26
            | if side { 1 } else { 0 }
    }

    fn lx1c_result(op: u32, constant: u32, value: u32) -> u32 {
        let result = match op {
            0 => constant.cast_signed() < value.cast_signed(),
            1 => constant.cast_signed() > value.cast_signed(),
            2 => constant < value,
            _ => constant > value,
        };
        u32::from(result)
    }

    // Previously hardcoded Lx3c encodings (op, side, src, dst, ucst3).
    const LX3C: &[(u32, bool, u32, u32, u32)] = &[
        (0x2026, false, 0, 0, 1),
        (0x2826, false, 0, 1, 1),
        (0x6826, false, 0, 1, 3),
        (0xc227, true, 4, 0, 6),
        (0x2b26, false, 6, 1, 1),
        (0x2b27, true, 6, 1, 1),
        (0x2827, true, 0, 1, 1),
        (0x49a6, false, 3, 1, 2),
        (0x29a6, false, 3, 1, 1),
        (0x4027, true, 0, 0, 2),
        (0x2ba7, true, 7, 1, 1),
        (0x4326, false, 6, 0, 2),
        (0x6ba6, false, 7, 1, 3),
        (0x8326, false, 6, 0, 4),
        (0x01a6, false, 3, 0, 0),
        (0x0226, false, 4, 0, 0),
        (0x2226, false, 4, 0, 1),
        (0x2227, true, 4, 0, 1),
        (0x22a6, false, 5, 0, 1),
        (0x21a6, false, 3, 0, 1),
        (0x41a6, false, 3, 0, 2),
        (0x2326, false, 6, 0, 1),
        (0x2327, true, 6, 0, 1),
        (0x4327, true, 6, 0, 2),
        (0x6327, true, 6, 0, 3),
        (0x22a7, true, 5, 0, 1),
        (0x61a6, false, 3, 0, 3),
        (0x23a7, true, 7, 0, 1),
        (0xa227, true, 4, 0, 5),
        (0x62a7, true, 5, 0, 3),
        (0x42a7, true, 5, 0, 2),
        (0x2aa7, true, 5, 1, 1),
        (0x2a27, true, 4, 1, 1),
        (0xeb27, true, 6, 1, 7),
        (0x8327, true, 6, 0, 4),
        (0x4227, true, 4, 0, 2),
        (0xe227, true, 4, 0, 7),
    ];

    // Previously hardcoded Lx1c encodings (op, kind, ucst1, side, src, dst).
    const LX1C: &[(u32, u32, u32, bool, u32, u32)] = &[
        (0x5226, 1, 0, false, 4, 0),
        (0x52a7, 1, 0, true, 5, 0),
        (0xbba7, 2, 1, true, 7, 1),
        (0xb2a6, 2, 1, false, 5, 0),
        (0x11a6, 0, 0, false, 3, 0),
        (0x1226, 0, 0, false, 4, 0),
        (0x1227, 0, 0, true, 4, 0),
        (0x52a6, 1, 0, false, 5, 0),
    ];

    #[test]
    fn compact_lx3c_compares_register_with_constant_across_fields()
    -> Result<(), Box<dyn std::error::Error>> {
        for ucst3 in 0..8_u32 {
            for dst_bit in 0..2_u32 {
                for src in 0..8_u32 {
                    for side in [false, true] {
                        for rs in [0_u32, 0x8_0000] {
                            let op = lx3c_op(ucst3, dst_bit, src, side);
                            let header = 0xe020_0000 | rs;
                            let offset = (rs >> 15) & 16;
                            let dst = dst_bit + offset;
                            let src_reg = src + offset;
                            let neighbor = offset + 8;
                            for (value, expected) in [(ucst3, 1_u32), (ucst3 ^ 1, 0_u32)] {
                                let mut cpu = packet(op, header)?;
                                cpu.regs.csr = 0;
                                cpu.regs.write(side, dst, 0xdead_beef)?;
                                cpu.regs.write(side, src_reg, value)?;
                                cpu.regs.write(side, neighbor, 0x1234_5678)?;
                                cpu.regs.write(!side, dst, 0xcafe_f00d)?;
                                if src_reg != dst {
                                    cpu.regs.write(!side, src_reg, 0x8765_4321)?;
                                }
                                cpu.issue()?;
                                assert_eq!(
                                    cpu.regs.read(side, dst)?,
                                    expected,
                                    "op {op:#06x} header {header:#010x} value {value:#x}"
                                );
                                assert_eq!(
                                    cpu.regs.read(!side, dst)?,
                                    0xcafe_f00d,
                                    "op {op:#06x} wrote the opposite side"
                                );
                                assert_eq!(
                                    cpu.regs.read(side, neighbor)?,
                                    0x1234_5678,
                                    "op {op:#06x} clobbered neighbor"
                                );
                                let opposite_src = if dst == src_reg {
                                    0xcafe_f00d
                                } else {
                                    0x8765_4321
                                };
                                assert_eq!(
                                    cpu.regs.read(!side, src_reg)?,
                                    opposite_src,
                                    "op {op:#06x} clobbered opposite source"
                                );
                                let source_after = if dst == src_reg { expected } else { value };
                                assert_eq!(
                                    cpu.regs.read(side, src_reg)?,
                                    source_after,
                                    "op {op:#06x} source changed"
                                );
                                assert_eq!(cpu.pc, BASE + 2, "op {op:#06x} PC");
                                assert_eq!(cpu.progress.compact, 1, "op {op:#06x} compact count");
                                assert_eq!(cpu.clock, 1, "op {op:#06x} latency");
                                assert_eq!(cpu.wait, 0, "op {op:#06x} wait");
                                assert!(cpu.loads.is_empty(), "op {op:#06x} queued a load");
                                assert!(cpu.memory.changes.is_empty(), "op {op:#06x} wrote memory");
                                assert_eq!(cpu.regs.csr & CSR_SAT, 0, "op {op:#06x} set CSR.SAT");
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_lx1c_compares_register_with_bit_constant_across_fields()
    -> Result<(), Box<dyn std::error::Error>> {
        for op in 0..4_u32 {
            for ucst1 in 0..2_u32 {
                for dst_bit in 0..2_u32 {
                    for src in 0..8_u32 {
                        for side in [false, true] {
                            for rs in [0_u32, 0x8_0000] {
                                let bits = lx1c_op(op, ucst1, dst_bit, src, side);
                                let header = 0xe020_0000 | rs;
                                let offset = (rs >> 15) & 16;
                                let dst = dst_bit + offset;
                                let src_reg = src + offset;
                                let neighbor = offset + 8;
                                for value in [0_u32, 1, 2, u32::MAX, 0x8000_0000, 0x7fff_ffff] {
                                    let expected = lx1c_result(op, ucst1, value);
                                    let mut cpu = packet(bits, header)?;
                                    cpu.regs.csr = 0;
                                    cpu.regs.write(side, dst, 0xdead_beef)?;
                                    cpu.regs.write(side, src_reg, value)?;
                                    cpu.regs.write(side, neighbor, 0x1234_5678)?;
                                    cpu.regs.write(!side, dst, 0xcafe_f00d)?;
                                    if src_reg != dst {
                                        cpu.regs.write(!side, src_reg, 0x8765_4321)?;
                                    }
                                    cpu.issue()?;
                                    assert_eq!(
                                        cpu.regs.read(side, dst)?,
                                        expected,
                                        "op {bits:#06x} header {header:#010x} value {value:#x}"
                                    );
                                    assert_eq!(
                                        cpu.regs.read(!side, dst)?,
                                        0xcafe_f00d,
                                        "op {bits:#06x} wrote the opposite side"
                                    );
                                    assert_eq!(
                                        cpu.regs.read(side, neighbor)?,
                                        0x1234_5678,
                                        "op {bits:#06x} clobbered neighbor"
                                    );
                                    let opposite_src = if dst == src_reg {
                                        0xcafe_f00d
                                    } else {
                                        0x8765_4321
                                    };
                                    assert_eq!(
                                        cpu.regs.read(!side, src_reg)?,
                                        opposite_src,
                                        "op {bits:#06x} clobbered opposite source"
                                    );
                                    let source_after =
                                        if dst == src_reg { expected } else { value };
                                    assert_eq!(
                                        cpu.regs.read(side, src_reg)?,
                                        source_after,
                                        "op {bits:#06x} source changed"
                                    );
                                    assert_eq!(cpu.pc, BASE + 2, "op {bits:#06x} PC");
                                    assert_eq!(
                                        cpu.progress.compact, 1,
                                        "op {bits:#06x} compact count"
                                    );
                                    assert_eq!(cpu.clock, 1, "op {bits:#06x} latency");
                                    assert_eq!(cpu.wait, 0, "op {bits:#06x} wait");
                                    assert!(cpu.loads.is_empty(), "op {bits:#06x} queued a load");
                                    assert!(
                                        cpu.memory.changes.is_empty(),
                                        "op {bits:#06x} wrote memory"
                                    );
                                    assert_eq!(
                                        cpu.regs.csr & CSR_SAT,
                                        0,
                                        "op {bits:#06x} set CSR.SAT"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_lx_forms_honor_actual_header_and_parallel_bits()
    -> Result<(), Box<dyn std::error::Error>> {
        // Actual V1.03 packet at 0x1180_0360 with header 0xe820_1003:
        // word0 compact 0x23a6 CMPEQ A7,1,A0 parallel with 0x0c27
        // MVK.L 8,B0. Word1 is a wide NOP that ends the execute packet.
        for (a7, expected_a0) in [(1_u32, 1_u32), (0, 0), (2, 0)] {
            let mut data = vec![0_u8; 32];
            data.get_mut(..4)
                .context("short packet")?
                .copy_from_slice(&0x0c27_23a6_u32.to_le_bytes());
            data.get_mut(28..32)
                .context("short packet")?
                .copy_from_slice(&0xe820_1003_u32.to_le_bytes());
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 7, a7)?;
            cpu.regs.write(false, 0, 0xdead_beef)?;
            cpu.regs.write(true, 0, 0xcafe_f00d)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 0)?, expected_a0, "A7 {a7} -> A0");
            assert_eq!(cpu.regs.read(true, 0)?, 8, "parallel MVK.L 8,B0");
            assert_eq!(cpu.pc, BASE + 8, "packet end");
            assert_eq!(cpu.progress.compact, 2, "compact count");
            assert_eq!(cpu.progress.wide, 1, "wide count");
            assert_eq!(cpu.clock, 1, "packet latency");
            assert_eq!(cpu.wait, 0, "packet wait");
            assert!(cpu.loads.is_empty(), "packet queued a load");
            assert!(cpu.memory.changes.is_empty(), "packet wrote memory");
        }
        // Parallel p-bit P0 keeps both word0 compact operations in one
        // packet; clearing P0 makes them separate execute packets.
        for (pbits, expected_pc, expected_compact, expected_b0) in [
            (1_u32, BASE + 4, 2_u32, 8_u32),
            (0, BASE + 2, 1, 0xdead_beef),
        ] {
            let mut data = vec![0_u8; 32];
            data.get_mut(..4)
                .context("short packet")?
                .copy_from_slice(&0x0c27_23a6_u32.to_le_bytes());
            data.get_mut(28..32)
                .context("short packet")?
                .copy_from_slice(&(0xe020_0000_u32 | pbits).to_le_bytes());
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 7, 1)?;
            cpu.regs.write(true, 0, 0xdead_beef)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 0)?, 1, "pbits {pbits} A0");
            assert_eq!(cpu.regs.read(true, 0)?, expected_b0, "pbits {pbits} B0");
            assert_eq!(cpu.pc, expected_pc, "pbits {pbits} PC");
            assert_eq!(
                cpu.progress.compact, expected_compact,
                "pbits {pbits} compact count"
            );
            if pbits == 0 {
                cpu.issue()?;
                assert_eq!(cpu.regs.read(true, 0)?, 8, "second packet MVK.L");
                assert_eq!(cpu.pc, BASE + 4, "second packet PC");
            }
        }
        Ok(())
    }

    #[test]
    fn compact_lx_forms_ignore_dsz_br_and_feed_predicates() -> Result<(), Box<dyn std::error::Error>>
    {
        // DSZ and BR do not change Lx3c/Lx1c decoding. RS selects the
        // high bank for both the source and the predicate destination.
        for (op, source, expected) in [(0x23a6_u32, 1_u32, 1_u32), (0x33a6, 2, 1)] {
            for dsz in [0_u32, 2, 4, 6] {
                for br in [0_u32, 1] {
                    for rs in [0_u32, 0x8_0000] {
                        let header = 0xe020_0000 | (dsz << 16) | (br << 15) | rs;
                        let offset = (rs >> 15) & 16;
                        let mut cpu = packet(op, header)?;
                        cpu.regs.write(false, 7 + offset, source)?;
                        cpu.regs.write(false, offset, 0xdead_beef)?;
                        cpu.issue()?;
                        assert_eq!(
                            cpu.regs.read(false, offset)?,
                            expected,
                            "op {op:#06x} header {header:#010x}"
                        );
                    }
                }
            }
        }
        // The predicate result feeds the next compact instruction.
        for (a7, expected_b4) in [(1_u32, 0xdead_beef), (0, 1)] {
            let mut data = vec![0_u8; 32];
            data.get_mut(..4)
                .context("short packet")?
                .copy_from_slice(&0x6a67_23a6_u32.to_le_bytes());
            data.get_mut(28..32)
                .context("short packet")?
                .copy_from_slice(&0xe020_0000_u32.to_le_bytes());
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 7, a7)?;
            cpu.regs.write(true, 4, 0xdead_beef)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 0)?, u32::from(a7 == 1), "predicate A0");
            assert_eq!(cpu.pc, BASE + 2, "predicate first PC");
            cpu.issue()?;
            assert_eq!(cpu.regs.read(true, 4)?, expected_b4, "predicate B4");
            assert_eq!(cpu.pc, BASE + 4, "predicate second PC");
        }
        Ok(())
    }

    #[test]
    fn compact_lx_forms_preserve_observed_encodings() -> Result<(), Box<dyn std::error::Error>> {
        for &(op, side, src, dst, ucst3) in LX3C {
            for rs in [0_u32, 0x8_0000] {
                let header = 0xe020_0000 | rs;
                let offset = (rs >> 15) & 16;
                let dst = dst + offset;
                let src = src + offset;
                for (value, expected) in [(ucst3, 1_u32), (ucst3 ^ 1, 0_u32)] {
                    let mut cpu = packet(op, header)?;
                    cpu.regs.write(side, dst, 0xdead_beef)?;
                    cpu.regs.write(side, src, value)?;
                    cpu.issue()?;
                    assert_eq!(
                        cpu.regs.read(side, dst)?,
                        expected,
                        "Lx3c {op:#06x} rs {rs:#x} value {value:#x}"
                    );
                }
            }
        }
        for &(op, kind, ucst1, side, src, dst) in LX1C {
            for rs in [0_u32, 0x8_0000] {
                let header = 0xe020_0000 | rs;
                let offset = (rs >> 15) & 16;
                let dst = dst + offset;
                let src = src + offset;
                for value in [0_u32, 1, 2, u32::MAX] {
                    let expected = lx1c_result(kind, ucst1, value);
                    let mut cpu = packet(op, header)?;
                    cpu.regs.write(side, dst, 0xdead_beef)?;
                    cpu.regs.write(side, src, value)?;
                    cpu.issue()?;
                    assert_eq!(
                        cpu.regs.read(side, dst)?,
                        expected,
                        "Lx1c {op:#06x} rs {rs:#x} value {value:#x}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_lx_forms_keep_neighbors_and_reject_malformed()
    -> Result<(), Box<dyn std::error::Error>> {
        // Neighboring forms: bit 10 set is Lx5 MVK, bit 12 set is Lx1c.
        let mut cpu = packet(0x27a6, 0xe020_0000)?;
        cpu.regs.write(false, 7, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 7)?, 1, "Lx5 MVK.L 1,A7");
        let mut cpu = packet(0x33a6, 0xe020_0000)?;
        cpu.regs.write(false, 7, 2)?;
        cpu.regs.write(false, 0, 0xdead_beef)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 0)?, 1, "Lx1c CMPLT 1,A7,A0");
        // Malformed low bits must stop without writing or counting.
        for op in [0x23a2_u32, 0x33a2] {
            let mut cpu = packet(op, 0xe020_0000)?;
            cpu.regs.write(false, 0, 0xdead_beef)?;
            cpu.regs.write(false, 7, 1)?;
            let error = cpu
                .issue()
                .err()
                .with_context(|| format!("accepted malformed Lx {op:#06x}"))?;
            assert!(
                error
                    .root_cause()
                    .to_string()
                    .contains("unsupported compact"),
                "unexpected malformed Lx error for {op:#06x}: {error:#}"
            );
            assert_eq!(cpu.regs.read(false, 0)?, 0xdead_beef, "{op:#06x} wrote A0");
            assert_eq!(cpu.progress.compact, 0, "{op:#06x} counted an instruction");
        }
        Ok(())
    }
    const fn lsdx1_op(opfield: u32, unit: u32, reg: u32, side: bool) -> u32 {
        (opfield << 13) | 0x1866 | (unit << 3) | (reg << 7) | if side { 1 } else { 0 }
    }

    #[test]
    fn compact_lsdx1_arithmetic_honors_units_sides_and_rs() -> Result<(), Box<dyn std::error::Error>>
    {
        for opfield in [2_u32, 3] {
            for unit in 0..3_u32 {
                for side in [false, true] {
                    for reg in 0..8_u32 {
                        for rs in [0_u32, 0x8_0000] {
                            let op = lsdx1_op(opfield, unit, reg, side);
                            let header = 0xe020_0000 | rs;
                            let offset = (rs >> 15) & 16;
                            let dst = reg + offset;
                            let neighbor = offset + 8;
                            for value in [0_u32, 1, 0x8000_0000, u32::MAX] {
                                let mut cpu = packet(op, header)?;
                                cpu.regs.csr = 0;
                                cpu.regs.write(side, dst, value)?;
                                cpu.regs.write(side, neighbor, 0x1234_5678)?;
                                cpu.regs.write(!side, dst, 0xcafe_f00d)?;
                                if opfield == 2 && unit == 2 {
                                    let error = cpu.issue().err().with_context(|| {
                                        format!(
                                            "accepted reserved Dx1 opfield {op:#06x} header {header:#010x}"
                                        )
                                    })?;
                                    assert!(
                                        error
                                            .root_cause()
                                            .to_string()
                                            .contains("unsupported compact"),
                                        "unexpected Dx1 error for {op:#06x}: {error:#}"
                                    );
                                    assert_eq!(
                                        cpu.regs.read(side, dst)?,
                                        value,
                                        "op {op:#06x} wrote a reserved form"
                                    );
                                    assert_eq!(
                                        cpu.progress.compact, 0,
                                        "op {op:#06x} counted a reserved form"
                                    );
                                    continue;
                                }
                                let expected = if opfield == 2 {
                                    0_u32.wrapping_sub(value)
                                } else {
                                    value.wrapping_sub(1)
                                };
                                cpu.issue()?;
                                assert_eq!(
                                    cpu.regs.read(side, dst)?,
                                    expected,
                                    "op {op:#06x} header {header:#010x} value {value:#x}"
                                );
                                assert_eq!(
                                    cpu.regs.read(!side, dst)?,
                                    0xcafe_f00d,
                                    "op {op:#06x} wrote the opposite side"
                                );
                                assert_eq!(
                                    cpu.regs.read(side, neighbor)?,
                                    0x1234_5678,
                                    "op {op:#06x} clobbered neighbor"
                                );
                                assert_eq!(cpu.pc, BASE + 2, "op {op:#06x} PC");
                                assert_eq!(cpu.progress.compact, 1, "op {op:#06x} compact count");
                                assert_eq!(cpu.clock, 1, "op {op:#06x} latency");
                                assert_eq!(cpu.wait, 0, "op {op:#06x} wait");
                                assert!(cpu.loads.is_empty(), "op {op:#06x} queued a load");
                                assert!(cpu.memory.changes.is_empty(), "op {op:#06x} wrote memory");
                                assert_eq!(cpu.regs.csr & CSR_SAT, 0, "op {op:#06x} set CSR.SAT");
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_lsdx1_preserves_observed_arithmetic_encodings()
    -> Result<(), Box<dyn std::error::Error>> {
        // Observed V1.03 encodings: 0x59e6 is Lx1 SUB 0,A3,A3;
        // 0x7866 is Lx1 ADD -1,A0,A0; 0x7876 and 0x7976 are Dx1
        // SUB A0,1,A0 and SUB A2,1,A2. 0x5876 is reserved Dx1 opfield 010.
        for (op, header, bank, reg, value, expected) in [
            (
                0x59e6_u32,
                0xe020_0000_u32,
                false,
                3_u32,
                5_u32,
                0xffff_fffb_u32,
            ),
            (0x59e6, 0xe028_0000, false, 19, 5, 0xffff_fffb),
            (0x59e7, 0xe020_0000, true, 3, 5, 0xffff_fffb),
            (0x7866, 0xe020_0000, false, 0, 0, u32::MAX),
            (0x7866, 0xe028_0000, false, 16, 0, u32::MAX),
            (0x7876, 0xe020_0000, false, 0, 0, u32::MAX),
            (0x7976, 0xe020_0000, false, 2, 0, u32::MAX),
        ] {
            let mut cpu = packet(op, header)?;
            cpu.regs.write(bank, reg, value)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(bank, reg)?,
                expected,
                "observed {op:#06x} header {header:#010x}"
            );
        }
        let mut cpu = packet(0x5876, 0xe020_0000)?;
        cpu.regs.write(false, 0, 7)?;
        let error = cpu
            .issue()
            .err()
            .context("accepted reserved Dx1 opfield 0x5876")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unsupported compact"),
            "unexpected reserved Dx1 error: {error:#}"
        );
        assert_eq!(cpu.regs.read(false, 0)?, 7, "reserved Dx1 wrote A0");
        Ok(())
    }
}
