// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Synthetic C674x packets for the V1.03 ready queue and task switch.

use super::{BASE, cpu};
use anyhow::{Context as _, Result};

// LMBD.L1 1,A3,A5 at 0x11823E08 searches from the most significant bit.
const LMBD_ONE: u32 = (5 << 23) | (3 << 18) | (1 << 13) | 0xd58;

#[test]
fn lmbd_returns_the_distance_to_the_requested_bit() -> Result<(), Box<dyn std::error::Error>> {
    let zero = LMBD_ONE & !(1 << 13);
    for (mask, to_one, to_zero) in [
        (0, 32, 0),
        (1, 31, 0),
        (0x1f, 27, 0),
        (0xe000_0001, 0, 3),
        (u32::MAX, 0, 32),
    ] {
        let mut dsp = cpu(&[LMBD_ONE, zero, 0, 0, 0, 0, 0, 0])?;
        dsp.regs.write(false, 3, mask)?;
        dsp.issue()?;
        assert_eq!(dsp.regs.read(false, 5)?, to_one);
        dsp.issue()?;
        assert_eq!(dsp.regs.read(false, 5)?, to_zero);
    }
    Ok(())
}

#[test]
fn compact_data_size_is_independent_of_layout_and_parallel_bits()
-> Result<(), Box<dyn std::error::Error>> {
    // Slot 2 contains two compact instructions. The p-bit in the
    // low half makes the instruction in the high half issue with it.
    for (dsz, pair) in [(0, 0x1df2_6682), (2, 0x1df2_120d), (4, 0x1df2_0154)] {
        let header = 0xe080_0010 | (dsz << 16);
        let mut dsp = cpu(&[0, 0, pair, 3 << 13, 0, 0, 0, header, 0xabcd, 0xffff])?;
        dsp.pc = BASE + 8;
        dsp.regs.write(true, 4, BASE + 32)?;
        dsp.regs.write(false, 6, BASE + 32)?;
        dsp.regs.write(false, 5, 2)?;
        dsp.issue()?;
        assert_eq!(dsp.regs.read(false, 3)?, 248);
        assert_eq!(dsp.pc, BASE + 12);
        match dsz {
            0 => assert_eq!(dsp.regs.read(false, 5)?, 16),
            2 => {
                dsp.issue()?; // NOP 4
                dsp.issue()?;
                assert_eq!(dsp.regs.read(true, 0)?, 0xabcd);
            }
            _ => assert_eq!(dsp.memory.load(BASE + 32, 8)?, 2 << 32),
        }
    }
    for flags in [1 << 16, 3 << 16, 5 << 16, 7 << 16] {
        let mut dsp = cpu(&[0x1df2_6682, 0, 0, 0, 0, 0, 0, 0xe020_0000 | flags])?;
        assert!(dsp.issue().is_err(), "accepted flags {flags:#x}");
    }
    // Both compact halves are Ssh5/S2sh forms, so SAT=1 is modeled.
    let mut dsp = cpu(&[0x1df2_6682, 0, 0, 0, 0, 0, 0, 0xe020_4000])?;
    dsp.issue()?;
    Ok(())
}

#[test]
fn extu_uses_both_immediate_shifts_and_the_local_register_bank()
-> Result<(), Box<dyn std::error::Error>> {
    // At 0x8000312C the two shifts are both 25. Other startup
    // packets extract a low halfword or scale a two-bit value by 8.
    for (left, right, expected) in [(25, 25, 0x4e), (16, 16, 0xabce), (30, 27, 16)] {
        for side in [0, 2] {
            let op = (5 << 23) | (4 << 18) | (left << 13) | (right << 8) | 8 | side;
            let mut dsp = cpu(&[op, 0, 0, 0, 0, 0, 0, 0])?;
            dsp.regs.write(side != 0, 4, 0xf123_abce)?;
            dsp.issue()?;
            assert_eq!(dsp.regs.read(side != 0, 5)?, expected);
        }
    }
    Ok(())
}

#[test]
fn scheduler_pointer_arithmetic_selects_the_right_bank_and_scale()
-> Result<(), Box<dyn std::error::Error>> {
    // ADDAW A3,5,A7 and ADDAD B6,1,B4. Bit 12 is set on both,
    // but the pointers remain in the destination bank.
    let words = (7 << 23) | (3 << 18) | (5 << 13) | 0x1d40;
    let doubleword = (4 << 23) | (6 << 18) | (1 << 13) | 0x1ec2;
    let sub = (4 << 23) | (30 << 18) | (7 << 13) | 0x12fa; // SUB.L2X A7,B30,B4
    let addk = (4 << 23) | (0xffe0 << 7) | 0x52; // ADDK.S2 -32,B4
    let mut dsp = cpu(&[words | 1, doubleword, sub, addk, 0, 0, 0, 0])?;
    dsp.regs.write(false, 3, BASE)?;
    dsp.regs.write(true, 6, BASE + 4)?;
    dsp.regs.write(true, 30, BASE + 8)?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 7)?, BASE + 20);
    assert_eq!(dsp.regs.read(true, 4)?, BASE + 12);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 4)?, 12);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 4)?, (-20_i32).cast_unsigned());
    Ok(())
}

#[test]
fn byte_transfers_distinguish_signed_and_unsigned_loads() -> Result<(), Box<dyn std::error::Error>>
{
    // LDBU at 0x80003114 and LDB at 0x11828A60 use separate
    // encodings. Setting the packet's load-delay bit waits for both.
    for (kind, expected) in [(1, 0x80), (2, 0xffff_ff80)] {
        let op = (3 << 23) | (4 << 18) | (kind << 4) | 0x204;
        let mut dsp = cpu(&[op, 0, 0, 0, 0, 0, 0, 0xe010_0000, 0x1122_8033])?;
        dsp.regs.write(false, 4, BASE + 33)?;
        dsp.issue()?;
        assert_eq!(dsp.clock, 5);
        dsp.issue()?;
        assert_eq!(dsp.regs.read(false, 3)?, expected);
    }
    Ok(())
}

#[test]
fn highest_ready_bit_selects_an_eight_byte_queue_head() -> Result<(), Box<dyn std::error::Error>> {
    // Shift the leading-bit distance left by three and subtract it
    // from 248 (31 * 8), then add the queue base in A4. The two
    // middle words are compact pairs. LDW reads the selected link.
    let mut image = vec![
        LMBD_ONE,
        0x1df2_6682,
        0x81b0_6ab0,
        (4 << 23) | (3 << 18) | 0x264,
        3 << 13, // NOP 4
        0,
        0,
        0xe0c0_0000,
    ];
    let heads = BASE + 32;
    for index in 0..16 {
        image.extend([0x1000 + index, 0x2000 + index]);
    }
    for (mask, priority) in [(1, 0), (0b1010, 3), (0x1f, 4), (0x8001, 15)] {
        let mut dsp = cpu(&image)?;
        dsp.regs.write(false, 3, mask)?;
        dsp.regs.write(false, 4, heads)?;
        for _ in 0..5 {
            dsp.issue()?;
        }
        assert_eq!(dsp.regs.read(false, 3)?, heads + priority * 8);
        for _ in 0..3 {
            dsp.issue()?;
        }
        assert_eq!(dsp.regs.read(false, 4)?, 0x1000 + priority);
    }
    Ok(())
}

