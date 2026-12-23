// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact load and store encodings used by startup and audio.

use super::{Access, Cpu, Op, dinc, doff4, dsz};
use anyhow::{Result, bail};

// SPRUFE8B Table 3-15: DSZ selects the secondary data size.
fn secondary_size(dsz: u32) -> Result<(usize, Access)> {
    Ok(match dsz {
        0 => (1, Access::Aligned),
        1 | 5 => (1, Access::SignedByte),
        2 => (2, Access::Aligned),
        3 | 7 => (2, Access::SignedHalfword),
        4 => (4, Access::Aligned),
        6 => (4, Access::Nonaligned),
        _ => bail!("unsupported secondary transfer"),
    })
}

impl Cpu {
    // Postincrement and indexed transfers in the receive filter setup.
    pub(super) fn short_transfer(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;

        // The mode 2 reset uses byte offsets in A3..A6 and an A7 base.
        if dsz(insn) == 0
            && matches!(
                op,
                0x67c4 | 0x87b4 | 0xa7b4 | 0xc7b4 | 0x97c4 | 0xb7c4 | 0xe76c | 0xc6cc
            )
        {
            let base = self.regs.read(false, op >> 7 & 7)?;
            let address = base.wrapping_add(self.regs.read(false, op >> 13)?);
            return self.access(
                address,
                1,
                op & 0x1000 != 0,
                op >> 4 & 7,
                op & 8 != 0,
                Access::Aligned,
            );
        }
        if dsz(insn) == 3 && matches!(op, 0xc6bc | 0x86cc) {
            let address = self
                .regs
                .read(false, 5)?
                .wrapping_add(self.regs.read(false, op >> 13)? << 1);
            return self.access(address, 2, false, op >> 4 & 7, true, Access::SignedHalfword);
        }
        // Dinc and DincDW share bits 15:14 = 00, bits 11:10 = 11 and
        // bits 2:1 = 10 (SPRUFE8B Figures C-12 and C-13). Handle the
        // primary/secondary increments here; doubleword increments
        // with DSZ >= 4 are below.
        if dinc(op) && (op & 0x200 != 0 || dsz(insn) < 4) {
            let (width, mode) = if op & 0x200 != 0 {
                secondary_size(dsz(insn))?
            } else {
                (4, Access::Aligned)
            };
            let bank = op & 1 != 0;
            let base = 4 + (op >> 7 & 3);
            let ptr = self.regs.read(bank, base)?;
            self.access(
                ptr,
                width,
                op & 0x1000 != 0,
                (op >> 4 & 7) | ((insn.header & 0x8_0000) >> 15),
                op & 8 != 0,
                mode,
            )?;
            let step = (1 + (op >> 13 & 1)) * u32::try_from(width)?;
            return self.next.write(bank, base, ptr.wrapping_add(step));
        }
        self.buffer_transfer(insn)
    }

    // Base + immediate forms. Doff4DW uses bit 4 for nonalignment,
    // leaving bits 6:5 to select a pair (SPRUFE8B Figure C-9).
    fn buffer_transfer(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let load = op & 8 != 0;
        if dsz(insn) >= 4
            && matches!(
                op,
                0x3c2c
                    | 0x3c8d
                    | 0x0d54
                    | 0x0d4c
                    | 0x1d45
                    | 0x0cfc
                    | 0x0d5c
                    | 0x0ddc
                    | 0x0d44
                    | 0x0dd4
                    | 0x2d54
                    | 0x2dd4
                    | 0x1dcd
                    | 0x1ccd
                    | 0x0dc4
                    | 0x3c75
                    | 0x2c7c
                    | 0x3cfd
                    | 0x1d7c
                    | 0x0cd5
            )
        {
            let base = 4 + (op >> 7 & 3);
            let bank = op & 1 != 0;
            let ptr = self.regs.read(bank, base)?;
            let mode = if op & 0x10 != 0 {
                Access::Nonaligned
            } else {
                Access::Aligned
            };
            let pair = (op >> 4 & 6) | ((insn.header & 0x8_0000) >> 15);
            self.access(ptr, 8, op & 0x1000 != 0, pair, load, mode)?;
            return self
                .next
                .write(bank, base, ptr.wrapping_add(8 * (1 + (op >> 13))));
        }
        if doff4(op) {
            let sz = op & 0x200 != 0;
            let ptr = self.regs.read(op & 1 != 0, 4 + (op >> 7 & 3))?;
            let offset = (op >> 13) | ((op >> 8) & 8);
            if !sz && dsz(insn) >= 4 {
                // Doff4DW: aligned doublewords scale ucst4 by eight;
                // nonaligned doublewords use the unscaled offset.
                let na = op & 0x10 != 0;
                let pair = (op >> 4 & 6) | ((insn.header & 0x8_0000) >> 15);
                return self.access(
                    ptr.wrapping_add(if na { offset } else { offset * 8 }),
                    8,
                    op & 0x1000 != 0,
                    pair,
                    load,
                    if na {
                        Access::Nonaligned
                    } else {
                        Access::Aligned
                    },
                );
            }
            if sz {
                return self.secondary_transfer(insn);
            }
            // Doff4 primary word: ucst4 counts words.
            return self.access(
                ptr.wrapping_add(offset * 4),
                4,
                op & 0x1000 != 0,
                (op >> 4 & 7) | ((insn.header & 0x8_0000) >> 15),
                load,
                Access::Aligned,
            );
        }
        self.word_transfer(insn)
    }

    fn secondary_transfer(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let load = op & 8 != 0;
        let (width, mode) = secondary_size(dsz(insn))?;
        let ptr = self.regs.read(op & 1 != 0, 4 + (op >> 7 & 3))?;
        self.access(
            ptr.wrapping_add(((op >> 13) | (op >> 8 & 8)) * u32::try_from(width)?),
            width,
            op & 0x1000 != 0,
            (op >> 4 & 7) | ((insn.header & 0x8_0000) >> 15),
            load,
            mode,
        )
    }

