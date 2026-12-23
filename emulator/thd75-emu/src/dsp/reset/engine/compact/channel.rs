// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact comparisons and predicated constants in the receive channels.

use super::{Cpu, Op, lx1c, lx3c};
use anyhow::{Context as _, Result, ensure};

impl Cpu {
    pub(super) fn channel_form(&mut self, insn: Op) -> Result<Option<bool>> {
        let op = insn.bits;
        // Lx3c (SPRUFE8B Figure D-9) and Lx1c (Figure D-10) compare a
        // register with a 3-bit or 1-bit unsigned constant. Bit 12
        // selects the form, bit 11 the predicate destination, and RS
        // extends both register fields.
        if lx3c(op) {
            self.lx3c(insn)?;
            return Ok(Some(true));
        }
        if lx1c(op) {
            self.lx1c(insn)?;
            return Ok(Some(true));
        }
        // L2c (SPRUFE8B Figure D-7): AND/OR/XOR/CMPEQ/CMPLT/CMPGT/CMPLTU/CMPGTU.
        if op & 0x40e == 0x408 {
            self.l2c(insn)?;
            return Ok(Some(true));
        }
        // S3i (SPRUFE8B Figure F-23): SHL/SHR by an encoded 5-bit constant.
        // BR=1 decodes S-unit compact opcodes as branches before this point.
        if op & 0x40e == 0x40a {
            ensure!(insn.header & 0x8000 == 0, "S3i shift with BR set");
            self.s3i(insn)?;
            return Ok(Some(true));
        }
        // Ssh5 and S2sh (SPRUFE8B Figures F-25 and F-26). Their bit 3:1
        // pattern does not overlap the branch map, so BR does not affect them.
        if op & 0x40e == 0x402 {
            self.ssh5(insn)?;
            return Ok(Some(true));
        }
        match op {
            // Dx2op (SPRUFE8B Figure C-17) and Sx2op (Figure F-29):
            // ADD/SUB with src1 = dst.
            _ if op & 0x47e == 0x36 || op & 0x47e == 0x2e => self.dx2op(insn)?,
            // ADDAW B15, ucst5, dst (SPRUFE8B Figure C-18, Dx5).
            // RS extends the destination, never B15.
            _ if op & 0x47e == 0x436 => {
                let ucst5 = ((op >> 11) & 3) << 3 | ((op >> 13) & 7);
                let dst = (op >> 7 & 7) | ((insn.header & 0x8_0000) >> 15);
                self.next.write(
                    op & 1 != 0,
                    dst,
                    self.regs.read(true, 15)?.wrapping_add(4 * ucst5),
                )?;
            }
            // G-3 LSDx1c (SPRUFE8B Figure G-3): [cond] MVK unit ucst1, dst.
            // RS extends dst; the predicate always reads A0 or B0.
            _ if op & 0x1c66 == 0x866 => {
                ensure!((op >> 3 & 3) != 3, "unsupported compact G-3 unit");
                if (self.regs.read(op & 0x8000 != 0, 0)? == 0) != (op & 0x4000 != 0) {
                    return Ok(Some(false));
                }
                let rs = (insn.header & 0x8_0000) >> 15;
                self.next
                    .write(op & 1 != 0, (op >> 7 & 7) | rs, op >> 13 & 1)?;
            }
            // S2ext (SPRUFE8B Figure F-28): EXT/EXTU with fixed 16/24 shifts.
            _ if op & 0x47e == 0x62 => {
                let b = op & 1 != 0;
                let rs = (insn.header & 0x8_0000) >> 15;
                let src = (op >> 7 & 7) | rs;
                let dst = (op >> 13 & 7) | rs;
                let value = self.regs.read(b, src)?;
                let result = match op >> 11 & 3 {
                    0 => super::signed(value, 16),
                    1 => super::signed(value, 8),
                    2 => value & 0xffff,
                    _ => value & 0xff,
                };
                self.next.write(b, dst, result)?;
            }
            0x6966 if self.regs.read(false, 0)? == 0 => self.next.write(false, 2, 1)?,
            0x28e6 | 0x286e | 0x28f7 if self.regs.read(false, 0)? != 0 => {
                self.next.write(op & 1 != 0, op >> 7 & 7, 1)?;
            }
            0x09e6 if self.regs.read(false, 0)? != 0 => self.next.write(false, 3, 0)?,
            0x3a76 => self.next.write(false, 4, 1)?,
            0x3a77 => self.next.write(true, 4, 1)?,
            0x88f7 if self.regs.read(true, 0)? != 0 => self.next.write(true, 1, 0)?,
            0xa866 if self.regs.read(true, 0)? != 0 => self.next.write(false, 0, 1)?,
            0x4b76 if self.regs.read(false, 0)? == 0 => self.next.write(false, 6, 0)?,
            0x0867 if self.regs.read(false, 0)? != 0 => self.next.write(true, 0, 0)?,
            0x6966 | 0x28e6 | 0x286e | 0x28f7 | 0x09e6 | 0x88f7 | 0xa866 | 0x4b76 | 0x0867 => {
                return Ok(Some(false));
            }
            // Sx1b BNOP B2,4 (SPRUFE8B Figure F-32).
            0x816f => {
                self.wait = self.wait.max(4);
                self.branch(self.regs.read(true, 2)?)?;
            }
            _ => return Ok(None),
        }
        Ok(Some(true))
    }