// The scheduler pairs LDW.D1 *+A0[index],An with LDW.D2 *+B15[index],Bn.
const fn load_a(reg: u32, index: u32) -> u32 {
    (reg << 23) | (index << 13) | 0x264
}

const fn load_b(reg: u32, index: u32) -> u32 {
    load_a(reg, index) | (15 << 18) | 0x82
}

#[test]
fn restore_uses_the_saved_branch_and_exposes_the_frame_at_entry()
-> Result<(), Box<dyn std::error::Error>> {
    // Model the switch at 0x11825D80 with unique values for every
    // frame word. Reorder the independent register pairs and keep
    // the original offsets and latencies.
    let mut image = vec![0x1796_bc4d]; // LDW *+B15[1],B4 || MV B15,A0
    for (reg, a, b) in [(11, 3, 5), (10, 2, 4), (13, 7, 9), (12, 6, 8)] {
        if reg == 12 {
            image.push(0xe020_0001); // compact pair in slot 0 of packet 1
        }
        image.extend([load_a(reg, a) | 1, load_b(reg, b)]);
    }
    let branch_b4 = (4 << 18) | 0x362;
    let increment = 8 << 9; // pre-increment B15 by twelve words
    image.extend([
        branch_b4 | 1,
        load_b(14, 10) & !2, // destination A14
        load_a(15, 11) | 1,
        load_b(3, 12) | increment,
        3 << 13, // NOP 4 finishes the five branch delay slots
        0,
    ]);
    let target = BASE + 64;
    image.extend([(9 << 23) | (3 << 18) | 0x10a0, 0, 0, 0, 0, 0, 0, 0]); // MV B3,A9
    let sp = BASE + 96;
    image.extend((0..18).map(|slot| 0x5000 + slot));
    let mut dsp = cpu(&image)?;
    dsp.memory.store(sp + 4, 4, u64::from(target))?;
    dsp.regs.write(true, 15, sp)?;
    dsp.regs.write(true, 4, BASE)?;
    for _ in 0..5 {
        dsp.issue()?;
    }
    assert_eq!(dsp.regs.read(false, 0)?, sp);
    assert_eq!(dsp.regs.read(true, 4)?, BASE);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 4)?, target);
    dsp.issue()?;
    dsp.issue()?;
    assert_eq!((dsp.pc, dsp.clock), (target, 11));
    assert_eq!(dsp.regs.read(true, 3)?, 0);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 9)?, 0x500c);
    assert_eq!(dsp.regs.read(true, 15)?, sp + 48);
    for (bank, reg, slot) in [
        (false, 10, 2),
        (false, 11, 3),
        (true, 10, 4),
        (true, 11, 5),
        (false, 12, 6),
        (false, 13, 7),
        (true, 12, 8),
        (true, 13, 9),
        (false, 14, 10),
        (false, 15, 11),
        (true, 3, 12),
    ] {
        assert_eq!(dsp.regs.read(bank, reg)?, 0x5000 + slot);
    }
    assert!(
        dsp.loads.is_empty() && dsp.branches.is_empty(),
        "pending restore"
    );
    Ok(())
}

#[test]
fn addkpc_takes_a_signed_seven_bit_offset_from_the_fetch_base()
-> Result<(), Box<dyn std::error::Error>> {
    for (encoded, expected) in [(32, BASE + 128), (64, BASE - 256), (127, BASE - 4)] {
        let op = (17 << 23) | (encoded << 16) | (4 << 13) | 0x162;
        let mut dsp = cpu(&[0, 0, 0, op, 0, 0, 0, 0])?;
        dsp.pc = BASE + 12;
        dsp.issue()?;
        assert_eq!(dsp.regs.read(true, 17)?, expected);
        assert_eq!(dsp.regs.read(true, 3)?, 0);
        assert_eq!(dsp.clock, 5);
    }
    Ok(())
}

#[test]
fn protected_compact_loads_retire_before_the_next_packet() -> Result<(), Box<dyn std::error::Error>>
{
    for (op, flags, reg, expected) in [
        (0x120d, 0x2_0000, 0, 0xabcd),
        (0x13cd, 0, 4, 0xcd),
        (0x13cd, 0x2_0000, 4, 0xabcd),
        (0x13cd, 0x4_0000, 4, 0x1234_abcd),
        (0x13cd, 0x6_0000, 4, 0x1234_abcd),
        (0x10fd, 0x4_0000, 6, 0x1234_abcd),
        (0x5277, 0x8_0000, 4, 0x1234_abcd), // Dpp ignores RS
    ] {
        let header = 0xe030_0000 | flags;
        let mut dsp = cpu(&[
            0x0c6e_0000 | op,
            0,
            0,
            0,
            0,
            0,
            0,
            header,
            0x1234_abcd,
            0x7654,
        ])?;
        for pointer in [4, 5, 7] {
            dsp.regs.write(true, pointer, BASE + 32)?;
        }
        dsp.regs.write(true, 15, BASE + 28)?;
        dsp.issue()?;
        assert_eq!(dsp.clock, 5);
        dsp.issue()?;
        assert_eq!(dsp.regs.read(true, reg)?, expected);
        if op == 0x10fd {
            assert_eq!(dsp.regs.read(true, 7)?, 0x7654);
        }
    }
    Ok(())
}

