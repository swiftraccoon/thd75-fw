// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Synthetic C674x packets for the V1.03 ready queue and task switch.

use super::{BASE, cpu};
use anyhow::{Context as _, Result};

// LMBD.L1 1,A3,A5 at 0x11823E08 searches from the most significant bit.
const LMBD_ONE: u32 = (5 << 23) | (3 << 18) | (1 << 13) | 0xd58;

#[test]
fn lmbd_returns_the_distance_to_the_requested_bit() -> Result<()> {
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
fn compact_data_size_is_independent_of_layout_and_parallel_bits() -> Result<()> {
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
    for flags in [1 << 16, 3 << 16, 5 << 16, 7 << 16, 1 << 14] {
        let mut dsp = cpu(&[0x1df2_6682, 0, 0, 0, 0, 0, 0, 0xe020_0000 | flags])?;
        assert!(dsp.issue().is_err(), "accepted flags {flags:#x}");
    }
    Ok(())
}

#[test]
fn extu_uses_both_immediate_shifts_and_the_local_register_bank() -> Result<()> {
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
fn scheduler_pointer_arithmetic_selects_the_right_bank_and_scale() -> Result<()> {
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
fn byte_transfers_distinguish_signed_and_unsigned_loads() -> Result<()> {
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
fn highest_ready_bit_selects_an_eight_byte_queue_head() -> Result<()> {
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
fn restore_uses_the_saved_branch_and_exposes_the_frame_at_entry() -> Result<()> {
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
fn addkpc_takes_a_signed_seven_bit_offset_from_the_fetch_base() -> Result<()> {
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
fn protected_compact_loads_retire_before_the_next_packet() -> Result<()> {
    for (op, flags, reg, expected) in [
        (0x120d, 0x2_0000, 0, 0xabcd),
        (0x13cd, 0, 4, 0xcd),
        (0x13cd, 0x2_0000, 4, 0xabcd),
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
fn compact_memory_forms_reject_unimplemented_widths() -> Result<()> {
    for (op, dsz) in [
        (0x13cd, 4),
        (0x13cd, 6),
        (0x0e34, 2),
        (0x0034, 4),
        (0x0034, 6),
        (0x0de4, 6),
        (0x0f4c, 6),
        (0x0874, 6),
        (0x0de4, 4),
        (0xa5bc, 4),
    ] {
        let mut dsp = cpu(&[op, 0, 0, 0, 0, 0, 0, 0xe020_0000 | (dsz << 16)])?;
        dsp.regs.write(true, 7, BASE)?;
        dsp.regs.write(false, 7, BASE)?;
        dsp.regs.write(false, 4, BASE)?;
        assert!(dsp.issue().is_err(), "accepted {op:#06x} DSZ {dsz}");
        assert!(dsp.memory.changes.is_empty(), "stored unsupported width");
        assert!(dsp.loads.is_empty(), "queued unsupported width");
    }
    Ok(())
}

#[test]
fn ordinary_transfers_reject_misalignment_before_any_memory_effect() -> Result<()> {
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
fn compact_compare_distinguishes_the_two_immediates() -> Result<()> {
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
fn compact_stack_stores_keep_word_offsets_in_doubleword_packets() -> Result<()> {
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
fn compact_rs_store_uses_high_data_and_low_postincrement_pointer() -> Result<()> {
    for (op, ptr) in [(0x1c15, 4), (0x1c95, 5)] {
        // Only the high-register word form is modeled. A low-register
        // form or another width must fail before changing the pointer.
        for flags in [0, 0x8_0000, 0xa_0000, 0xc_0000, 0xe_0000] {
            let mut image = [u32::MAX; 11];
            image[0] = op;
            image[7] = 0xe020_0000 | flags;
            let mut dsp = cpu(&image)?;
            dsp.regs.write(true, ptr, BASE + 32)?;
            dsp.regs.write(true, ptr + 16, BASE + 36)?;
            dsp.regs.write(true, 1, 0xcafe_f00d)?;
            dsp.regs.write(true, 17, 0x1234_abcd)?;
            if flags == 0x8_0000 {
                dsp.issue()?;
                assert_eq!(dsp.memory.load(BASE + 32, 4)?, 0x1234_abcd);
                assert_eq!(dsp.regs.read(true, ptr)?, BASE + 36);
                assert_eq!(dsp.memory.changes.len(), 4);
            } else {
                assert!(dsp.issue().is_err(), "accepted {op:#06x} flags {flags:#x}");
                assert_eq!(dsp.regs.read(true, ptr)?, BASE + 32);
                assert!(dsp.memory.changes.is_empty(), "unsupported RS store");
            }
            assert_eq!(dsp.regs.read(true, ptr + 16)?, BASE + 36);
            assert_eq!(dsp.memory.load(BASE + 36, 8)?, u64::MAX);
        }
    }
    Ok(())
}

#[test]
fn compact_nonaligned_doublewords_preserve_the_full_pair() -> Result<()> {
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
fn reject_reserved_register_branches_and_branch_expansion_of_shift() -> Result<()> {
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
fn compact_secondary_store_uses_dsz_and_preserves_neighboring_bytes() -> Result<()> {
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
fn interrupt_disable_and_restore_keep_pgie_independent() -> Result<()> {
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