    fn lx3c(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let rs = (insn.header & 0x8_0000) >> 15;
        let dst = (op >> 11 & 1) | rs;
        let src = (op >> 7 & 7) | rs;
        let value = self.regs.read(b, src)?;
        self.next.write(b, dst, u32::from(value == op >> 13))
    }

    fn lx1c(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let rs = (insn.header & 0x8_0000) >> 15;
        let dst = (op >> 11 & 1) | rs;
        let src = (op >> 7 & 7) | rs;
        let constant = op >> 13 & 1;
        let value = self.regs.read(b, src)?;
        let result = match op >> 14 & 3 {
            0 => u32::from(constant.cast_signed() < value.cast_signed()),
            1 => u32::from(constant.cast_signed() > value.cast_signed()),
            2 => u32::from(constant < value),
            _ => u32::from(constant > value),
        };
        self.next.write(b, dst, result)
    }

    fn l2c(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let x = op & 0x1000 != 0;
        let rs = (insn.header & 0x8_0000) >> 15;
        let src1 = (op >> 13 & 7) | rs;
        let src2 = (op >> 7 & 7) | rs;
        let dst = (op >> 4 & 1) | rs;
        let left = self.regs.read(b, src1)?;
        let right = self.regs.read(b ^ x, src2)?;
        let operation = ((op >> 11 & 1) << 2) | (op >> 5 & 3);
        let result = match operation {
            0 => left & right,
            1 => left | right,
            2 => left ^ right,
            3 => u32::from(left == right),
            4 => u32::from(left.cast_signed() < right.cast_signed()),
            5 => u32::from(left.cast_signed() > right.cast_signed()),
            6 => u32::from(left < right),
            _ => u32::from(left > right),
        };
        self.next.write(b, dst, result)
    }

    fn s3i(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let x = op & 0x1000 != 0;
        let rs = (insn.header & 0x8_0000) >> 15;
        let src = (op >> 7 & 7) | rs;
        let dst = (op >> 4 & 7) | rs;
        let shift = match op >> 13 & 7 {
            0 => 16,
            1 => 1,
            2 => 2,
            3 => 3,
            4 => 4,
            5 => 5,
            6 => 6,
            _ => 8,
        };
        let value = self.regs.read(b ^ x, src)?;
        let result = if op & 0x800 == 0 {
            value << shift
        } else {
            (value.cast_signed() >> shift).cast_unsigned()
        };
        self.next.write(b, dst, result)
    }