#[test]
fn compact_doff4_secondary_widths_load_words_and_nonaligned_words()
-> Result<(), Box<dyn std::error::Error>> {
    // 0x13cd and 0x03cd are Doff4 secondary loads from *B7[0]
    // (SPRUFE8B Figure C-8, Table 3-15). DSZ=2 is an unsigned
    // halfword, DSZ=4 an aligned word, and DSZ=6 a nonaligned word.
    // Bit 12 selects the B or A data bank while bit 0 keeps the B
    // pointer bank.
    for (op, data_bank, other_bank) in [(0x13cd_u32, true, false), (0x03cd, false, true)] {
        for (dsz, offset, width, raw, expected) in [
            (2_u32, 0_u32, 2_usize, 0x8001_u32, 0x0000_8001_u32),
            (4, 0, 4, 0x8000_0001, 0x8000_0001),
            (6, 1, 4, 0x8000_0001, 0x8000_0001),
        ] {
            for prot in [false, true] {
                let header = 0xe020_0000 | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
                let mut words = [0_u32; 64];
                words[0] = op;
                words[7] = header;
                let mut dsp = cpu(&words)?;
                let base = BASE + 64 + offset;
                dsp.regs.write(false, 7, BASE + 32)?;
                dsp.regs.write(true, 7, base)?;
                dsp.regs.write(data_bank, 4, 0x1111_2222)?;
                dsp.regs.write(other_bank, 4, 0x3333_4444)?;
                let value = u64::from(raw) & ((1_u64 << (8 * width)) - 1);
                dsp.memory.store(base, width, value)?;
                dsp.memory.changes.clear();
                dsp.issue()?;
                assert_eq!(dsp.clock, if prot { 5 } else { 1 });
                assert_eq!(
                    dsp.regs.read(data_bank, 4)?,
                    0x1111_2222,
                    "load retired too early"
                );
                assert_eq!(dsp.regs.read(false, 7)?, BASE + 32, "Doff4 changed A7");
                assert_eq!(dsp.regs.read(true, 7)?, base, "Doff4 changed B7");
                assert_eq!(
                    dsp.regs.read(other_bank, 4)?,
                    0x3333_4444,
                    "load wrote the other data bank"
                );
                assert!(dsp.memory.changes.is_empty(), "load stored memory");
                assert_eq!(dsp.loads.len(), 1, "load not queued");
                dsp.clock = 5;
                dsp.retire()?;
                assert_eq!(
                    dsp.regs.read(data_bank, 4)?,
                    expected,
                    "wrong loaded value for {op:#06x} DSZ {dsz}"
                );
                assert_eq!(dsp.regs.read(false, 7)?, BASE + 32, "Doff4 changed A7");
                assert_eq!(dsp.regs.read(true, 7)?, base, "Doff4 changed B7");
                assert!(dsp.loads.is_empty(), "load not retired");
            }
        }
    }
    // DSZ=4 requires a word-aligned address; DSZ=6 accepts any byte.
    for (dsz, offset, succeeds) in [(4_u32, 1_u32, false), (6, 1, true)] {
        let mut words = [0_u32; 64];
        words[0] = 0x13cd;
        words[7] = 0xe020_0000 | (dsz << 16);
        let mut dsp = cpu(&words)?;
        let base = BASE + 64 + offset;
        dsp.regs.write(false, 7, BASE + 32)?;
        dsp.regs.write(true, 7, base)?;
        dsp.regs.write(true, 4, 0x1111_2222)?;
        dsp.memory.store(BASE + 64, 8, 0x1122_3344_5566_7788)?;
        dsp.memory.changes.clear();
        if succeeds {
            dsp.issue()?;
            dsp.clock = 5;
            dsp.retire()?;
            assert_eq!(dsp.regs.read(true, 4)?, 0x4455_6677, "LDNW wrong value");
            assert_eq!(dsp.regs.read(true, 7)?, base, "LDNW changed B7");
            assert!(dsp.memory.changes.is_empty(), "LDNW stored memory");
        } else {
            let error = dsp.issue().err().context("accepted misaligned LDW")?;
            assert!(
                error.root_cause().to_string().contains("misaligned DSP"),
                "unexpected error for DSZ {dsz}: {error:#}"
            );
            assert_eq!(
                dsp.regs.read(true, 4)?,
                0x1111_2222,
                "misaligned load wrote B4"
            );
            assert_eq!(
                dsp.regs.read(false, 7)?,
                BASE + 32,
                "misaligned load changed A7"
            );
            assert_eq!(dsp.regs.read(true, 7)?, base, "misaligned load changed B7");
            assert!(
                dsp.memory.changes.is_empty(),
                "misaligned load stored memory"
            );
            assert!(dsp.loads.is_empty(), "misaligned load queued");
        }
    }
    Ok(())
}

#[test]
fn compact_doff4_secondary_signed_widths_sign_extend_at_allowed_packets()
-> Result<(), Box<dyn std::error::Error>> {
    // Fetch admits DSZ=3 and DSZ=5 only at specific packets
    // (SPRUFE8B Table 3-15). At those packets 0x13cd is LDH and LDB,
    // which sign-extend into B4.
    for (pc, dsz, width, raw, expected) in [
        (0x1182_1a20_u32, 3_u32, 2_usize, 0x8001_u32, 0xffff_8001_u32),
        (0x1181_d8c0, 5, 1, 0x80, 0xffff_ff80),
    ] {
        let size = usize::try_from(pc - BASE)? + 64;
        let mut words = vec![0_u32; size / 4];
        let slot = usize::try_from((pc - BASE) / 4)?;
        *words.get_mut(slot).context("signed load slot")? = 0x13cd;
        *words.get_mut(slot + 7).context("signed load header")? = 0xe020_0000 | (dsz << 16);
        let mut dsp = cpu(&words)?;
        dsp.pc = pc;
        dsp.regs.write(false, 7, BASE + 32)?;
        dsp.regs.write(true, 7, BASE + 64)?;
        dsp.regs.write(true, 4, 0x1111_2222)?;
        dsp.memory.store(BASE + 64, width, u64::from(raw))?;
        dsp.memory.changes.clear();
        dsp.issue()?;
        assert_eq!(dsp.clock, 1);
        assert_eq!(
            dsp.regs.read(true, 4)?,
            0x1111_2222,
            "signed load retired too early"
        );
        assert_eq!(dsp.regs.read(true, 7)?, BASE + 64, "Doff4 changed B7");
        assert!(dsp.memory.changes.is_empty(), "signed load stored memory");
        assert_eq!(dsp.loads.len(), 1, "signed load not queued");
        dsp.clock = 5;
        dsp.retire()?;
        assert_eq!(dsp.regs.read(true, 4)?, expected, "wrong sign extension");
    }
    Ok(())
}

#[test]
fn compact_doff4dw_stores_scale_aligned_offsets_and_keep_nonaligned_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    // Doff4DW (SPRUFE8B Figure C-9) stores an even register pair.
    // Aligned offsets scale by eight; nonaligned offsets are bytes.
    // 0x0034/0x0874/0x0834/0x0035 are STNDW, 0x2004 is STDW.
    for (op, dsz, rs, ptr_bank, ptr_reg, data_bank, low, high, base_skew, addr_offset) in [
        (
            0x0034_u32, 4_u32, 0_u32, false, 4_u32, false, 2_u32, 3_u32, 1_u32, 0_u32,
        ),
        (0x0034, 6, 0, false, 4, false, 2, 3, 1, 0),
        (0x0874, 6, 0, false, 4, false, 6, 7, 0, 8),
        (0x2004, 4, 0, false, 4, false, 0, 1, 0, 8),
        (0x2004, 6, 0, false, 4, false, 0, 1, 0, 8),
        (0x0834, 6, 0x8_0000, false, 4, false, 18, 19, 0, 8),
        (0x0035, 4, 0x8_0000, true, 4, false, 18, 19, 0, 0),
    ] {
        let header = 0xe020_0000 | rs | (dsz << 16);
        let mut words = [0_u32; 64];
        words[0] = op;
        words[7] = header;
        let mut dsp = cpu(&words)?;
        let base = BASE + 64 + base_skew;
        let address = base + addr_offset;
        dsp.regs.write(ptr_bank, ptr_reg, base)?;
        let other_ptr_bank = !ptr_bank;
        dsp.regs.write(other_ptr_bank, ptr_reg, BASE + 32)?;
        dsp.regs.write(data_bank, low, 0x1122_3344)?;
        dsp.regs.write(data_bank, high, 0x5566_7788)?;
        dsp.memory.store(BASE + 64, 8, u64::MAX)?;
        dsp.memory.store(BASE + 72, 8, u64::MAX)?;
        dsp.memory.changes.clear();
        let before = dsp.memory.load(address - 1, 1)?;
        let after = dsp.memory.load(address + 8, 1)?;
        dsp.issue()?;
        assert_eq!(dsp.clock, 1, "Doff4DW store stalled");
        assert_eq!(
            dsp.memory.load(address, 8)?,
            0x5566_7788_1122_3344,
            "wrong doubleword for {op:#06x}"
        );
        assert_eq!(
            dsp.memory.changes.len(),
            8,
            "wrong store width for {op:#06x}"
        );
        assert_eq!(
            dsp.memory.load(address - 1, 1)?,
            before,
            "store overwrote preceding byte"
        );
        assert_eq!(
            dsp.memory.load(address + 8, 1)?,
            after,
            "store overwrote following byte"
        );
        assert_eq!(
            dsp.regs.read(ptr_bank, ptr_reg)?,
            base,
            "Doff4DW changed its pointer"
        );
        assert_eq!(
            dsp.regs.read(other_ptr_bank, ptr_reg)?,
            BASE + 32,
            "Doff4DW changed the other pointer bank"
        );
        assert_eq!(
            dsp.regs.read(data_bank, low)?,
            0x1122_3344,
            "store clobbered low register"
        );
        assert_eq!(
            dsp.regs.read(data_bank, high)?,
            0x5566_7788,
            "store clobbered high register"
        );
        assert!(dsp.loads.is_empty(), "store queued a load");
    }
    Ok(())
}