    fn word_transfer(&mut self, insn: Op) -> Result<()> {
        let op = insn.bits;
        let load = op & 8 != 0;
        // Dstk addresses words relative to B15. RS changes only the
        // data register, independently of the base register.
        let words = match op {
            0xac85 | 0x9d45 | 0xbc8f | 0xdca5 | 0xbd55 | 0xece5 | 0xfccd | 0xfc75 | 0xbccd
            | 0xdcc5 | 0xecb5 | 0xec8d | 0x8cb5 | 0x8d0d | 0x8d65 | 0x9cc5 | 0x9cd5 | 0xac1d
            | 0xac25 | 0xac2d | 0xac35 | 0xac3d | 0xac5d | 0xac65 | 0xbc0d | 0xbc35 | 0xbc3d
            | 0xbc45 | 0xbc4d | 0xbc55 | 0xbc65 | 0xbc6d | 0xbc75 | 0xbcc5 | 0xbcd5 | 0xbd45
            | 0xbebd | 0xcc45 | 0xdc45 | 0xdc55 | 0xdc6d | 0xec25 | 0xcc65 | 0xec35 | 0xec55
            | 0xfc1d | 0xfc45 | 0xfc55 | 0xfc5d | 0xfc6d | 0xbf4d => {
                (op >> 13 & 3) | (op >> 5 & 0x1c)
            }
            _ => bail!("unsupported compact instruction {op:#06x}"),
        };
        let bank = op & 0x1000 != 0;
        let reg = (op >> 4 & 7) | ((insn.header & 0x8_0000) >> 15);
        self.access(
            self.regs.read(true, 15)?.wrapping_add(words * 4),
            4,
            bank,
            reg,
            load,
            Access::Aligned,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{packet::BASE, prefix::Trace};
    use anyhow::Context as _;

    fn compact(cpu: &mut Cpu, op: u32, header: u32) -> Result<()> {
        let insn = Op {
            pc: BASE,
            bits: op,
            short: true,
            header,
            parallel: false,
            next: BASE + 2,
        };
        cpu.begin_writes();
        cpu.compact(insn)?;
        cpu.commit()?;
        cpu.clock += 1;
        cpu.clock += 5;
        cpu.retire()?;
        Ok(())
    }

    fn short(cpu: &mut Cpu, op: u32, header: u32) -> Result<()> {
        let insn = Op {
            pc: BASE,
            bits: op,
            short: true,
            header,
            parallel: false,
            next: BASE + 2,
        };
        cpu.begin_writes();
        cpu.short_transfer(insn)?;
        cpu.commit()?;
        cpu.clock += 1;
        cpu.clock += 5;
        cpu.retire()?;
        Ok(())
    }

    fn packet(op: u32, header: u32) -> Result<Cpu> {
        let mut words = [0_u32; 64];
        words[0] = op;
        words[7] = header;
        let image: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        Cpu::start(
            &image,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )
    }

    #[test]
    fn equalizer_transfer_pairs_a_word_with_a_doubleword() -> Result<(), Box<dyn std::error::Error>>
    {
        // DSZ 6. LDNW *A5[2],A3 and LDNDW *A5,A5:A4. The latter
        // replaces its own base after both loads have already issued.
        let packet = [
            0x00dc_42bc_u32,
            0x4334_6c6e,
            0x0154,
            0,
            0,
            0,
            0,
            0xe0e6_0000,
        ];
        let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
        data.extend(1..=12);
        data.resize(96, 0xff);
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 5, BASE + 32)?;
        cpu.regs.write(false, 6, BASE + 63)?;
        cpu.until(BASE + 10)?;
        let tail = (BASE + 71..).zip(9..=12);
        let head = (BASE + 63..).zip(1..=8);
        assert!(
            cpu.memory.changes.iter().copied().eq(tail.chain(head)),
            "RX level copy lost a byte or overwrote an adjacent field"
        );
        Ok(())
    }

    #[test]
    fn receive_filter_loads_sign_extend_only_in_the_signed_halfword_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        // The same compact opcode loads *A6(10) as LDH or LDHU.
        for (pc, dsz, expected) in [
            (BASE + 4, 2, Some(0xfffe)),
            (BASE + 4, 3, None),
            (0x1182_1a24, 3, Some(0xffff_fffe)),
        ] {
            let mut cpu = Cpu::start(
                &vec![0; 0x2_1a40],
                &Trace {
                    target: pc,
                    ..Trace::default()
                },
            )?;
            cpu.memory.store(pc, 4, 0x6c6e_a33c)?; // LDH, NOP 4
            cpu.memory.store(pc + 24, 4, 0xe040_0000 | dsz << 16)?;
            cpu.regs.write(false, 6, BASE + 64)?;
            cpu.memory.store(BASE + 74, 2, 0xfffe)?;
            if let Some(value) = expected {
                cpu.until(pc + 4)?;
                assert_eq!(cpu.regs.read(false, 3)?, value);
            } else {
                assert!(cpu.issue().is_err(), "DSZ=3 outside the receive packet");
            }
        }
        Ok(())
    }