    fn ssh5(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let rs = (insn.header & 0x8_0000) >> 15;
        let reg = (op >> 7 & 7) | rs;
        let value = self.regs.read(b, reg)?;
        let result = if op & 0x60 == 0x60 {
            // S2sh (SPRUFE8B Figure F-26): the shift amount is in src1.
            let src1 = (op >> 13 & 7) | rs;
            let amount = self.regs.read(b, src1)? & 0x3f;
            match op >> 11 & 3 {
                0 => value.checked_shl(amount).unwrap_or(0),
                1 => (value.cast_signed() >> amount.min(31)).cast_unsigned(),
                2 => value.checked_shr(amount).unwrap_or(0),
                _ => {
                    let signed = value.cast_signed();
                    let (result, saturate) = if amount >= 32 {
                        let result = match signed.signum() {
                            1 => i32::MAX,
                            -1 => i32::MIN,
                            _ => 0,
                        };
                        (result.cast_unsigned(), signed != 0)
                    } else {
                        let shifted = (i64::from(signed) << amount)
                            .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                        let result = i32::try_from(shifted)
                            .context("SSHL saturation")?
                            .cast_unsigned();
                        (result, shifted != i64::from(signed.wrapping_shl(amount)))
                    };
                    if saturate {
                        self.schedule_saturation(self.clock + 2)?;
                    }
                    result
                }
            }
        } else {
            let shift = (op >> 13 & 7) | ((op >> 11 & 3) << 3);
            match op >> 5 & 3 {
                0 => value << shift,
                1 => (value.cast_signed() >> shift).cast_unsigned(),
                // Figure F-25: op 10 is SHRU unless the compact header
                // selects SSHL through its SAT expansion bit.
                2 if insn.header & 0x4000 != 0 => {
                    let signed = value.cast_signed();
                    let shifted = (i64::from(signed) << shift)
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                    if shifted != i64::from(signed.wrapping_shl(shift)) {
                        self.schedule_saturation(self.clock + 2)?;
                    }
                    i32::try_from(shifted)
                        .context("SSHL saturation")?
                        .cast_unsigned()
                }
                _ => value >> shift,
            }
        };
        self.next.write(b, reg, result)
    }