#[test]
fn compact_doff4dw_stores_reject_misalignment_and_ignore_protection()
-> Result<(), Box<dyn std::error::Error>> {
    // Aligned Doff4DW stores require eight-byte alignment.
    for dsz in [4_u32, 6] {
        let mut words = [0_u32; 64];
        words[0] = 0x2004;
        words[7] = 0xe020_0000 | (dsz << 16);
        let mut dsp = cpu(&words)?;
        let base = BASE + 65;
        dsp.regs.write(false, 4, base)?;
        dsp.regs.write(false, 0, 0x1122_3344)?;
        dsp.regs.write(false, 1, 0x5566_7788)?;
        dsp.memory.store(BASE + 64, 8, u64::MAX)?;
        dsp.memory.changes.clear();
        let error = dsp.issue().err().context("accepted misaligned STDW")?;
        assert!(
            error.root_cause().to_string().contains("misaligned DSP"),
            "unexpected error for DSZ {dsz}: {error:#}"
        );
        assert_eq!(
            dsp.regs.read(false, 4)?,
            base,
            "misaligned store changed A4"
        );
        assert!(
            dsp.memory.changes.is_empty(),
            "misaligned store wrote memory"
        );
        assert!(dsp.loads.is_empty(), "misaligned store queued a load");
    }
    // PROT adds cycles only to loads, so a protected store still issues in one cycle.
    let mut words = [0_u32; 64];
    words[0] = 0x0034;
    words[7] = 0xe020_0000 | (4 << 16) | 0x10_0000;
    let mut dsp = cpu(&words)?;
    dsp.regs.write(false, 4, BASE + 64)?;
    dsp.regs.write(false, 2, 0x1122_3344)?;
    dsp.regs.write(false, 3, 0x5566_7788)?;
    dsp.issue()?;
    assert_eq!(dsp.clock, 1, "protected store stalled");
    assert_eq!(dsp.memory.load(BASE + 64, 8)?, 0x5566_7788_1122_3344);
    Ok(())
}

#[test]
fn compact_doff4dw_loads_scale_or_keep_offsets_and_honor_protection()
-> Result<(), Box<dyn std::error::Error>> {
    // 0x200c is LDDW A1:A0,*A4[1] (scaled by eight), 0x201c is
    // LDNDW A1:A0,*A4[1] (unscaled byte), and 0x314d with RS is
    // LDDW B20:B21,*B6[1] (SPRUFE8B Figure C-9).
    for (op, dsz, rs, ptr_bank, ptr_reg, data_bank, pair, base_skew, addr_offset) in [
        (
            0x200c_u32, 4_u32, 0_u32, false, 4_u32, false, 0_u32, 0_u32, 8_u32,
        ),
        (0x201c, 4, 0, false, 4, false, 0, 1, 1),
        (0x314d, 4, 0x8_0000, true, 6, true, 20, 0, 8),
    ] {
        for prot in [false, true] {
            let header = 0xe020_0000 | rs | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
            let mut words = [0_u32; 64];
            words[0] = op;
            words[7] = header;
            let mut dsp = cpu(&words)?;
            let base = BASE + 64 + base_skew;
            let address = base + addr_offset;
            dsp.regs.write(ptr_bank, ptr_reg, base)?;
            let other_ptr_bank = !ptr_bank;
            dsp.regs.write(other_ptr_bank, ptr_reg, BASE + 32)?;
            dsp.regs.write(data_bank, pair, 0x1111_2222)?;
            dsp.regs.write(data_bank, pair + 1, 0x3333_4444)?;
            dsp.memory.store(address, 8, 0x1122_3344_5566_7788)?;
            dsp.memory.changes.clear();
            dsp.issue()?;
            assert_eq!(dsp.clock, if prot { 5 } else { 1 });
            assert_eq!(
                dsp.regs.read(data_bank, pair)?,
                0x1111_2222,
                "Doff4DW load retired too early"
            );
            assert_eq!(
                dsp.regs.read(ptr_bank, ptr_reg)?,
                base,
                "Doff4DW changed its pointer"
            );
            assert_eq!(
                dsp.regs.read(other_ptr_bank, ptr_reg)?,
                BASE + 32,
                "Doff4DW changed the other pointer bank"
            );
            assert!(dsp.memory.changes.is_empty(), "Doff4DW load stored memory");
            assert_eq!(dsp.loads.len(), 1, "Doff4DW load not queued");
            dsp.clock = 5;
            dsp.retire()?;
            assert_eq!(
                dsp.regs.read(data_bank, pair)?,
                0x5566_7788,
                "wrong low word for {op:#06x}"
            );
            assert_eq!(
                dsp.regs.read(data_bank, pair + 1)?,
                0x1122_3344,
                "wrong high word for {op:#06x}"
            );
            assert_eq!(
                dsp.regs.read(ptr_bank, ptr_reg)?,
                base,
                "Doff4DW changed its pointer"
            );
        }
    }
    // Aligned Doff4DW loads require eight-byte alignment.
    let mut words = [0_u32; 64];
    words[0] = 0x200c;
    words[7] = 0xe024_0000;
    let mut dsp = cpu(&words)?;
    let base = BASE + 65;
    dsp.regs.write(false, 4, base)?;
    dsp.regs.write(false, 0, 0x1111_2222)?;
    dsp.regs.write(false, 1, 0x3333_4444)?;
    dsp.memory.store(BASE + 64, 8, u64::MAX)?;
    dsp.memory.changes.clear();
    let error = dsp.issue().err().context("accepted misaligned LDDW")?;
    assert!(
        error.root_cause().to_string().contains("misaligned DSP"),
        "unexpected error: {error:#}"
    );
    assert_eq!(dsp.regs.read(false, 4)?, base, "misaligned load changed A4");
    assert_eq!(
        dsp.regs.read(false, 0)?,
        0x1111_2222,
        "misaligned load wrote A0"
    );
    assert!(
        dsp.memory.changes.is_empty(),
        "misaligned load stored memory"
    );
    assert!(dsp.loads.is_empty(), "misaligned load queued");
    Ok(())
}