    #[test]
    fn cw_width_load_keeps_the_index_for_the_section_count()
    -> Result<(), Box<dyn std::error::Error>> {
        // LDW *B6[B4],B6 and LDHU *B5[B4],B4 use the same element index.
        let packet = [0x96cd_956d_u32, 0x0000_6c6e, 0, 0, 0, 0, 0, 0xe062_0000];
        let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
        data.resize(128, 0);
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 6, BASE + 64)?;
        cpu.regs.write(true, 5, BASE + 96)?;
        cpu.regs.write(true, 4, 2)?;
        cpu.memory.store(BASE + 72, 4, 0x1183_c7a8)?;
        cpu.memory.store(BASE + 100, 2, 5)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 6)?, BASE + 64);
        cpu.until(BASE + 6)?;
        assert_eq!(cpu.regs.read(true, 6)?, 0x1183_c7a8);
        assert_eq!(cpu.regs.read(true, 4)?, 5);
        Ok(())
    }

    #[test]
    fn compact_doff4_byte_transfers_use_both_sides_and_unscaled_offsets()
    -> Result<(), Box<dyn std::error::Error>> {
        // Doff4 with DSZ=0 and sz=1 is the secondary unsigned byte form
        // (SPRUFE8B Figure C-8, Table 3-15). 0xbac5 is STB B4,*B5[13].
        for side in [false, true] {
            for data_side in [false, true] {
                for load in [false, true] {
                    let mut op = 0xbac5_u32;
                    if !side {
                        op &= !1;
                    }
                    if !data_side {
                        op &= !0x1000;
                    }
                    if load {
                        op |= 8;
                    } else {
                        op &= !8;
                    }
                    let packet = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, 0xe020_0000];
                    let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
                    data.resize(128, 0);
                    let mut cpu = Cpu::start(
                        &data,
                        &Trace {
                            target: BASE,
                            ..Trace::default()
                        },
                    )?;
                    let base_reg = 4 + (op >> 7 & 3);
                    let data_reg = op >> 4 & 7;
                    let other_reg = data_reg | 16;
                    let base = BASE + 64;
                    cpu.regs.write(side, base_reg, base)?;
                    let value = 0x1122_3344;
                    cpu.regs.write(data_side, data_reg, value)?;
                    cpu.regs.write(data_side, other_reg, 0x5566_7788)?;
                    cpu.memory.store(base + 13, 1, 0xff)?;
                    cpu.memory.store(base + 14, 1, 0x55)?;
                    cpu.memory.store(base + 13 * 4, 1, 0xbb)?;
                    cpu.issue()?;
                    assert_eq!(cpu.regs.read(side, base_reg)?, base);
                    if load {
                        cpu.until(BASE + 4)?;
                        assert_eq!(cpu.regs.read(data_side, data_reg)?, 0xff);
                        assert_eq!(cpu.regs.read(data_side, other_reg)?, 0x5566_7788);
                        assert_eq!(cpu.memory.load(base + 13, 1)?, 0xff);
                        assert_eq!(cpu.memory.load(base + 14, 1)?, 0x55);
                    } else {
                        assert_eq!(cpu.memory.load(base + 13, 1)?, u64::from(value & 0xff));
                        assert_eq!(cpu.memory.load(base + 14, 1)?, 0x55);
                        assert_eq!(cpu.memory.load(base + 13 * 4, 1)?, 0xbb);
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_dv_halfword_transfers_use_a5_offset_eight_and_signed_loads()
    -> Result<(), Box<dyn std::error::Error>> {
        // Doff4 with DSZ=3 and sz=1 is the signed halfword form
        // (SPRUFE8B Figure C-8, Table 3-15). 0x0ab4 is STH A3,*A5[8];
        // 0x0abc is LDH A3,*A5[8]. The offset counts halfwords.
        const PACKET: u32 = 0x1181_1f60;
        for load in [false, true] {
            let op = if load { 0x0abc_u32 } else { 0x0ab4 };
            let packet = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, 0xe023_0000];
            let mut data = vec![0_u8; 0x1_1f60];
            data.extend(packet.into_iter().flat_map(u32::to_le_bytes));
            data.resize(0x1_1f80, 0);
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: PACKET,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(false, 5, base)?;
            let reg = op >> 4 & 7;
            let other = reg | 16;
            let value = 0x1122_3344;
            cpu.regs.write(false, reg, value)?;
            cpu.regs.write(false, other, 0x5566_7788)?;
            cpu.memory.store(base + 16, 2, 0x8001)?;
            cpu.memory.store(base + 8, 2, 0x7ffe)?;
            cpu.memory.store(base + 18, 2, 0x5a5a)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 5)?, base);
            if load {
                cpu.until(PACKET + 4)?;
                assert_eq!(cpu.regs.read(false, reg)?, 0xffff_8001);
                assert_eq!(cpu.regs.read(false, other)?, 0x5566_7788);
                assert_eq!(cpu.memory.load(base + 16, 2)?, 0x8001);
                assert_eq!(cpu.memory.load(base + 8, 2)?, 0x7ffe);
            } else {
                assert_eq!(cpu.memory.load(base + 16, 2)?, u64::from(value & 0xffff));
                assert_eq!(cpu.memory.load(base + 8, 2)?, 0x7ffe);
                assert_eq!(cpu.memory.load(base + 18, 2)?, 0x5a5a);
            }
        }
        Ok(())
    }

    #[test]
    fn compact_doff4_rs_extends_only_the_data_register() -> Result<(), Box<dyn std::error::Error>> {
        // 0x0215 is STB A1,*B4[0] and 0x9254 is STH B5,*A4[4].
        // With RS=1 their data registers become A17 and B21 while the
        // base registers stay B4 and A4.
        for (op, dsz, base_side, base_reg, data_side, data_reg, other_reg, offset) in [
            (0x0215_u32, 0_u32, true, 4_u32, false, 17_u32, 1_u32, 0_u32),
            (0x9254, 2, false, 4, true, 21, 5, 8),
        ] {
            let header = 0xe020_0000 | (dsz << 16) | 0x8_0000;
            let packet = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, header];
            let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
            data.resize(128, 0);
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(base_side, base_reg, base)?;
            cpu.regs.write(data_side, data_reg, 0x1122_3344)?;
            cpu.regs.write(data_side, other_reg, 0x5566_7788)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(base_side, base_reg)?, base);
            let width = if dsz == 0 { 1 } else { 2 };
            assert_eq!(
                cpu.memory.load(base + offset, width)?,
                u64::from(0x1122_3344_u32 & ((1 << (8 * width)) - 1)),
                "RS data register not stored for {op:#06x}"
            );
        }
        Ok(())
    }

    #[test]
    fn compact_dstk_0xec8d_loads_a0_from_b15_word_seven() -> Result<(), Box<dyn std::error::Error>>
    {
        // 0xec8d is Dstk LDW A0,*B15[7] (SPRUFE8B Figure C-16):
        // ucst1-0=3, t=0, ucst4-2=1, src/dst=0, ld/st=1, s=1.
        let packet = [0x6c6e_0000 | 0xec8d_u32, 0, 0, 0, 0, 0, 0, 0xe020_0000];
        let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
        data.resize(128, 0);
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(true, 15, base)?;
        cpu.regs.write(false, 0, 0x1111_2222)?;
        cpu.regs.write(true, 0, 0x3333_4444)?;
        cpu.memory.store(base + 4, 4, 0xaaaa_bbbb)?;
        cpu.memory.store(base + 28, 4, 0x1234_5678)?;
        cpu.issue()?;
        cpu.until(BASE + 4)?;
        assert_eq!(cpu.regs.read(false, 0)?, 0x1234_5678);
        assert_eq!(cpu.regs.read(true, 0)?, 0x3333_4444);
        assert_eq!(cpu.regs.read(true, 15)?, base);
        assert_eq!(cpu.memory.load(base + 4, 4)?, 0xaaaa_bbbb);
        assert_eq!(cpu.memory.load(base + 28, 4)?, 0x1234_5678);
        Ok(())
    }

    #[test]
    fn compact_dstk_0xbc6d_uses_b15_word_offset() -> Result<(), Box<dyn std::error::Error>> {
        // 0xbc6d is Dstk LDW B6,*B15[1] (SPRUFE8B Figure C-16), not a
        // Doff4 transfer: bit 10 is set.
        let packet = [0x6c6e_0000 | 0xbc6d_u32, 0, 0, 0, 0, 0, 0, 0xe020_0000];
        let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
        data.resize(128, 0);
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(true, 15, base)?;
        cpu.memory.store(base + 4, 4, 0x1234_5678)?;
        cpu.issue()?;
        cpu.until(BASE + 4)?;
        assert_eq!(cpu.regs.read(true, 6)?, 0x1234_5678);
        Ok(())
    }

    #[test]
    fn compact_doff4_secondary_dsz_selects_size_sign_and_alignment()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0xbac5 is STB B4,*B5[13] with sz=1 (SPRUFE8B Figure C-8).
        // Setting bit 3 makes it the load. Table 3-15 selects the
        // secondary width and signedness from DSZ.
        const BASE_OP: u32 = 0xbac5;
        let cases = [
            (0_u32, 1_usize, false, 13_u32),
            (1, 1, true, 13),
            (2, 2, false, 26),
            (3, 2, true, 26),
            (4, 4, false, 52),
            (5, 1, true, 13),
            (6, 4, false, 52),
            (7, 2, true, 26),
        ];
        for (dsz, width, signed, offset) in cases {
            for (op, is_load) in [(BASE_OP, false), (BASE_OP | 8, true)] {
                let header = 0xe020_0000 | (dsz << 16);
                let mut cpu = Cpu::start(
                    &[0; 160],
                    &Trace {
                        target: BASE,
                        ..Trace::default()
                    },
                )?;
                let base = BASE + 64;
                cpu.regs.write(true, 5, base)?;
                let address = base + offset;
                let raw = 0x8080_8081_u32;
                if is_load {
                    let mask = (1_u64 << (8 * width)) - 1;
                    let value = u64::from(raw) & mask;
                    cpu.memory.store(address, width, value)?;
                    cpu.regs.write(true, 4, 0x5566_7788)?;
                    compact(&mut cpu, op, header)?;
                    let expected = if signed {
                        crate::dsp::reset::engine::signed(raw, 8 * u32::try_from(width)?)
                    } else {
                        u32::try_from(value)?
                    };
                    assert_eq!(cpu.regs.read(true, 4)?, expected, "dsz {dsz} load");
                } else {
                    cpu.regs.write(true, 4, raw)?;
                    compact(&mut cpu, op, header)?;
                    let mask = (1_u64 << (8 * width)) - 1;
                    assert_eq!(
                        cpu.memory.load(address, width)?,
                        u64::from(raw) & mask,
                        "dsz {dsz} store"
                    );
                    assert_eq!(
                        cpu.memory.load(address + u32::try_from(width)?, 1)?,
                        0,
                        "dsz {dsz} store width"
                    );
                }
                assert_eq!(cpu.regs.read(true, 5)?, base, "dsz {dsz} base changed");
            }
        }
        // Halfword and word loads require alignment; DSZ=6 nonaligned
        // words accept any byte address.
        for (dsz, offset, succeeds) in [(2_u32, 26_u32, false), (4, 52, false), (6, 52, true)] {
            let header = 0xe020_0000 | (dsz << 16);
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 65;
            cpu.regs.write(true, 5, base)?;
            cpu.memory.store(base + offset, 4, 0x1234_5678)?;
            if succeeds {
                compact(&mut cpu, BASE_OP | 8, header)?;
                assert_eq!(cpu.regs.read(true, 4)?, 0x1234_5678, "dsz {dsz} load");
            } else {
                assert!(
                    compact(&mut cpu, BASE_OP | 8, header).is_err(),
                    "accepted misaligned dsz {dsz} load"
                );
            }
        }
        // A non-Doff4 form still stops the decoder.
        let mut cpu = Cpu::start(
            &[0; 128],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        assert!(
            compact(&mut cpu, 0x0002, 0xe020_0000).is_err(),
            "accepted non-Doff4 0x0002"
        );
        Ok(())
    }

    #[test]
    fn compact_unaligned_doubleword_offsets_count_bytes() -> Result<(), Box<dyn std::error::Error>>
    {
        // Doff4DW 0x905c and 0x985c use byte offsets +4 and +12.
        // Distinct words at each displacement expose accidental scaling.
        for (op, expected) in [(0x905c_u32, 4), (0x985c, 12)] {
            let packet = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, 0xe024_0000];
            let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
            data.resize(128, 0);
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    table: BASE + 64,
                    ..Trace::default()
                },
            )?;
            cpu.memory
                .store(BASE + 64 + expected, 8, 0x1122_3344_5566_7788)?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(true, 4)?, 0);
            cpu.until(BASE + 4)?; // NOP 4 retires the load.

            assert_eq!(cpu.regs.read(true, 4)?, 0x5566_7788);
            assert_eq!(cpu.regs.read(true, 5)?, 0x1122_3344);
        }
        Ok(())
    }
    #[test]
    fn compact_doff4dw_scales_aligned_offsets_and_keeps_nonaligned_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        // Doff4DW 0x200c loads A1:A0 from *A4[1] (scaled by 8);
        // 0x201c is the nonaligned form with the same unscaled byte
        // offset. 0x314d with RS selects B20:B21 from *B6[1].
        for (op, offset, header, base_bank, base_reg, data_bank, pair) in [
            (
                0x200c_u32,
                8_u32,
                0xe024_0000_u32,
                false,
                4_u32,
                false,
                0_u32,
            ),
            (0x201c, 1, 0xe024_0000, false, 4, false, 0),
            (0x314d, 8, 0xe02c_0000, true, 6, true, 20),
        ] {
            let packet = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, header];
            let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
            data.resize(160, 0);
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(base_bank, base_reg, base)?;
            cpu.memory.store(base + offset, 8, 0x1122_3344_5566_7788)?;
            cpu.issue()?;
            cpu.until(BASE + 4)?;
            assert_eq!(
                cpu.regs.read(data_bank, pair)?,
                0x5566_7788,
                "low word for {op:#06x}"
            );
            assert_eq!(
                cpu.regs.read(data_bank, pair + 1)?,
                0x1122_3344,
                "high word for {op:#06x}"
            );
        }
        // Aligned doublewords require an eight-byte address; the
        // nonaligned form accepts the same base and unscaled offset.
        let mut misaligned = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 65;
        misaligned.regs.write(false, 4, base)?;
        misaligned
            .memory
            .store(base + 8, 8, 0x1122_3344_5566_7788)?;
        assert!(
            compact(&mut misaligned, 0x200c, 0xe024_0000).is_err(),
            "accepted misaligned aligned doubleword"
        );
        assert_eq!(
            misaligned.regs.read(false, 0)?,
            0,
            "queued misaligned doubleword"
        );
        let mut nonaligned = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        nonaligned.regs.write(false, 4, base)?;
        nonaligned
            .memory
            .store(base + 1, 8, 0x1122_3344_5566_7788)?;
        compact(&mut nonaligned, 0x201c, 0xe024_0000)?;
        assert_eq!(
            nonaligned.regs.read(false, 0)?,
            0x5566_7788,
            "nonaligned low word"
        );
        assert_eq!(
            nonaligned.regs.read(false, 1)?,
            0x1122_3344,
            "nonaligned high word"
        );
        Ok(())
    }

    #[test]
    fn compact_dinc_secondary_halfword_sign_extends_and_postincrements()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0x0f3c is LDH *A6++[1],A3 with DSZ=3 (SPRUFE8B Figure C-12).
        for (dsz, expected) in [(2_u32, 0x0000_8081_u32), (3, 0xffff_8081)] {
            let header = 0xe020_0000 | (dsz << 16);
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(false, 6, base)?;
            cpu.memory.store(base, 2, 0x8081)?;
            compact(&mut cpu, 0x0f3c, header)?;
            assert_eq!(cpu.regs.read(false, 3)?, expected, "dsz {dsz} Dinc load");
            assert_eq!(
                cpu.regs.read(false, 6)?,
                base + 2,
                "dsz {dsz} Dinc increment"
            );
        }
        // DSZ=0 is unsigned byte; DSZ=1 and DSZ=5 sign extend.
        for (dsz, expected) in [(0_u32, 0x81_u32), (1, 0xffff_ff81), (5, 0xffff_ff81)] {
            let header = 0xe020_0000 | (dsz << 16);
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(false, 6, base)?;
            cpu.memory.store(base, 1, 0x81)?;
            compact(&mut cpu, 0x0f3c, header)?;
            assert_eq!(
                cpu.regs.read(false, 3)?,
                expected,
                "dsz {dsz} Dinc byte load"
            );
            assert_eq!(
                cpu.regs.read(false, 6)?,
                base + 1,
                "dsz {dsz} Dinc byte increment"
            );
        }
        // RS extends the data register, not the base pointer.
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(false, 6, base)?;
        cpu.regs.write(false, 3, 0)?;
        cpu.memory.store(base, 2, 0x8081)?;
        short(&mut cpu, 0x0f3c, 0xe020_0000 | (3 << 16) | 0x8_0000)?;
        assert_eq!(cpu.regs.read(false, 19)?, 0xffff_8081, "RS Dinc load");
        assert_eq!(cpu.regs.read(false, 6)?, base + 2, "RS Dinc increment");
        assert_eq!(cpu.regs.read(false, 3)?, 0, "RS wrote low register");
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(false, 6, base)?;
        cpu.regs.write(false, 3, 0x1122_3344)?;
        compact(&mut cpu, 0x0f34, 0xe023_0000)?;
        assert_eq!(cpu.memory.load(base, 2)?, 0x3344, "Dinc store value");
        assert_eq!(cpu.regs.read(false, 6)?, base + 2, "Dinc store increment");
        // Halfword alignment is checked before the pointer advances.
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 65;
        cpu.regs.write(false, 6, base)?;
        assert!(
            compact(&mut cpu, 0x0f3c, 0xe022_0000).is_err(),
            "accepted misaligned Dinc halfword"
        );
        assert_eq!(
            cpu.regs.read(false, 6)?,
            base,
            "Dinc advanced on alignment error"
        );
        Ok(())
    }

    #[test]
    fn compact_dinc_0x1ccd_rs_extends_data_register() -> Result<(), Box<dyn std::error::Error>> {
        // 0x1ccd is LDW B4,*B5++[1] (SPRUFE8B Figure C-12). With RS=1
        // the data register becomes B20 while the base stays B5.
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(true, 5, base)?;
        cpu.regs.write(true, 4, 0xdead_beef)?;
        cpu.memory.store(base, 4, 0x1122_3344)?;
        compact(&mut cpu, 0x1ccd, 0xe028_0000)?;
        assert_eq!(cpu.regs.read(true, 20)?, 0x1122_3344, "RS Dinc load");
        assert_eq!(
            cpu.regs.read(true, 4)?,
            0xdead_beef,
            "RS wrote low register"
        );
        assert_eq!(cpu.regs.read(true, 5)?, base + 4, "RS Dinc increment");
        Ok(())
    }

    #[test]
    fn compact_generic_dinc_primary_stores_honor_rs_banks_and_step()
    -> Result<(), Box<dyn std::error::Error>> {
        // SPRUFE8B Figure C-12: bit 12 selects the data bank, bit 0 the
        // pointer bank, and RS extends only the data register. Each form
        // has ucst0=0, so the pointer advances by one word.
        for (op, base_bank, base_reg, data_bank, data_reg) in [
            (0x0c15_u32, true, 4_u32, false, 1_u32),
            (0x0c95, true, 5, false, 1),
            (0x1c14, false, 4, true, 1),
            (0x1c94, false, 5, true, 1),
        ] {
            for rs in [0_u32, 0x8_0000] {
                for dsz in [0_u32, 2] {
                    for prot in [false, true] {
                        let header =
                            0xe020_0000 | rs | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
                        let mut cpu = packet(op, header)?;
                        let base = BASE + 64;
                        let other_base = BASE + 32;
                        let offset = u32::from(rs != 0) * 16;
                        let data = data_reg + offset;
                        let other_data = data_reg + 16 - offset;
                        cpu.regs.write(base_bank, base_reg, base)?;
                        cpu.regs.write(!base_bank, base_reg, other_base)?;
                        cpu.regs.write(data_bank, data, 0x1122_3344)?;
                        cpu.regs.write(data_bank, other_data, 0x5566_7788)?;
                        cpu.memory.store(base, 8, u64::MAX)?;
                        cpu.memory.changes.clear();
                        cpu.issue()?;
                        assert_eq!(cpu.clock, 1, "Dinc store stalled for {op:#06x} prot {prot}");
                        assert_eq!(
                            cpu.memory.load(base, 4)?,
                            0x1122_3344,
                            "Dinc store value for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.memory.changes.len(),
                            4,
                            "Dinc store width for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(base_bank, base_reg)?,
                            base + 4,
                            "Dinc step for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(!base_bank, base_reg)?,
                            other_base,
                            "Dinc changed other pointer for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(data_bank, data)?,
                            0x1122_3344,
                            "Dinc clobbered data for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(data_bank, other_data)?,
                            0x5566_7788,
                            "Dinc clobbered other data for {op:#06x}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_generic_dinc_primary_loads_honor_rs_banks_and_protection()
    -> Result<(), Box<dyn std::error::Error>> {
        // Dinc primary word loads (SPRUFE8B Figure C-12). RS extends
        // the data register, not the postincremented pointer.
        for (op, base_bank, base_reg, data_bank, data_reg) in [
            (0x1c1d_u32, true, 4_u32, true, 1_u32),
            (0x1c9d, true, 5, true, 1),
            (0x0c1d, true, 4, false, 1),
            (0x0c9d, true, 5, false, 1),
            (0x1ccd, true, 5, true, 4),
        ] {
            for rs in [0_u32, 0x8_0000] {
                for dsz in [0_u32, 2] {
                    for prot in [false, true] {
                        let header =
                            0xe020_0000 | rs | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
                        let mut cpu = packet(op, header)?;
                        let base = BASE + 64;
                        let other_base = BASE + 32;
                        let offset = u32::from(rs != 0) * 16;
                        let data = data_reg + offset;
                        let other_data = data_reg + 16 - offset;
                        cpu.regs.write(base_bank, base_reg, base)?;
                        cpu.regs.write(!base_bank, base_reg, other_base)?;
                        cpu.regs.write(data_bank, data, 0x1111_2222)?;
                        cpu.regs.write(data_bank, other_data, 0x3333_4444)?;
                        cpu.regs.write(!data_bank, data, 0x5555_6666)?;
                        cpu.memory.store(base, 4, 0x8000_0001)?;
                        cpu.memory.changes.clear();
                        cpu.issue()?;
                        assert_eq!(
                            cpu.clock,
                            if prot { 5 } else { 1 },
                            "Dinc load timing for {op:#06x} prot {prot}"
                        );
                        assert_eq!(
                            cpu.regs.read(data_bank, data)?,
                            0x1111_2222,
                            "Dinc load retired early for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(base_bank, base_reg)?,
                            base + 4,
                            "Dinc load step for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(!base_bank, base_reg)?,
                            other_base,
                            "Dinc load changed other pointer for {op:#06x}"
                        );
                        assert!(
                            cpu.memory.changes.is_empty(),
                            "Dinc load stored memory for {op:#06x}"
                        );
                        assert_eq!(cpu.loads.len(), 1, "Dinc load not queued for {op:#06x}");
                        cpu.clock = 5;
                        cpu.retire()?;
                        assert_eq!(
                            cpu.regs.read(data_bank, data)?,
                            0x8000_0001,
                            "Dinc load value for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(data_bank, other_data)?,
                            0x3333_4444,
                            "Dinc load clobbered other data for {op:#06x}"
                        );
                        assert_eq!(
                            cpu.regs.read(!data_bank, data)?,
                            0x5555_6666,
                            "Dinc load wrote other bank for {op:#06x}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_generic_doff4_0x13cd_honors_rs_and_protection()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0x13cd is LDBU/LDHU/LDW/LDNW *B7[0],B4|RS (SPRUFE8B
        // Figure C-8, Table 3-15). Bit 12 selects the B data bank and
        // bit 0 the B pointer bank; RS extends only the data register.
        for (dsz, width, raw, expected, base_skew) in [
            (0_u32, 1_usize, 0x81_u32, 0x81_u32, 0_u32),
            (2, 2, 0x8001, 0x8001, 0),
            (4, 4, 0x8000_0001, 0x8000_0001, 0),
            (6, 4, 0x8000_0001, 0x8000_0001, 1),
        ] {
            for rs in [0_u32, 0x8_0000] {
                for prot in [false, true] {
                    let header = 0xe020_0000 | rs | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
                    let mut cpu = packet(0x13cd, header)?;
                    let base = BASE + 64 + base_skew;
                    let other_base = BASE + 32;
                    let offset = u32::from(rs != 0) * 16;
                    let data = 4 + offset;
                    let other_data = 4 + 16 - offset;
                    cpu.regs.write(true, 7, base)?;
                    cpu.regs.write(false, 7, other_base)?;
                    cpu.regs.write(true, data, 0x1111_2222)?;
                    cpu.regs.write(true, other_data, 0x3333_4444)?;
                    cpu.regs.write(false, data, 0x5555_6666)?;
                    let mask = (1_u64 << (8 * width)) - 1;
                    cpu.memory.store(base, width, u64::from(raw) & mask)?;
                    cpu.memory.changes.clear();
                    cpu.issue()?;
                    assert_eq!(
                        cpu.clock,
                        if prot { 5 } else { 1 },
                        "Doff4 load timing for dsz {dsz}"
                    );
                    assert_eq!(
                        cpu.regs.read(true, data)?,
                        0x1111_2222,
                        "Doff4 load retired early for dsz {dsz}"
                    );
                    assert_eq!(
                        cpu.regs.read(true, 7)?,
                        base,
                        "Doff4 changed B7 for dsz {dsz}"
                    );
                    assert_eq!(
                        cpu.regs.read(false, 7)?,
                        other_base,
                        "Doff4 changed A7 for dsz {dsz}"
                    );
                    assert!(
                        cpu.memory.changes.is_empty(),
                        "Doff4 load stored memory for dsz {dsz}"
                    );
                    assert_eq!(cpu.loads.len(), 1, "Doff4 load not queued for dsz {dsz}");
                    cpu.clock = 5;
                    cpu.retire()?;
                    assert_eq!(
                        cpu.regs.read(true, data)?,
                        expected,
                        "Doff4 load value for dsz {dsz}"
                    );
                    assert_eq!(
                        cpu.regs.read(true, other_data)?,
                        0x3333_4444,
                        "Doff4 load clobbered other data for dsz {dsz}"
                    );
                    assert_eq!(
                        cpu.regs.read(false, data)?,
                        0x5555_6666,
                        "Doff4 load wrote A data for dsz {dsz}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_generic_doff4_0x3005_and_0x1875_honor_rs_offsets_and_banks()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0x3005 is STW B0,*B4[1] (DSZ<4) or STDW B0:B1,*B4[1]
        // (DSZ>=4). 0x1875 is STW B7,*B4[8] (DSZ<4) or
        // STNDW B6:B7,*B4[8] (DSZ>=4, unscaled).
        for (op, dsz, width, offset, low, high, base_skew) in [
            (0x3005_u32, 0_u32, 4_usize, 4_u32, 0_u32, None, 0_u32),
            (0x3005, 2, 4, 4, 0, None, 0),
            (0x3005, 4, 8, 8, 0, Some(1), 0),
            (0x1875, 0, 4, 32, 7, None, 0),
            (0x1875, 2, 4, 32, 7, None, 0),
            (0x1875, 4, 8, 8, 6, Some(7), 1),
        ] {
            for rs in [0_u32, 0x8_0000] {
                for prot in [false, true] {
                    let header = 0xe020_0000 | rs | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
                    let mut cpu = packet(op, header)?;
                    let base = BASE + 64 + base_skew;
                    let other_base = BASE + 32;
                    let address = base + offset;
                    let data_offset = u32::from(rs != 0) * 16;
                    let low_reg = low + data_offset;
                    let high_reg = high.map(|reg| reg + data_offset);
                    cpu.regs.write(true, 4, base)?;
                    cpu.regs.write(false, 4, other_base)?;
                    cpu.regs.write(true, low_reg, 0x1122_3344)?;
                    if let Some(reg) = high_reg {
                        cpu.regs.write(true, reg, 0x5566_7788)?;
                    }
                    cpu.regs.write(false, low_reg, 0x99aa_bbcc)?;
                    cpu.memory.store(address, 8, u64::MAX)?;
                    cpu.memory.store(address + 8, 8, u64::MAX)?;
                    cpu.memory.changes.clear();
                    let before = cpu.memory.load(address - 1, 1)?;
                    let after = cpu.memory.load(address + u32::try_from(width)?, 1)?;
                    cpu.issue()?;
                    assert_eq!(cpu.clock, 1, "Doff4 store stalled for {op:#06x} dsz {dsz}");
                    let expected = if high_reg.is_some() {
                        0x5566_7788_1122_3344_u64
                    } else {
                        u64::from(0x1122_3344_u32)
                    };
                    assert_eq!(
                        cpu.memory.load(address, width)?,
                        expected,
                        "Doff4 store value for {op:#06x} dsz {dsz}"
                    );
                    assert_eq!(
                        cpu.memory.changes.len(),
                        width,
                        "Doff4 store width for {op:#06x} dsz {dsz}"
                    );
                    assert_eq!(
                        cpu.memory.load(address - 1, 1)?,
                        before,
                        "Doff4 store overwrote preceding byte for {op:#06x}"
                    );
                    assert_eq!(
                        cpu.memory.load(address + u32::try_from(width)?, 1)?,
                        after,
                        "Doff4 store overwrote following byte for {op:#06x}"
                    );
                    assert_eq!(
                        cpu.regs.read(true, 4)?,
                        base,
                        "Doff4 changed pointer for {op:#06x}"
                    );
                    assert_eq!(
                        cpu.regs.read(false, 4)?,
                        other_base,
                        "Doff4 changed other pointer for {op:#06x}"
                    );
                    assert_eq!(
                        cpu.regs.read(true, low_reg)?,
                        0x1122_3344,
                        "Doff4 clobbered low data for {op:#06x}"
                    );
                    if let Some(reg) = high_reg {
                        assert_eq!(
                            cpu.regs.read(true, reg)?,
                            0x5566_7788,
                            "Doff4 clobbered high data for {op:#06x}"
                        );
                    }
                    assert_eq!(
                        cpu.regs.read(false, low_reg)?,
                        0x99aa_bbcc,
                        "Doff4 clobbered other bank for {op:#06x}"
                    );
                    assert!(cpu.loads.is_empty(), "Doff4 store queued a load");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn compact_high_register_form_keeps_unsupported_dincdw_narrow()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0x0de4 is a generic Dinc word form for DSZ<4, but DincDW
        // (DSZ>=4) is not implemented yet. RS must be accepted for the
        // former and still rejected for the latter.
        let mut cpu = packet(0x0de4, 0xe028_0000)?;
        let base = BASE + 64;
        cpu.regs.write(false, 7, base)?;
        cpu.regs.write(false, 22, 0x1122_3344)?;
        cpu.memory.store(base, 8, u64::MAX)?;
        cpu.memory.changes.clear();
        cpu.issue()?;
        assert_eq!(cpu.memory.load(base, 4)?, 0x1122_3344, "RS Dinc store");
        assert_eq!(cpu.regs.read(false, 7)?, base + 4, "RS Dinc step");
        let mut cpu = packet(0x0de4, 0xe028_0000 | (4 << 16))?;
        let error = cpu.issue().err().context("accepted DincDW with RS")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unsupported compact high-register form"),
            "unexpected DincDW error: {error:#}"
        );
        Ok(())
    }

    #[test]
    fn compact_dinc_primary_word_and_rs() -> Result<(), Box<dyn std::error::Error>> {
        // 0x0c3c is LDW A3,*A4++[1] and 0x0c35 is STW A3,*B4++[1]
        // (SPRUFE8B Figure C-12, sz=0). RS extends only the data register.
        for (op, rs, data_reg, base_bank) in [
            (0x0c3c_u32, 0_u32, 3_u32, false),
            (0x0c35, 0, 3, true),
            (0x0c3c, 0x8_0000, 19, false),
            (0x0c35, 0x8_0000, 19, true),
        ] {
            let header = 0xe020_0000 | rs;
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(base_bank, 4, base)?;
            if op == 0x0c3c {
                cpu.memory.store(base, 4, 0x1122_3344)?;
                if rs == 0 {
                    compact(&mut cpu, op, header)?;
                } else {
                    short(&mut cpu, op, header)?;
                }
                assert_eq!(
                    cpu.regs.read(false, data_reg)?,
                    0x1122_3344,
                    "load rs {rs:#x}"
                );
            } else {
                cpu.regs.write(false, data_reg, 0x5566_7788)?;
                if rs == 0 {
                    compact(&mut cpu, op, header)?;
                } else {
                    short(&mut cpu, op, header)?;
                }
                assert_eq!(cpu.memory.load(base, 4)?, 0x5566_7788, "store rs {rs:#x}");
            }
            assert_eq!(
                cpu.regs.read(base_bank, 4)?,
                base + 4,
                "postincrement rs {rs:#x}"
            );
        }
        // 0x1c15 is the observed high-register Dinc store form.
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(true, 4, base)?;
        cpu.regs.write(true, 17, 0x5566_7788)?;
        compact(&mut cpu, 0x1c15, 0xe020_0000 | 0x8_0000)?;
        assert_eq!(
            cpu.memory.load(base, 4)?,
            0x5566_7788,
            "observed RS Dinc store"
        );
        assert_eq!(
            cpu.regs.read(true, 4)?,
            base + 4,
            "observed RS Dinc increment"
        );
        // ucst0=1 advances by two words.
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(false, 4, base)?;
        cpu.regs.write(false, 3, 0x1122_3344)?;
        compact(&mut cpu, 0x2c34, 0xe020_0000)?;
        assert_eq!(cpu.memory.load(base, 4)?, 0x1122_3344, "Dinc word store");
        assert_eq!(cpu.regs.read(false, 4)?, base + 8, "Dinc word increment");
        Ok(())
    }

    #[test]
    fn compact_dincdw_primary_aligned_nonaligned_and_rs() -> Result<(), Box<dyn std::error::Error>>
    {
        // 0x0d4c is LDDW A4:A5,*A6++[1] and 0x0d54 is
        // STNDW A4:A5,*A6++[1] (SPRUFE8B Figure C-13).
        for dsz in [4_u32, 5, 6, 7] {
            let header = 0xe020_0000 | (dsz << 16);
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(false, 6, base)?;
            cpu.memory.store(base, 8, 0x1122_3344_5566_7788)?;
            compact(&mut cpu, 0x0d4c, header)?;
            assert_eq!(cpu.regs.read(false, 4)?, 0x5566_7788, "dsz {dsz} low word");
            assert_eq!(cpu.regs.read(false, 5)?, 0x1122_3344, "dsz {dsz} high word");
            assert_eq!(cpu.regs.read(false, 6)?, base + 8, "dsz {dsz} increment");
        }
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 65;
        cpu.regs.write(false, 6, base)?;
        cpu.regs.write(false, 4, 0x5566_7788)?;
        cpu.regs.write(false, 5, 0x1122_3344)?;
        compact(&mut cpu, 0x0d54, 0xe024_0000)?;
        assert_eq!(
            cpu.memory.load(base, 8)?,
            0x1122_3344_5566_7788,
            "nonaligned store"
        );
        assert_eq!(cpu.regs.read(false, 6)?, base + 8, "nonaligned increment");
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(false, 4, base)?;
        cpu.memory.store(base, 8, 0x1122_3344_5566_7788)?;
        compact(&mut cpu, 0x3c2c, 0xe02c_0000)?;
        assert_eq!(cpu.regs.read(true, 18)?, 0x5566_7788, "RS low word");
        assert_eq!(cpu.regs.read(true, 19)?, 0x1122_3344, "RS high word");
        assert_eq!(cpu.regs.read(false, 4)?, base + 16, "RS increment");
        Ok(())
    }

    #[test]
    fn compact_doff4_primary_word_transfers_scale_offsets_and_honor_rs()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0x206c is LDW A6,*A4[1] and 0x2064 is STW A6,*A4[1]
        // (SPRUFE8B Figure C-8, sz=0). The offset counts words.
        for (op, data_reg) in [(0x206c_u32, 6_u32), (0x2064, 6)] {
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(false, 4, base)?;
            cpu.memory.store(base, 4, 0xaaaa_bbbb)?;
            cpu.memory.store(base + 4, 4, 0x1122_3344)?;
            cpu.memory.store(base + 8, 4, 0xcccc_dddd)?;
            if op == 0x206c {
                compact(&mut cpu, op, 0xe020_0000)?;
                assert_eq!(cpu.regs.read(false, data_reg)?, 0x1122_3344, "load");
            } else {
                cpu.regs.write(false, data_reg, 0x5566_7788)?;
                compact(&mut cpu, op, 0xe020_0000)?;
                assert_eq!(cpu.memory.load(base + 4, 4)?, 0x5566_7788, "store");
            }
            assert_eq!(cpu.regs.read(false, 4)?, base, "base changed");
            assert_eq!(cpu.memory.load(base, 4)?, 0xaaaa_bbbb, "adjacent low");
            assert_eq!(cpu.memory.load(base + 8, 4)?, 0xcccc_dddd, "adjacent high");
        }
        // 0x0034 is STW A3,*A4[0] and 0x00cc is LDW A4,*A5[0].
        // With RS=1 their data registers become A19 and A20.
        for (op, base_reg, data_reg, load) in
            [(0x0034_u32, 4_u32, 19_u32, false), (0x00cc, 5, 20, true)]
        {
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(false, base_reg, base)?;
            if load {
                cpu.memory.store(base, 4, 0x1122_3344)?;
                compact(&mut cpu, op, 0xe028_0000)?;
                assert_eq!(cpu.regs.read(false, data_reg)?, 0x1122_3344, "RS load");
            } else {
                cpu.regs.write(false, data_reg, 0x5566_7788)?;
                compact(&mut cpu, op, 0xe028_0000)?;
                assert_eq!(cpu.memory.load(base, 4)?, 0x5566_7788, "RS store");
            }
            assert_eq!(cpu.regs.read(false, base_reg)?, base, "RS base changed");
        }
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 65;
        cpu.regs.write(false, 4, base)?;
        cpu.regs.write(false, 6, 0x5566_7788)?;
        assert!(
            compact(&mut cpu, 0x206c, 0xe020_0000).is_err(),
            "accepted misaligned primary word load"
        );
        assert_eq!(
            cpu.regs.read(false, 6)?,
            0x5566_7788,
            "changed destination on error"
        );
        Ok(())
    }

    #[test]
    fn compact_dv_0x023d_loads_unsigned_halfword() -> Result<(), Box<dyn std::error::Error>> {
        // 0x023d is LDHU *B4[0],A3 in the DV receive path (DSZ=2).
        let mut cpu = Cpu::start(
            &[0; 160],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(true, 4, base)?;
        cpu.memory.store(base, 2, 0x8081)?;
        compact(&mut cpu, 0x023d, 0xe022_0000)?;
        assert_eq!(cpu.regs.read(false, 3)?, 0x8081, "DV halfword load");
        assert_eq!(cpu.regs.read(true, 4)?, base, "DV base changed");
        Ok(())
    }

    #[test]
    fn compact_dstk_0xbf4d_loads_b4_from_b15_word_25() -> Result<(), Box<dyn std::error::Error>> {
        let packet = [0x6c6e_0000 | 0xbf4d_u32, 0, 0, 0, 0, 0, 0, 0xe020_0000];
        let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
        data.resize(256, 0);
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        let base = BASE + 64;
        cpu.regs.write(true, 15, base)?;
        cpu.memory.store(base + 25 * 4, 4, 0x1234_5678)?;
        cpu.issue()?;
        cpu.until(BASE + 4)?;
        assert_eq!(cpu.regs.read(true, 4)?, 0x1234_5678, "Dstk load value");
        assert_eq!(cpu.regs.read(true, 15)?, base, "Dstk changed B15");
        Ok(())
    }

    #[test]
    fn compact_dstk_0xac25_and_0xac2d_use_b15_word_one_and_rs()
    -> Result<(), Box<dyn std::error::Error>> {
        // 0xac25 is Dstk STW A2,*B15[1] and 0xac2d is the LDW load
        // (SPRUFE8B Figure C-16): ucst1-0=1, t=0, ucst4-2=0,
        // src/dst=2, s=1. RS extends only the data register.
        for (op, load, rs, data_reg) in [
            (0xac25_u32, false, 0_u32, 2_u32),
            (0xac25, false, 0x8_0000, 18),
            (0xac2d, true, 0, 2),
            (0xac2d, true, 0x8_0000, 18),
        ] {
            let header = 0xe020_0000 | rs;
            let packet = [0x6c6e_0000 | op, 0, 0, 0, 0, 0, 0, header];
            let mut data: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
            data.resize(128, 0);
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 64;
            cpu.regs.write(true, 15, base)?;
            cpu.regs.write(false, 2, 0x8899_aabb)?;
            cpu.regs.write(false, 18, 0xccdd_eeff)?;
            cpu.regs.write(true, 2, 0x5555_aaaa)?;
            cpu.regs.write(true, 18, 0xaaaa_5555)?;
            cpu.memory.store(base, 4, 0x1111_2222)?;
            cpu.memory.store(base + 4, 4, 0x8000_8001)?;
            cpu.memory.store(base + 8, 4, 0x3333_4444)?;
            cpu.issue()?;
            if load {
                let initial = if rs == 0 { 0x8899_aabb } else { 0xccdd_eeff };
                assert_eq!(
                    cpu.regs.read(false, data_reg)?,
                    initial,
                    "Dstk load retired before four delay slots"
                );
                cpu.until(BASE + 4)?;
                assert_eq!(
                    cpu.regs.read(false, data_reg)?,
                    0x8000_8001,
                    "Dstk load rs {rs:#x}"
                );
            } else {
                let value = if rs == 0 { 0x8899_aabb } else { 0xccdd_eeff };
                assert_eq!(
                    cpu.memory.load(base + 4, 4)?,
                    value,
                    "Dstk store rs {rs:#x}"
                );
            }
            assert_eq!(cpu.regs.read(true, 15)?, base, "Dstk changed B15");
            assert_eq!(cpu.memory.load(base, 4)?, 0x1111_2222, "Dstk low neighbor");
            assert_eq!(
                cpu.memory.load(base + 8, 4)?,
                0x3333_4444,
                "Dstk high neighbor"
            );
            assert_eq!(cpu.regs.read(true, 2)?, 0x5555_aaaa, "Dstk changed B2");
            assert_eq!(cpu.regs.read(true, 18)?, 0xaaaa_5555, "Dstk changed B18");
            let (untouched, expected) = if rs == 0 {
                (18, 0xccdd_eeff)
            } else {
                (2, 0x8899_aabb)
            };
            assert_eq!(
                cpu.regs.read(false, untouched)?,
                expected,
                "Dstk wrote the wrong register"
            );
        }
        Ok(())
    }

    #[test]
    fn compact_dstk_0xac25_rejects_misaligned_b15_and_non_dstk()
    -> Result<(), Box<dyn std::error::Error>> {
        // Word addresses must be aligned on word boundaries.
        for op in [0xac25_u32, 0xac2d] {
            let mut cpu = Cpu::start(
                &[0; 160],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            let base = BASE + 65;
            cpu.regs.write(true, 15, base)?;
            cpu.regs.write(false, 2, 0x1122_3344)?;
            cpu.memory.store(base + 4, 4, 0xaaaa_bbbb)?;
            assert!(
                compact(&mut cpu, op, 0xe020_0000).is_err(),
                "accepted misaligned Dstk {op:#06x}"
            );
            assert_eq!(
                cpu.regs.read(false, 2)?,
                0x1122_3344,
                "misaligned Dstk changed A2"
            );
            assert_eq!(
                cpu.memory.load(base + 4, 4)?,
                0xaaaa_bbbb,
                "misaligned Dstk changed memory"
            );
        }
        // Dstk fixes bit 0 (s) at one; 0xac24 is not this form.
        let mut cpu = Cpu::start(
            &[0; 128],
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        assert!(
            compact(&mut cpu, 0xac24, 0xe020_0000).is_err(),
            "accepted non-Dstk 0xac24"
        );
        Ok(())
    }
}