    fn dx2op(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let b = op & 1 != 0;
        let x = op & 0x1000 != 0;
        let rs = (insn.header & 0x8_0000) >> 15;
        let dst = (op >> 13 & 7) | rs;
        let src2 = (op >> 7 & 7) | rs;
        let left = self.regs.read(b, dst)?;
        let right = self.regs.read(b ^ x, src2)?;
        self.next.write(
            b,
            dst,
            if op & 0x800 == 0 {
                left.wrapping_add(right)
            } else {
                left.wrapping_sub(right)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{
        packet::{BASE, fetch},
        prefix::Trace,
    };
    use anyhow::Result;

    fn packet_header(op: u32, header: u32) -> Result<Cpu> {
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

    fn packet(op: u32) -> Result<Cpu> {
        packet_header(op, 0xe020_0000)
    }

    fn channel(cpu: &mut Cpu, op: u32, header: u32) -> Result<()> {
        let insn = Op {
            pc: BASE,
            bits: op,
            short: true,
            header,
            parallel: false,
            next: BASE + 2,
        };
        cpu.begin_writes();
        assert!(
            cpu.channel_form(insn)?.is_some(),
            "channel form skipped {op:#06x}"
        );
        cpu.commit()?;
        Ok(())
    }

    // SPRUFE8B Figure C-18: ucst2-0 in bits 15..13, ucst4-3 in
    // bits 12..11, bit 10 set, dst in bits 9..7, low bits 011011s.
    const fn dx5(ucst5: u32, dst: u32, bank: bool) -> u32 {
        ((ucst5 & 7) << 13)
            | (((ucst5 >> 3) & 3) << 11)
            | 0x400
            | (dst << 7)
            | 0x36
            | if bank { 1 } else { 0 }
    }

    #[test]
    fn dx5_adds_word_scaled_constant_from_b15_on_both_sides()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = 0x1183_e500;
        for rs in [0_u32, 0x8_0000] {
            let offset = if rs == 0 { 0 } else { 16 };
            for bank in [false, true] {
                for (ucst5, dst) in [(2, 4), (31, 7)] {
                    let op = dx5(ucst5, dst, bank);
                    let header = 0xe020_0000 | rs;
                    let mut cpu = packet_header(op, header)?;
                    let dst = dst + offset;
                    cpu.regs.write(true, 15, base)?;
                    cpu.regs.write(bank, dst, 0xdead_beef)?;
                    cpu.regs.write(!bank, dst, 0xcafe_f00d)?;
                    if rs == 0 {
                        cpu.issue()?;
                    } else {
                        channel(&mut cpu, op, header)?;
                    }
                    assert_eq!(
                        cpu.regs.read(bank, dst)?,
                        base.wrapping_add(4 * ucst5),
                        "rs {rs:#x} bank {bank} dst {dst} ucst {ucst5}"
                    );
                    assert_eq!(
                        cpu.regs.read(!bank, dst)?,
                        0xcafe_f00d,
                        "wrote the other register side"
                    );
                    assert_eq!(cpu.regs.read(true, 15)?, base, "clobbered B15");
                }
            }
        }
        // The observed high-register Dx5 form still runs through compact().
        let mut cpu = packet_header(0x1cb6, 0xe028_0000)?;
        cpu.regs.write(true, 15, base)?;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(false, 17)?,
            base.wrapping_add(96),
            "observed RS Dx5"
        );
        Ok(())
    }

    #[test]
    fn dx5_rejects_a_neighboring_malformed_form() -> Result<(), Box<dyn std::error::Error>> {
        // Clearing bit 10 yields a valid Dx2op; clearing bit 1 leaves
        // the Dx5 pattern but is neither Dx2op, Dx5 nor Dind.
        let op = 0x4e35_u32;
        let mut cpu = packet(op)?;
        cpu.regs.write(true, 15, 0x1183_e500)?;
        let error = cpu
            .issue()
            .err()
            .with_context(|| format!("accepted malformed Dx5 {op:#06x}"))?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unsupported compact"),
            "unexpected error for {op:#06x}: {error:#}"
        );
        Ok(())
    }

    #[test]
    fn dx2op_adds_and_subtracts_with_cross_path_and_rs() -> Result<(), Box<dyn std::error::Error>> {
        // Dx2op (SPRUFE8B Figure C-17): ADD .D1 A4,A3,A4 is 0x81b6.
        // 0x4237 is ADD B2,B4,B2, not a malformed Dx5. Bit 11 selects
        // SUB, bit 12 selects the cross path, and RS extends both data
        // registers.
        for (op, header, left, right, expected) in [
            (
                0x81b6_u32,
                0xe020_0000_u32,
                (false, 4_u32, 5_u32),
                (false, 3_u32, 7_u32),
                12_u32,
            ),
            (
                0x4237_u32,
                0xe020_0000_u32,
                (true, 2_u32, 5_u32),
                (true, 4_u32, 7_u32),
                12_u32,
            ),
            (
                0x89b6,
                0xe020_0000,
                (false, 4, 5),
                (false, 3, 7),
                (-2_i32).cast_unsigned(),
            ),
            (0x91b6, 0xe020_0000, (false, 4, 5), (true, 3, 7), 12),
            (0x81b6, 0xe028_0000, (false, 20, 5), (false, 19, 7), 12),
        ] {
            let image: Vec<_> = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, header]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            let mut cpu = Cpu::start(
                &image,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(left.0, left.1, left.2)?;
            cpu.regs.write(right.0, right.1, right.2)?;
            if header & 0x8_0000 != 0 {
                channel(&mut cpu, op, header)?;
            } else {
                cpu.issue()?;
            }
            assert_eq!(cpu.regs.read(left.0, left.1)?, expected, "Dx2op {op:#06x}");
        }
        Ok(())
    }

    #[test]
    fn s2ext_extracts_and_extends_fixed_fields() -> Result<(), Box<dyn std::error::Error>> {
        // S2ext (SPRUFE8B Figure F-28): op 0/1 sign-extend 16/8 bits,
        // op 2/3 zero-extend 16/8 bits.
        for (op, header, src, dst, input, expected) in [
            (
                0x82e2_u32,
                0xe020_0000_u32,
                5_u32,
                4_u32,
                0x0000_8081_u32,
                0xffff_8081_u32,
            ),
            (0x8ae2, 0xe020_0000, 5, 4, 0x0000_0081, 0xffff_ff81),
            (0x92e2, 0xe020_0000, 5, 4, 0xffff_8081, 0x0000_8081),
            (0x9ae2, 0xe020_0000, 5, 4, 0xffff_ff81, 0x0000_0081),
            (0x82e2, 0xe028_0000, 21, 20, 0x0000_8081, 0xffff_8081),
        ] {
            let image: Vec<_> = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, header]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            let mut cpu = Cpu::start(
                &image,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, src, input)?;
            if header & 0x8_0000 != 0 {
                channel(&mut cpu, op, header)?;
            } else {
                cpu.issue()?;
            }
            assert_eq!(cpu.regs.read(false, dst)?, expected, "S2ext {op:#06x}");
        }
        Ok(())
    }