#[test]
fn compact_dinc_secondary_stores_postincrement_and_preserve_neighbors()
-> Result<(), Box<dyn std::error::Error>> {
    // Dinc (SPRUFE8B Figure C-12) postincrements by ucst2 * width.
    // 0x0e34/0x2e34 are STH, 0x0f44 is STNW, 0x0e3c/0x2e3c are LDHU,
    // and 0x0f4c is LDNW. DSZ=6 accepts unaligned addresses.
    for (op, dsz, ptr_reg, data_reg, width, step, base_skew, raw, expected_mem) in [
        (
            0x0e34_u32,
            2_u32,
            4_u32,
            3_u32,
            2_usize,
            2_u32,
            0_u32,
            0x1122_3344_u32,
            0x3344_u64,
        ),
        (0x2e34, 2, 4, 3, 2, 4, 0, 0x1122_3344, 0x3344),
        (0x0f44, 6, 6, 4, 4, 4, 1, 0x1122_3344, 0x1122_3344),
    ] {
        let header = 0xe020_0000 | (dsz << 16);
        let mut words = [0_u32; 64];
        words[0] = op;
        words[7] = header;
        let mut dsp = cpu(&words)?;
        let base = BASE + 64 + base_skew;
        let width_u32 = u32::try_from(width)?;
        dsp.regs.write(false, ptr_reg, base)?;
        dsp.regs.write(false, data_reg, raw)?;
        dsp.memory.store(BASE + 64, 8, u64::MAX)?;
        dsp.memory.store(BASE + 72, 8, u64::MAX)?;
        dsp.memory.changes.clear();
        let before = dsp.memory.load(base - 1, 1)?;
        let after = dsp.memory.load(base + width_u32, 1)?;
        dsp.issue()?;
        assert_eq!(dsp.clock, 1, "Dinc store stalled");
        assert_eq!(
            dsp.memory.load(base, width)?,
            expected_mem,
            "wrong Dinc store for {op:#06x}"
        );
        assert_eq!(
            dsp.memory.changes.len(),
            width,
            "wrong Dinc store width for {op:#06x}"
        );
        assert_eq!(
            dsp.memory.load(base - 1, 1)?,
            before,
            "Dinc store overwrote preceding byte"
        );
        assert_eq!(
            dsp.memory.load(base + width_u32, 1)?,
            after,
            "Dinc store overwrote following byte"
        );
        assert_eq!(
            dsp.regs.read(false, ptr_reg)?,
            base + step,
            "wrong Dinc pointer step for {op:#06x}"
        );
        assert_eq!(
            dsp.regs.read(false, data_reg)?,
            raw,
            "Dinc store clobbered data register"
        );
        assert!(dsp.loads.is_empty(), "Dinc store queued a load");
    }
    Ok(())
}

#[test]
fn compact_dinc_secondary_loads_sign_extend_and_honor_protection()
-> Result<(), Box<dyn std::error::Error>> {
    // 0x0e3c/0x2e3c are LDHU and 0x0f4c is LDNW (SPRUFE8B Figure C-12).
    for (op, dsz, ptr_reg, data_reg, width, step, base_skew, raw, expected) in [
        (
            0x0e3c_u32,
            2_u32,
            4_u32,
            3_u32,
            2_usize,
            2_u32,
            0_u32,
            0x8001_u32,
            0x0000_8001_u32,
        ),
        (0x2e3c, 2, 4, 3, 2, 4, 0, 0x8001, 0x0000_8001),
        (0x0f4c, 6, 6, 4, 4, 4, 1, 0x8000_0001, 0x8000_0001),
    ] {
        for prot in [false, true] {
            let header = 0xe020_0000 | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
            let mut words = [0_u32; 64];
            words[0] = op;
            words[7] = header;
            let mut dsp = cpu(&words)?;
            let base = BASE + 64 + base_skew;
            dsp.regs.write(false, ptr_reg, base)?;
            dsp.regs.write(false, data_reg, 0x1111_2222)?;
            let value = u64::from(raw) & ((1_u64 << (8 * width)) - 1);
            dsp.memory.store(base, width, value)?;
            dsp.memory.changes.clear();
            dsp.issue()?;
            assert_eq!(dsp.clock, if prot { 5 } else { 1 });
            assert_eq!(
                dsp.regs.read(false, data_reg)?,
                0x1111_2222,
                "Dinc load retired too early"
            );
            assert_eq!(
                dsp.regs.read(false, ptr_reg)?,
                base + step,
                "wrong Dinc load pointer step for {op:#06x}"
            );
            assert!(dsp.memory.changes.is_empty(), "Dinc load stored memory");
            assert_eq!(dsp.loads.len(), 1, "Dinc load not queued");
            dsp.clock = 5;
            dsp.retire()?;
            assert_eq!(
                dsp.regs.read(false, data_reg)?,
                expected,
                "wrong Dinc load value for {op:#06x}"
            );
            assert_eq!(
                dsp.regs.read(false, ptr_reg)?,
                base + step,
                "wrong Dinc load pointer step for {op:#06x}"
            );
        }
    }
    Ok(())
}

#[test]
fn compact_dinc_primary_stores_select_banks_rs_and_postincrement()
-> Result<(), Box<dyn std::error::Error>> {
    // Dinc primary word transfers (SPRUFE8B Figure C-12). Bit 12
    // selects the data bank, bit 0 the pointer bank, and RS the low
    // or high data register set. 0x3c15 has ucst2 = 2 (step eight).
    for (op, rs, dsz, ptr_bank, ptr_reg, data_bank, data_reg, other_bank, other_reg, step) in [
        (
            0x1c15_u32, 0_u32, 0_u32, true, 4_u32, true, 1_u32, true, 17_u32, 4_u32,
        ),
        (0x1c15, 0, 2, true, 4, true, 1, true, 17, 4),
        (0x1c15, 0x8_0000, 0, true, 4, true, 17, true, 1, 4),
        (0x1c15, 0x8_0000, 2, true, 4, true, 17, true, 1, 4),
        (0x1c95, 0, 0, true, 5, true, 1, true, 17, 4),
        (0x1c95, 0, 2, true, 5, true, 1, true, 17, 4),
        (0x1c95, 0x8_0000, 0, true, 5, true, 17, true, 1, 4),
        (0x1c95, 0x8_0000, 2, true, 5, true, 17, true, 1, 4),
        (0x0c15, 0, 0, true, 4, false, 1, false, 17, 4),
        (0x0c15, 0, 2, true, 4, false, 1, false, 17, 4),
        (0x0c95, 0, 0, true, 5, false, 1, false, 17, 4),
        (0x0c95, 0, 2, true, 5, false, 1, false, 17, 4),
        (0x1c14, 0, 0, false, 4, true, 1, true, 17, 4),
        (0x1c14, 0, 2, false, 4, true, 1, true, 17, 4),
        (0x1c94, 0, 0, false, 5, true, 1, true, 17, 4),
        (0x1c94, 0, 2, false, 5, true, 1, true, 17, 4),
        (0x0c14, 0, 0, false, 4, false, 1, false, 17, 4),
        (0x3c15, 0, 0, true, 4, true, 1, true, 17, 8),
    ] {
        let header = 0xe020_0000 | rs | (dsz << 16);
        let mut words = [0_u32; 64];
        words[0] = op;
        words[7] = header;
        let mut dsp = cpu(&words)?;
        let base = BASE + 64;
        let other_ptr_bank = !ptr_bank;
        dsp.regs.write(ptr_bank, ptr_reg, base)?;
        dsp.regs.write(other_ptr_bank, ptr_reg, BASE + 32)?;
        dsp.regs.write(true, 1, 0x1111_2222)?;
        dsp.regs.write(true, 17, 0x3333_4444)?;
        dsp.regs.write(false, 1, 0x5555_6666)?;
        dsp.regs.write(false, 17, 0x7777_8888)?;
        let value = dsp.regs.read(data_bank, data_reg)?;
        let other_value = dsp.regs.read(other_bank, other_reg)?;
        dsp.memory.store(BASE + 64, 8, u64::MAX)?;
        dsp.memory.store(BASE + 72, 8, u64::MAX)?;
        dsp.memory.changes.clear();
        let before = dsp.memory.load(base - 1, 1)?;
        let after = dsp.memory.load(base + 4, 1)?;
        dsp.issue()?;
        assert_eq!(dsp.clock, 1, "Dinc store stalled");
        assert_eq!(
            dsp.memory.load(base, 4)?,
            u64::from(value),
            "wrong Dinc store value for {op:#06x}"
        );
        assert_eq!(
            dsp.memory.changes.len(),
            4,
            "wrong Dinc store width for {op:#06x}"
        );
        assert_eq!(
            dsp.memory.load(base - 1, 1)?,
            before,
            "Dinc store overwrote preceding byte"
        );
        assert_eq!(
            dsp.memory.load(base + 4, 1)?,
            after,
            "Dinc store overwrote following byte"
        );
        assert_eq!(
            dsp.regs.read(ptr_bank, ptr_reg)?,
            base + step,
            "wrong Dinc pointer step for {op:#06x}"
        );
        assert_eq!(
            dsp.regs.read(other_ptr_bank, ptr_reg)?,
            BASE + 32,
            "Dinc store changed the other pointer bank"
        );
        assert_eq!(
            dsp.regs.read(data_bank, data_reg)?,
            value,
            "Dinc store clobbered data register"
        );
        assert_eq!(
            dsp.regs.read(other_bank, other_reg)?,
            other_value,
            "Dinc store clobbered other data register"
        );
        assert!(dsp.loads.is_empty(), "Dinc store queued a load");
    }
    Ok(())
}

#[test]
fn compact_dinc_primary_loads_select_banks_rs_and_honor_protection()
-> Result<(), Box<dyn std::error::Error>> {
    // Dinc primary word loads (SPRUFE8B Figure C-12).
    for (
        op,
        rs,
        dsz,
        ptr_bank,
        ptr_reg,
        data_bank,
        data_reg,
        other_bank,
        other_reg,
        step,
        expected,
    ) in [
        (
            0x1c1d_u32,
            0_u32,
            0_u32,
            true,
            4_u32,
            true,
            1_u32,
            true,
            17_u32,
            4_u32,
            0x8000_0001_u32,
        ),
        (0x1c1d, 0, 2, true, 4, true, 1, true, 17, 4, 0x8000_0001),
        (0x1c9d, 0, 0, true, 5, true, 1, true, 17, 4, 0x8000_0001),
        (0x1c9d, 0, 2, true, 5, true, 1, true, 17, 4, 0x8000_0001),
        (0x0c1d, 0, 0, true, 4, false, 1, false, 17, 4, 0x8000_0001),
        (0x0c1d, 0, 2, true, 4, false, 1, false, 17, 4, 0x8000_0001),
        (0x1c1c, 0, 0, false, 4, true, 1, true, 17, 4, 0x8000_0001),
        (0x1c1c, 0, 2, false, 4, true, 1, true, 17, 4, 0x8000_0001),
        (
            0x1ccd,
            0x8_0000,
            2,
            true,
            5,
            true,
            20,
            true,
            4,
            4,
            0x8000_0001,
        ),
    ] {
        for prot in [false, true] {
            let header = 0xe020_0000 | rs | (dsz << 16) | if prot { 0x10_0000 } else { 0 };
            let mut words = [0_u32; 64];
            words[0] = op;
            words[7] = header;
            let mut dsp = cpu(&words)?;
            let base = BASE + 64;
            let other_ptr_bank = !ptr_bank;
            dsp.regs.write(ptr_bank, ptr_reg, base)?;
            dsp.regs.write(other_ptr_bank, ptr_reg, BASE + 32)?;
            dsp.regs.write(data_bank, data_reg, 0x1111_2222)?;
            dsp.regs.write(other_bank, other_reg, 0x3333_4444)?;
            dsp.memory.store(base, 4, u64::from(expected))?;
            dsp.memory.changes.clear();
            dsp.issue()?;
            assert_eq!(dsp.clock, if prot { 5 } else { 1 });
            assert_eq!(
                dsp.regs.read(data_bank, data_reg)?,
                0x1111_2222,
                "Dinc load retired too early"
            );
            assert_eq!(
                dsp.regs.read(ptr_bank, ptr_reg)?,
                base + step,
                "wrong Dinc load pointer step for {op:#06x}"
            );
            assert_eq!(
                dsp.regs.read(other_ptr_bank, ptr_reg)?,
                BASE + 32,
                "Dinc load changed the other pointer bank"
            );
            assert!(dsp.memory.changes.is_empty(), "Dinc load stored memory");
            assert_eq!(dsp.loads.len(), 1, "Dinc load not queued");
            dsp.clock = 5;
            dsp.retire()?;
            assert_eq!(
                dsp.regs.read(data_bank, data_reg)?,
                expected,
                "wrong Dinc load value for {op:#06x}"
            );
            assert_eq!(
                dsp.regs.read(other_bank, other_reg)?,
                0x3333_4444,
                "Dinc load wrote the other data register"
            );
        }
    }
    Ok(())
}

#[test]
fn compact_memory_forms_reject_unsupported_widths_without_side_effects()
-> Result<(), Box<dyn std::error::Error>> {
    // 0x0de4 is DincDW (SPRUFE8B Figure C-13), a valid TI encoding
    // still outside the generic decoder; 0x0002 is malformed for this
    // path. No pointer bank or memory byte may change.
    for (op, dsz) in [(0x0de4, 4), (0x0de4, 6), (0x0002, 0)] {
        let mut words = [0_u32; 64];
        words[0] = op;
        words[7] = 0xe020_0000 | (dsz << 16);
        let mut dsp = cpu(&words)?;
        for bank in [false, true] {
            for reg in [4, 5, 7] {
                dsp.regs.write(bank, reg, BASE + 64)?;
            }
        }
        dsp.regs.write(false, 6, 0x1122_3344)?;
        dsp.regs.write(true, 6, 0x5566_7788)?;
        dsp.regs.write(false, 2, 0x99aa_bbcc)?;
        dsp.regs.write(false, 3, 0xddee_ff00)?;
        dsp.memory.store(BASE + 64, 8, u64::MAX)?;
        dsp.memory.changes.clear();
        let error = dsp.issue().err().context("accepted unsupported width")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("unsupported compact instruction"),
            "unexpected error for {op:#06x}: {error:#}"
        );
        assert!(dsp.memory.changes.is_empty(), "stored unsupported width");
        assert!(dsp.loads.is_empty(), "queued unsupported width");
        for bank in [false, true] {
            for reg in [4, 5, 7] {
                assert_eq!(
                    dsp.regs.read(bank, reg)?,
                    BASE + 64,
                    "pointer changed for {op:#06x}"
                );
            }
        }
        assert_eq!(dsp.memory.load(BASE + 64, 8)?, u64::MAX, "memory changed");
    }
    Ok(())
}