    #[test]
    fn sx1b_bnop_waits_and_branches_to_b2() -> Result<(), Box<dyn std::error::Error>> {
        // 0x816f is BNOP B2,4 (SPRUFE8B Figure F-32).
        let mut cpu = packet(0x816f)?;
        let target = BASE + 64;
        cpu.regs.write(true, 2, target)?;
        cpu.issue()?;
        assert_eq!(cpu.wait, 4, "wrong BNOP delay");
        cpu.issue()?;
        assert_eq!(cpu.pc, target, "BNOP did not branch to B2");
        Ok(())
    }

    #[test]
    fn g3_rejects_the_reserved_unit() -> Result<(), Box<dyn std::error::Error>> {
        // Figure G-3 lists .L, .S and .D; unit 11 is reserved.
        for header in [0xe020_0000_u32, 0xe028_0000_u32] {
            let mut cpu = packet_header(0x297f, header)?;
            cpu.regs.write(false, 0, 1)?;
            let error = cpu.issue().err().with_context(|| {
                format!("accepted reserved G-3 unit with header {header:#010x}")
            })?;
            assert!(
                error
                    .root_cause()
                    .to_string()
                    .contains("unsupported compact G-3 unit"),
                "unexpected error for header {header:#010x}: {error:#}"
            );
        }
        Ok(())
    }

    const fn l2c(op: u32, src1: u32, x: bool, src2: u32, dst: u32, s: bool) -> u32 {
        ((src1 & 7) << 13)
            | ((if x { 1 } else { 0 }) << 12)
            | ((op >> 2 & 1) << 11)
            | 0x400
            | ((src2 & 7) << 7)
            | ((op & 3) << 5)
            | ((dst & 1) << 4)
            | 0x8
            | if s { 1 } else { 0 }
    }

    const fn s3i(cst3: u32, x: bool, op: bool, src2: u32, dst: u32, s: bool) -> u32 {
        ((cst3 & 7) << 13)
            | ((if x { 1 } else { 0 }) << 12)
            | ((if op { 1 } else { 0 }) << 11)
            | 0x400
            | ((src2 & 7) << 7)
            | ((dst & 7) << 4)
            | 0xa
            | if s { 1 } else { 0 }
    }

    const fn ssh5(ucst5: u32, op: u32, reg: u32, s: bool) -> u32 {
        ((ucst5 & 7) << 13)
            | (((ucst5 >> 3) & 3) << 11)
            | 0x400
            | ((reg & 7) << 7)
            | ((op & 3) << 5)
            | 0x2
            | if s { 1 } else { 0 }
    }

    const fn s2sh(src1: u32, op: u32, reg: u32, s: bool) -> u32 {
        ((src1 & 7) << 13)
            | ((op & 3) << 11)
            | 0x400
            | ((reg & 7) << 7)
            | 0x60
            | 0x2
            | if s { 1 } else { 0 }
    }