#[test]
fn ordinary_transfers_reject_misalignment_before_any_memory_effect()
-> Result<(), Box<dyn std::error::Error>> {
    for (op, header, bank, pointer, skew) in [
        (0x120d, 0xe022_0000, true, 4, 1),  // LDHU
        (0x13cd, 0xe022_0000, true, 7, 1),  // LDHU *B7,B4
        (0xc21c, 0xe022_0000, false, 4, 1), // LDHU with displacement
        (0xa5bc, 0xe020_0000, false, 7, 2), // LDW with index in A5
        (0x0de4, 0xe020_0000, false, 7, 2), // STW with postincrement
        (0xbc4d, 0xe020_0000, true, 15, 2), // LDW relative to B15
        (0xbc45, 0xe020_0000, true, 15, 2), // STW B4,*+B15[1]
        (0xcc45, 0xe020_0000, true, 15, 2), // STW A4,*+B15[2]
        (0x1c15, 0xe028_0000, true, 4, 2),  // STW B17,*B4++
        (0x1c95, 0xe028_0000, true, 5, 2),  // STW B17,*B5++
        (0x13cd, 0xe024_0000, true, 7, 1),  // LDW *B7,B4
        (0x03cd, 0xe024_0000, true, 7, 1),  // LDW *B7,A4
        (0x0e34, 0xe022_0000, false, 4, 1), // STH A3,*A4++
        (0x0e3c, 0xe022_0000, false, 4, 1), // LDHU A3,*A4++
        (0x2004, 0xe024_0000, false, 4, 1), // STDW A0:A1,*A4[1]
        (0x200c, 0xe024_0000, false, 4, 1), // LDDW A1:A0,*A4[1]
        (0x1c15, 0xe020_0000, true, 4, 2),  // STW B1,*B4++
        (0x1c95, 0xe020_0000, true, 5, 2),  // STW B1,*B5++
        (0x1c15, 0xe022_0000, true, 4, 2),  // STW B1,*B4++ DSZ=2
        (0x1c95, 0xe022_0000, true, 5, 2),  // STW B1,*B5++ DSZ=2
        (0x0c15, 0xe020_0000, true, 4, 2),  // STW A1,*B4++
        (0x0c95, 0xe020_0000, true, 5, 2),  // STW A1,*B5++
        (0x1c14, 0xe020_0000, false, 4, 2), // STW B1,*A4++
        (0x1c94, 0xe020_0000, false, 5, 2), // STW B1,*A5++
        (0x1c1d, 0xe020_0000, true, 4, 2),  // LDW B1,*B4++
        (0x0c1d, 0xe020_0000, true, 4, 2),  // LDW A1,*B4++
        (0x1ccd, 0xe02a_0000, true, 5, 2),  // LDW B20,*B5++ RS
        (0x8677, 0xe020_0000, true, 15, 4), // STDW push
        (0x5277, 0xe020_0000, true, 15, 2), // LDW pop
        (0x3d45, 0xe024_0000, true, 6, 4),  // STDW with postincrement
        (0x6c, 0, true, 14, 2),             // LDW with long offset
        (0xfc, 0, true, 15, 2),             // STW with long offset
    ] {
        let mut words = [0; 16];
        words[0] = op;
        words[7] = header;
        let mut dsp = cpu(&words)?;
        let base = BASE + 32 + skew;
        dsp.regs.write(bank, pointer, base)?;
        let error = dsp
            .issue()
            .err()
            .context("accepted a misaligned transfer")?;
        assert!(
            error.root_cause().to_string().contains("misaligned DSP"),
            "unexpected error for {op:#06x} {error:#}"
        );
        assert_eq!(dsp.regs.read(bank, pointer)?, base);
        assert!(dsp.memory.changes.is_empty(), "partial store {op:#06x}");
        assert!(dsp.loads.is_empty(), "queued load {op:#06x}");
    }
    Ok(())
}

#[test]
fn compact_compare_distinguishes_the_two_immediates() -> Result<(), Box<dyn std::error::Error>> {
    // The worker uses CMPEQ 2,B6,B0. Its sibling compares B6 with 3.
    for value in [0, 2, 3, 0x1_0002] {
        let mut dsp = cpu(&[0x6327_4327, 0, 0, 0, 0, 0, 0, 0xe020_0000])?;
        dsp.regs.write(true, 6, value)?;
        dsp.regs.write(false, 6, 3)?;
        dsp.regs.write(true, 0, u32::MAX)?;
        for immediate in [2, 3] {
            dsp.issue()?;
            assert_eq!(dsp.regs.read(true, 0)?, u32::from(value == immediate));
            assert_eq!(dsp.regs.read(false, 0)?, 0);
        }
    }
    Ok(())
}

#[test]
fn compact_stack_stores_keep_word_offsets_in_doubleword_packets()
-> Result<(), Box<dyn std::error::Error>> {
    // Dstk forms still use words with DSZ=4. Read the type back
    // through a protected LDW after overwriting the source register.
    let mut image = [0; 12];
    image[0] = 0xbc45_cc45;
    image[1] = 0x0c6e_bc4d;
    image[7] = 0xe074_0000;
    let mut dsp = cpu(&image)?;
    dsp.regs.write(true, 15, BASE + 32)?;
    dsp.regs.write(false, 4, 0x3456_789a)?;
    dsp.regs.write(true, 4, 6)?;
    dsp.issue()?;
    dsp.issue()?;
    dsp.regs.write(true, 4, 0)?;
    dsp.issue()?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 4)?, 6);
    assert_eq!(dsp.regs.read(true, 15)?, BASE + 32);
    assert_eq!(dsp.memory.changes.len(), 8);
    assert_eq!(dsp.memory.load(BASE + 36, 8)?, 0x3456_789a_0000_0006);
    Ok(())
}