    #[test]
    fn l2c_0x95e9_compares_b4_and_a3_into_b0() -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure D-7: CMPEQ .L2X B4,A3,B0.
        for (left, right, expected) in [
            (0x1234_5678_u32, 0x1234_5678_u32, 1_u32),
            (0x1234_5678, 0x1234_5679, 0),
            (0, 0, 1),
            (u32::MAX, 0, 0),
        ] {
            let mut cpu = packet_header(0x95e9, 0xe020_0000)?;
            cpu.regs.write(true, 4, left)?;
            cpu.regs.write(false, 3, right)?;
            cpu.regs.write(true, 0, 0xdead_beef)?;
            cpu.regs.write(false, 0, 0xcafe_f00d)?;
            cpu.regs.write(true, 1, 0x1111_2222)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(true, 0)?,
                expected,
                "B0 for {left:#x} == {right:#x}"
            );
            assert_eq!(cpu.regs.read(false, 0)?, 0xcafe_f00d, "A0 clobbered");
            assert_eq!(cpu.regs.read(true, 1)?, 0x1111_2222, "B1 clobbered");
            assert_eq!(cpu.regs.read(true, 4)?, left, "B4 clobbered");
            assert_eq!(cpu.regs.read(false, 3)?, right, "A3 clobbered");
        }
        let mut cpu = packet_header(0x95e9, 0xe028_0000)?;
        cpu.regs.write(true, 20, 7)?;
        cpu.regs.write(false, 19, 7)?;
        cpu.regs.write(true, 16, 0xdead_beef)?;
        cpu.regs.write(true, 0, 0x1111_2222)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 16)?, 1, "RS B16");
        assert_eq!(cpu.regs.read(true, 0)?, 0x1111_2222, "RS wrote B0");
        Ok(())
    }

    #[test]
    fn l2c_covers_all_operations_signs_destinations_and_cross_paths()
    -> Result<(), Box<dyn std::error::Error>> {
        for (op, left, right, expected) in [
            (0, 0xf0f0_00ff, 0x0ff0_0f0f, 0x00f0_000f),
            (1, 0xf0f0_00ff, 0x0ff0_0f0f, 0xfff0_0fff),
            (2, 0xf0f0_00ff, 0x0ff0_0f0f, 0xff00_0ff0),
            (4, 0x8000_0000, 0x7fff_ffff, 1),
            (4, 0x7fff_ffff, 0x8000_0000, 0),
            (5, 0x8000_0000, 0x7fff_ffff, 0),
            (5, 0x7fff_ffff, 0x8000_0000, 1),
            (6, 0x8000_0000, 0x7fff_ffff, 0),
            (6, 0x7fff_ffff, 0x8000_0000, 1),
            (7, 0x8000_0000, 0x7fff_ffff, 1),
            (7, 0x7fff_ffff, 0x8000_0000, 0),
        ] {
            for (s, x, dst, rs) in [
                (false, false, 0_u32, 0_u32),
                (true, false, 1, 0),
                (false, true, 1, 0),
                (true, true, 0, 0),
                (false, false, 0, 0x8_0000),
                (true, true, 1, 0x8_0000),
            ] {
                let opcode = l2c(op, 4, x, 2, dst, s);
                let header = 0xe020_0000 | rs;
                let mut cpu = packet_header(opcode, header)?;
                let offset = if rs == 0 { 0 } else { 16 };
                cpu.regs.write(s, 4 + offset, left)?;
                cpu.regs.write(s ^ x, 2 + offset, right)?;
                cpu.regs.write(s, dst + offset, 0xdead_beef)?;
                cpu.regs.write(!s, dst + offset, 0xcafe_f00d)?;
                cpu.issue()?;
                assert_eq!(
                    cpu.regs.read(s, dst + offset)?,
                    expected,
                    "op {op} s {s} x {x} dst {dst} rs {rs:#x}"
                );
                assert_eq!(
                    cpu.regs.read(!s, dst + offset)?,
                    0xcafe_f00d,
                    "op {op} wrote the opposite side"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn compact_l2c_result_is_visible_only_after_the_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0x95e9 writes B0; the parallel G-3 neighbor 0xca67 reads the
        // old B0 and clears B4. The next packet sees the new B0.
        let word = (0xca67_u32 << 16) | 0x95e9;
        let header = 0xe020_0001;
        let image: Vec<_> = [word, 0, 0, 0, 0, 0, 0, header]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 4, 5)?;
        cpu.regs.write(false, 3, 5)?;
        cpu.regs.write(true, 0, 0)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 0)?, 1, "B0 predicate result");
        assert_eq!(
            cpu.regs.read(true, 4)?,
            0,
            "parallel neighbor saw the new B0"
        );
        cpu.regs.write(true, 4, 0x1234_5678)?;
        cpu.memory.store(BASE, 4, u64::from(0xca67_u32))?;
        cpu.memory.store(BASE + 28, 4, u64::from(0xe020_0000_u32))?;
        cpu.pc = BASE;
        cpu.issue()?;
        assert_eq!(
            cpu.regs.read(true, 4)?,
            0x1234_5678,
            "predicate did not update"
        );
        Ok(())
    }

    #[test]
    fn g3_pair_selects_one_branch_of_b4_by_b0() -> Result<(), Box<dyn std::error::Error>> {
        for (b0, expected) in [(0_u32, 0_u32), (1, 1)] {
            let word = (0xaa6f_u32 << 16) | 0xca67;
            let header = 0xe020_0001;
            let image: Vec<_> = [word, 0, 0, 0, 0, 0, 0, header]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            let mut cpu = Cpu::start(
                &image,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(true, 0, b0)?;
            cpu.regs.write(true, 4, 0xdead_beef)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(true, 4)?, expected, "B0 {b0}");
        }
        Ok(())
    }

    #[test]
    fn s3i_0x867b_shifts_b4_left_by_four_into_b7() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = packet_header(0x867b, 0xe020_0000)?;
        cpu.regs.write(true, 4, 0x81)?;
        cpu.regs.write(true, 7, 0xdead_beef)?;
        cpu.regs.write(false, 7, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 7)?, 0x81 << 4, "B7 shift");
        assert_eq!(cpu.regs.read(false, 7)?, 0xcafe_f00d, "A7 clobbered");
        assert_eq!(cpu.regs.read(true, 4)?, 0x81, "B4 clobbered");
        Ok(())
    }

    #[test]
    fn s3i_covers_shift_amounts_signs_rs_cross_paths_and_br()
    -> Result<(), Box<dyn std::error::Error>> {
        let shifts = [16_u32, 1, 2, 3, 4, 5, 6, 8];
        for (cst3, shift) in shifts.into_iter().enumerate() {
            let cst3 = u32::try_from(cst3)?;
            for (op, value, expected) in [
                (false, 0x8000_0001_u32, 0x8000_0001_u32 << shift),
                (
                    true,
                    0x8000_0001_u32,
                    (0x8000_0001_u32.cast_signed() >> shift).cast_unsigned(),
                ),
            ] {
                for (x, s, rs) in [
                    (false, false, 0_u32),
                    (true, false, 0),
                    (false, true, 0),
                    (true, true, 0),
                    (false, false, 0x8_0000),
                    (true, true, 0x8_0000),
                ] {
                    let opcode = s3i(cst3, x, op, 4, 7, s);
                    let header = 0xe020_0000 | rs;
                    let mut cpu = packet_header(opcode, header)?;
                    let offset = if rs == 0 { 0 } else { 16 };
                    cpu.regs.write(s ^ x, 4 + offset, value)?;
                    cpu.regs.write(s, 7 + offset, 0xdead_beef)?;
                    cpu.regs.write(!s, 7 + offset, 0xcafe_f00d)?;
                    cpu.issue()?;
                    assert_eq!(
                        cpu.regs.read(s, 7 + offset)?,
                        expected,
                        "cst3 {cst3} op {op} x {x} s {s} rs {rs:#x}"
                    );
                    assert_eq!(
                        cpu.regs.read(!s, 7 + offset)?,
                        0xcafe_f00d,
                        "cst3 {cst3} wrote the opposite side"
                    );
                }
            }
        }
        let mut branch = packet_header(0x867b, 0xe020_8000)?;
        branch.regs.write(true, 4, 0x81)?;
        branch.regs.write(true, 7, 0xdead_beef)?;
        branch.issue()?;
        assert_eq!(branch.regs.read(true, 7)?, 0xdead_beef, "BR shift");
        assert_eq!(branch.wait, 4, "BR wait");
        Ok(())
    }

    #[test]
    fn ssh5_0xe603_shifts_b4_in_place_and_handles_s2sh() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = packet_header(0xe603, 0xe020_0000)?;
        cpu.regs.write(true, 4, 0x81)?;
        cpu.regs.write(false, 4, 0xcafe_f00d)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 4)?, 0x81 << 7, "B4 shift");
        assert_eq!(cpu.regs.read(false, 4)?, 0xcafe_f00d, "A4 clobbered");
        let mut branch = packet_header(0xe603, 0xe020_8000)?;
        branch.regs.write(true, 4, 0x81)?;
        branch.issue()?;
        assert_eq!(branch.regs.read(true, 4)?, 0x81 << 7, "BR B4 shift");
        for (op, value, expected) in [
            (1_u32, 0x8000_0000_u32, 0xf800_0000_u32),
            (2, 0x8000_0000, 0x0800_0000),
        ] {
            for (s, rs) in [
                (false, 0_u32),
                (true, 0),
                (false, 0x8_0000),
                (true, 0x8_0000),
            ] {
                let opcode = ssh5(4, op, 4, s);
                let header = 0xe020_0000 | rs;
                let mut cpu = packet_header(opcode, header)?;
                let offset = if rs == 0 { 0 } else { 16 };
                cpu.regs.write(s, 4 + offset, value)?;
                cpu.regs.write(!s, 4 + offset, 0xdead_beef)?;
                cpu.issue()?;
                assert_eq!(
                    cpu.regs.read(s, 4 + offset)?,
                    expected,
                    "op {op} s {s} rs {rs:#x}"
                );
                assert_eq!(
                    cpu.regs.read(!s, 4 + offset)?,
                    0xdead_beef,
                    "op {op} wrote the opposite side"
                );
            }
        }
        for (op, value, amount, expected) in [
            (0_u32, 0x81_u32, 4_u32, 0x810_u32),
            (1, 0x8000_0000, 4, 0xf800_0000),
            (2, 0x8000_0000, 4, 0x0800_0000),
            (3, 0x4719_1925, 6, i32::MAX.cast_unsigned()),
            (
                3,
                (-0x0000_8000_i32).cast_unsigned(),
                16,
                i32::MIN.cast_unsigned(),
            ),
            (3, 1, 32, i32::MAX.cast_unsigned()),
            (3, (-1_i32).cast_unsigned(), 32, i32::MIN.cast_unsigned()),
            (3, 0, 32, 0),
        ] {
            let opcode = s2sh(3, op, 4, false);
            let mut cpu = packet_header(opcode, 0xe020_0000)?;
            cpu.regs.write(false, 3, amount)?;
            cpu.regs.write(false, 4, value)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(false, 4)?,
                expected,
                "S2sh op {op} value {value:#x} amount {amount}"
            );
        }
        let mut cpu = packet_header(s2sh(3, 0, 4, true), 0xe028_0000)?;
        cpu.regs.write(true, 19, 4)?;
        cpu.regs.write(true, 20, 0x81)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 20)?, 0x810, "S2sh RS");
        Ok(())
    }

    #[test]
    fn compact_shift_result_is_visible_only_after_the_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        let neighbor = l2c(3, 7, false, 0, 0, true);
        let word = (neighbor << 16) | 0x867b;
        let header = 0xe020_0001;
        let image: Vec<_> = [word, 0, 0, 0, 0, 0, 0, header]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 4, 0x81)?;
        cpu.regs.write(true, 7, 0x1234)?;
        cpu.regs.write(true, 0, 0x1234)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 7)?, 0x810, "B7 shift");
        assert_eq!(cpu.regs.read(true, 0)?, 1, "neighbor saw the new B7");
        let neighbor = l2c(3, 4, false, 0, 0, true);
        let word = (neighbor << 16) | 0xe603;
        let image: Vec<_> = [word, 0, 0, 0, 0, 0, 0, header]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 4, 0x81)?;
        cpu.regs.write(true, 0, 0x81)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 4)?, 0x81 << 7, "B4 shift");
        assert_eq!(cpu.regs.read(true, 0)?, 1, "neighbor saw the new B4");
        Ok(())
    }

    #[test]
    fn live_dstar_packet_at_0x11809240_fetches_95e9_and_predicates()
    -> Result<(), Box<dyn std::error::Error>> {
        let words = [
            0xca67_95e9_u32,
            0x2f2e_a255,
            0x2227_aa6f,
            0x32d0_2121,
            0x323c_a2e7,
            0x2204_a35a,
            0x2032_9810,
            0xe0a0_0002,
        ];
        let image: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let cpu = Cpu::start(
            &image,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let first = fetch(&cpu.memory.bytes, BASE)?;
        assert!(first.short, "0x95e9 must be compact");
        assert!(!first.parallel, "0x95e9 must end its execute packet");
        assert_eq!(first.bits, 0x95e9, "first opcode");
        assert_eq!(first.header, 0xe0a0_0002, "header");
        assert_eq!(first.next, BASE + 2, "first next");
        let second = fetch(&cpu.memory.bytes, BASE + 2)?;
        assert!(second.short, "0xca67 must be compact");
        assert!(second.parallel, "0xca67 must be parallel");
        assert_eq!(second.bits, 0xca67, "second opcode");
        let wide = fetch(&cpu.memory.bytes, BASE + 4)?;
        assert!(!wide.short, "0x2f2ea255 must be wide");
        assert!(wide.parallel, "wide must be parallel");
        assert_eq!(wide.bits, 0x2f2e_a254, "wide opcode");
        let third = fetch(&cpu.memory.bytes, BASE + 8)?;
        assert!(third.short, "0xaa6f must be compact");
        assert!(!third.parallel, "0xaa6f must end the packet");
        assert_eq!(third.bits, 0xaa6f, "third opcode");
        Ok(())
    }
}