#[test]
fn compact_rs_store_uses_high_data_and_low_postincrement_pointer()
-> Result<(), Box<dyn std::error::Error>> {
    for (op, ptr) in [(0x1c15, 4), (0x1c95, 5)] {
        // Dinc STW with RS=0/1 and DSZ=0/2 stores the low or high
        // data register and increments only the low B pointer.
        for (flags, data_reg, value) in [
            (0, 1, 0xcafe_f00d),
            (0x2_0000, 1, 0xcafe_f00d),
            (0x8_0000, 17, 0x1234_abcd),
            (0xa_0000, 17, 0x1234_abcd),
        ] {
            let mut image = [u32::MAX; 11];
            image[0] = op;
            image[7] = 0xe020_0000 | flags;
            let mut dsp = cpu(&image)?;
            dsp.regs.write(true, ptr, BASE + 32)?;
            dsp.regs.write(true, ptr + 16, BASE + 36)?;
            dsp.regs.write(false, ptr, BASE + 32)?;
            dsp.regs.write(true, 1, 0xcafe_f00d)?;
            dsp.regs.write(true, 17, 0x1234_abcd)?;
            dsp.issue()?;
            assert_eq!(
                dsp.memory.load(BASE + 32, 4)?,
                value,
                "wrong RS store value"
            );
            assert_eq!(dsp.regs.read(true, ptr)?, BASE + 36, "wrong postincrement");
            assert_eq!(dsp.memory.changes.len(), 4, "wrong RS store width");
            assert_eq!(
                dsp.regs.read(true, ptr + 16)?,
                BASE + 36,
                "clobbered high pointer"
            );
            assert_eq!(dsp.regs.read(false, ptr)?, BASE + 32, "clobbered A pointer");
            assert_eq!(
                dsp.memory.load(BASE + 36, 8)?,
                u64::MAX,
                "clobbered next word"
            );
            let other = if data_reg == 1 { 17 } else { 1 };
            let other_value = if data_reg == 1 {
                0x1234_abcd
            } else {
                0xcafe_f00d
            };
            assert_eq!(
                dsp.regs.read(true, other)?,
                other_value,
                "clobbered other data register"
            );
        }
        // DSZ=4/6 are DincDW forms; they must fail before changing
        // either pointer bank or memory.
        for flags in [0x4_0000, 0x6_0000, 0xc_0000, 0xe_0000] {
            let mut image = [u32::MAX; 11];
            image[0] = op;
            image[7] = 0xe020_0000 | flags;
            let mut dsp = cpu(&image)?;
            dsp.regs.write(true, ptr, BASE + 32)?;
            dsp.regs.write(true, ptr + 16, BASE + 36)?;
            dsp.regs.write(false, ptr, BASE + 32)?;
            dsp.regs.write(true, 1, 0xcafe_f00d)?;
            dsp.regs.write(true, 17, 0x1234_abcd)?;
            let error = dsp.issue().err().context("accepted unsupported RS store")?;
            assert!(
                error
                    .root_cause()
                    .to_string()
                    .contains("unsupported compact instruction"),
                "unexpected error for {op:#06x} flags {flags:#x}: {error:#}"
            );
            assert_eq!(
                dsp.regs.read(true, ptr)?,
                BASE + 32,
                "unsupported RS store changed B pointer"
            );
            assert_eq!(
                dsp.regs.read(false, ptr)?,
                BASE + 32,
                "unsupported RS store changed A pointer"
            );
            assert_eq!(
                dsp.regs.read(true, ptr + 16)?,
                BASE + 36,
                "unsupported RS store changed high pointer"
            );
            assert!(
                dsp.memory.changes.is_empty(),
                "unsupported RS store wrote memory"
            );
            assert!(dsp.loads.is_empty(), "unsupported RS store queued a load");
            assert_eq!(
                dsp.memory.load(BASE + 32, 8)?,
                u64::MAX,
                "unsupported RS store changed memory"
            );
        }
    }
    Ok(())
}

#[test]
fn compact_nonaligned_doublewords_preserve_the_full_pair() -> Result<(), Box<dyn std::error::Error>>
{
    // STNDW through A6 then a protected LDNDW through B5.
    let mut dsp = cpu(&[0x10fd_0154, 0, 0, 0, 0, 0, 0, 0xe034_0000, 0, 0, 0])?;
    let address = BASE + 33;
    dsp.regs.write(false, 6, address)?;
    dsp.regs.write(true, 5, address)?;
    dsp.regs.write(false, 4, 0x0403_0201)?;
    dsp.regs.write(false, 5, 0x0807_0605)?;
    dsp.issue()?;
    assert_eq!(dsp.memory.load(address, 8)?, 0x0807_0605_0403_0201);
    dsp.issue()?;
    dsp.retire()?;
    assert_eq!(dsp.regs.read(true, 6)?, 0x0403_0201);
    assert_eq!(dsp.regs.read(true, 7)?, 0x0807_0605);
    Ok(())
}

#[test]
fn reject_reserved_register_branches_and_branch_expansion_of_shift()
-> Result<(), Box<dyn std::error::Error>> {
    for bit in 13..=17 {
        let branch = (3 << 18) | (1 << bit) | 0x362;
        let mut dsp = cpu(&[branch, 0, 0, 0, 0, 0, 0, 0])?;
        assert!(dsp.issue().is_err(), "accepted reserved branch bit {bit}");
        assert!(dsp.branches.is_empty(), "queued a malformed branch");
    }
    for br in [false, true] {
        let header = 0xe020_0000 | (u32::from(br) << 15);
        let mut dsp = cpu(&[0x765b, 0, 0, 0, 0, 0, 0, header])?;
        dsp.regs.write(false, 4, 12)?;
        if br {
            assert!(dsp.issue().is_err(), "executed compact CALLP as SHL");
            assert_eq!(dsp.regs.read(true, 5)?, 0);
        } else {
            dsp.issue()?;
            assert_eq!(dsp.regs.read(true, 5)?, 96);
        }
    }
    Ok(())
}

#[test]
fn compact_secondary_store_uses_dsz_and_preserves_neighboring_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    for (dsz, width) in [(0, 1), (2, 2), (6, 4)] {
        let mut dsp = cpu(&[
            0x0234,
            0,
            0,
            0,
            0,
            0,
            0,
            0xe020_0000 | (dsz << 16),
            u32::MAX,
            u32::MAX,
        ])?;
        let ptr = BASE + 32 + if dsz == 2 { 2 } else { 1 };
        dsp.regs.write(false, 4, ptr)?;
        dsp.regs.write(false, 3, 0x1234_5678)?;
        dsp.issue()?;
        assert_eq!(dsp.memory.changes.len(), width);
        assert_eq!(dsp.memory.load(ptr - 1, 1)?, 255);
        assert_eq!(dsp.memory.load(ptr + u32::try_from(width)?, 1)?, 255);
        assert_eq!(
            dsp.memory.load(ptr, width)?,
            0x1234_5678 & ((1 << (8 * width)) - 1)
        );
    }
    Ok(())
}

#[test]
fn interrupt_disable_and_restore_keep_pgie_independent() -> Result<(), Box<dyn std::error::Error>> {
    for initial in 0..4 {
        let mut dsp = cpu(&[0x1000_4000, 0x1000_6000, 0, 0, 0, 0, 0, 0])?;
        dsp.regs.csr = initial;
        dsp.regs.tsr = 0x100;
        dsp.issue()?;
        assert_eq!(dsp.regs.csr, initial & 2);
        assert_eq!(dsp.regs.tsr, 0x100 | ((initial & 1) << 1));
        dsp.issue()?;
        assert_eq!(dsp.regs.csr, initial);
        assert_eq!(dsp.regs.tsr, 0x100);
    }
    Ok(())
}
