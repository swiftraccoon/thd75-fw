// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Hand-built execute packets. Run through fetch and issue, so a decoder
//! that computes the right value on the wrong cycle still fails.

use super::{BASE, Cpu, Load, Trace};
use anyhow::Result;

fn cpu(words: &[u32]) -> Result<Cpu> {
    let image: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    Cpu::start(
        &image,
        &Trace {
            target: BASE,
            ..Trace::default()
        },
    )
}

// MV.L2X A4,B5 reads A4 via the opposite register bank.
const COPY_A4_B5: u32 = (5 << 23) | (4 << 18) | 0x10a2;

#[test]
fn parallel_multiply_retires_before_the_load_in_either_issue_order() -> Result<()> {
    // LDW *+B14[0],A6 and MPYLI A1,A2,A5:A4 issue together. The
    // fourth following packet reads the product before the LDW retires.
    let load = (6 << 23) | 0x6c;
    let multiply = (4 << 23) | (2 << 18) | (1 << 13) | 0x570;
    let value = 0xaabb_ccdd;
    for (first, second) in [(load, multiply), (multiply, load)] {
        let mut dsp = cpu(&[first | 1, second, 0, 0, 0, COPY_A4_B5, 0, value])?;
        dsp.regs.write(true, 14, BASE + 28)?;
        dsp.regs.write(false, 1, 0xfffd)?;
        dsp.regs.write(false, 2, 7)?;
        for _ in 0..4 {
            dsp.issue()?;
        }
        assert_eq!(dsp.regs.read(false, 4)?, 0);
        dsp.issue()?;
        assert_eq!(dsp.regs.read(true, 5)?, (-21_i32).cast_unsigned());
        assert_eq!(dsp.regs.read(false, 5)?, u32::MAX);
        assert_eq!(dsp.regs.read(false, 6)?, 0);
        dsp.issue()?;
        assert_eq!(dsp.regs.read(false, 6)?, value);
    }
    Ok(())
}

#[test]
fn skipped_cycles_retire_in_deadline_then_issue_order() -> Result<()> {
    let mut dsp = cpu(&[])?;
    // Exercise the queue directly so equal deadlines are distinguishable.
    for (due, value) in [(5, 10), (5, 20), (4, 30), (6, 40)] {
        dsp.loads.push_back(Load {
            due,
            bank: false,
            reg: 4,
            pair: false,
            value,
        });
    }
    dsp.clock = 5;
    dsp.retire()?;
    assert_eq!(dsp.regs.read(false, 4)?, 20);
    assert_eq!(dsp.loads.len(), 1);
    dsp.clock = 6;
    dsp.retire()?;
    assert_eq!(dsp.regs.read(false, 4)?, 40);
    Ok(())
}

#[test]
fn parallel_operands_see_the_pre_packet_registers() -> Result<()> {
    // MVK.S1 5,A4 || MV.L2X A4,B5, then MV.L2X A4,B5 again.
    let set_a4 = (4 << 23) | (5 << 7) | 0x28;
    let mut dsp = cpu(&[set_a4 | 1, COPY_A4_B5, COPY_A4_B5, 0, 0, 0, 0, 0])?;
    dsp.regs.write(false, 4, 17)?;
    dsp.issue()?;
    assert_eq!((dsp.pc, dsp.clock), (BASE + 8, 1));
    assert_eq!(dsp.regs.read(false, 4)?, 5);
    assert_eq!(dsp.regs.read(true, 5)?, 17);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 5)?, 5);
    Ok(())
}

#[test]
fn callp_links_after_the_entire_packet_and_preserves_its_delay() -> Result<()> {
    for bank in [false, true] {
        // CALLP at +24 targets the fetch base plus 16 words. A parallel
        // NOP at +28 must neither become the return PC nor remove the stall.
        let call = 0x1000_0010 | (16 << 7) | (u32::from(bank) << 1);
        let mut dsp = cpu(&[0, 0, 0, 0, 0, 0, call | 1, 0])?;
        dsp.pc = BASE + 24;
        let other_link = dsp.regs.read(!bank, 3)?;
        dsp.issue()?;
        assert_eq!(dsp.regs.read(bank, 3)?, BASE + 32);
        assert_eq!(dsp.regs.read(!bank, 3)?, other_link);
        assert_eq!((dsp.pc, dsp.clock), (BASE + 64, 6));
        assert_eq!(dsp.progress.packets, 1);
    }
    Ok(())
}

#[test]
fn register_bnop_keeps_its_delay_even_when_the_branch_is_disabled() -> Result<()> {
    // Like V1.03 at 0x11825cfc, [!B0] BNOP.S2 B3,3 ends a fetch
    // packet. Its issue and three idle cycles occupy four of the
    // preceding B's delay slots. ADDKPC fills the fifth before CALLP.
    let mut words = [0; 16];
    words[6] = 0x10 | (12 << 7); // B to BASE+48
    words[7] = 0x308c_6362;
    words[8] = 0x0180_0162 | (2 << 16); // ADDKPC to B3
    words[9] = 0x1000_0012 | (6 << 7); // CALLP must be skipped
    for (b0, destination) in [(1, BASE + 52), (0, BASE + 8)] {
        let mut dsp = cpu(&words)?;
        dsp.pc = BASE + 24;
        dsp.regs.write(true, 0, b0)?;
        dsp.regs.write(true, 3, BASE + 8)?;
        dsp.issue()?;
        dsp.issue()?;
        assert_eq!((dsp.pc, dsp.clock), (BASE + 32, 5));
        dsp.issue()?;
        assert_eq!((dsp.pc, dsp.clock), (BASE + 48, 6));
        assert_eq!(dsp.regs.read(true, 3)?, BASE + 40);
        // A taken BNOP uses the B3 sampled before ADDKPC changed it.
        dsp.issue()?;
        assert_eq!((dsp.pc, dsp.clock), (destination, 7));
        assert!(dsp.branches.is_empty(), "pending branch for B0={b0}");
    }
    Ok(())
}

#[test]
fn compact_bnop_uses_signed_halfwords_from_fetch_base_and_tests_a0() -> Result<()> {
    // Slot 1 in the second fetch packet is compact. Start in its high
    // half so using the instruction PC instead of the fetch base is visible.
    for (op, a0, taken) in [
        (0x1daa_u32, 1, true),
        (0x1daa, 0, false),
        (0x1dba, 1, false),
        (0x1dba, 0, true),
    ] {
        let mut words = vec![0; 8];
        words.extend([0, op << 16, 0, 0, 0, 0, 0, 0xe040_8000]);
        let mut dsp = cpu(&words)?;
        dsp.pc = BASE + 38;
        dsp.regs.write(false, 0, a0)?;
        dsp.issue()?;
        assert_eq!(dsp.pc, BASE + 40);
        for _ in 0..5 {
            dsp.issue()?;
        }
        let target = BASE + 32 - 2 * 10;
        assert_eq!(dsp.pc, if taken { target } else { BASE + 64 });
        assert_eq!(dsp.clock, 6);
    }
    Ok(())
}

#[test]
fn load_becomes_visible_to_the_fifth_following_packet() -> Result<()> {
    // LDW *+B14[0],A4. The final two moves straddle its writeback.
    let load = (4 << 23) | 0x6c;
    let value = 0xaabb_ccdd;
    let mut dsp = cpu(&[load, 0, 0, 0, COPY_A4_B5, COPY_A4_B5, value, 0])?;
    dsp.regs.write(true, 14, BASE + 24)?;
    dsp.regs.write(false, 4, 37)?;
    for _ in 0..5 {
        dsp.issue()?;
    }
    assert_eq!(dsp.regs.read(true, 5)?, 37);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 5)?, value);
    Ok(())
}

const MUX: u32 = 0x0180_0104;
const MAR: u32 = 0x0184_8000;
const CACHE: u32 = 0x0184_0000;

#[test]
fn control_registers_are_private_to_each_cpu() -> Result<()> {
    let mut dsp = cpu(&[])?;
    let mut fresh = cpu(&[])?;
    for (address, reset, value) in [
        (MUX, 0x0706_0504, 0x8102_83ff),
        (MUX + 4, 0x0b0a_0908, 0x8405_86f0),
        (MUX + 8, 0x0f0e_0d0c, 0x8708_89df),
    ] {
        assert_eq!(dsp.read_data(address, 4)?, reset);
        dsp.write_data(address, 4, value)?;
        assert_eq!(fresh.read_data(address, 4)?, reset);
    }
    assert_eq!(dsp.read_data(MUX, 4)?, 0x0102_037f);
    assert_eq!(dsp.read_data(MUX + 4, 4)?, 0x0405_0670);
    assert_eq!(dsp.read_data(MUX + 8, 4)?, 0x0708_095f);
    for (offset, mode) in [(0, 1), (0x20, 2), (0x40, 4)] {
        dsp.write_data(CACHE + offset, 4, mode)?;
        assert_eq!(dsp.read_data(CACHE + offset, 4)?, mode);
        assert_eq!(fresh.read_data(CACHE + offset, 4)?, 0);
    }
    for page in [16, 255] {
        let address = MAR + page * 4;
        assert!(dsp.read_data(address, 4).is_err(), "undefined page {page}");
        for value in [1, 0] {
            dsp.write_data(address, 4, value)?;
            assert_eq!(dsp.read_data(address, 4)?, value);
        }
        assert!(fresh.read_data(address, 4).is_err(), "shared page {page}");
    }
    assert!(
        dsp.memory.changes.is_empty(),
        "control writes leaked into RAM"
    );
    Ok(())
}

#[test]
fn unmapped_controls_and_bad_widths_are_rejected() -> Result<()> {
    let mut dsp = cpu(&[])?;
    // Initialize MAR16 first so a failed read cannot be explained by
    // an undefined page, independent of the access width.
    dsp.write_data(MAR + 64, 4, 0)?;
    for address in [
        MUX - 4,
        MUX + 1,
        MUX + 12,
        CACHE + 4,
        MAR + 60,
        MAR + 65,
        MAR + 1024,
    ] {
        assert!(dsp.read_data(address, 4).is_err(), "read {address:#x}");
        assert!(dsp.write_data(address, 4, 0).is_err(), "write {address:#x}");
    }
    for address in [MUX, CACHE, MAR + 64] {
        for width in [1, 2, 8] {
            assert!(
                dsp.read_data(address, width).is_err(),
                "read {address:#x}/{width}"
            );
            assert!(
                dsp.write_data(address, width, 1).is_err(),
                "write {address:#x}/{width}"
            );
        }
    }
    assert!(dsp.write_data(CACHE, 4, 5).is_err(), "cache mode");
    assert!(dsp.write_data(MAR + 64, 4, 2).is_err(), "MAR enable");
    assert_eq!(dsp.read_data(CACHE, 4)?, 0);
    assert_eq!(dsp.read_data(MUX, 4)?, 0x0706_0504);
    assert_eq!(dsp.read_data(MAR + 64, 4)?, 0);
    assert_eq!(dsp.progress.pages, [(16, false)]);
    Ok(())
}

#[test]
fn malformed_instructions_and_packets_stop_issue() -> Result<()> {
    for (case, words) in [
        ("unsupported wide", [0x0c88, 0, 0, 0, 0, 0, 0, 0]),
        ("unknown predicate", [0xf000_0000, 0, 0, 0, 0, 0, 0, 0]),
        ("unsupported compact", [0, 0, 0, 0, 0, 0, 0, 0xe020_0000]),
        ("reserved addressing mode", [0x464, 0, 0, 0, 0, 0, 0, 0]),
        ("two branches", [0x11, 0x10, 0, 0, 0, 0, 0, 0]),
        ("too many parallel operations", [1; 8]),
    ] {
        assert!(cpu(&words)?.issue().is_err(), "accepted {case}");
    }
    Ok(())
}

mod scheduler;

#[test]
fn bdec_tests_the_predicate_and_the_signed_counter_before_branching() -> Result<()> {
    // [A0] BDEC.S1 -8,A0 from the sample loop at 0x1182236c.
    // The branch targets the preceding fetch packet after five slots.
    for (before, after, target) in [
        (2, 1, BASE),
        (1, 0, BASE),
        (0, 0, BASE + 68),
        (u32::MAX, u32::MAX, BASE + 68),
    ] {
        let mut code = [0; 24];
        code[11] = 0xc07f_1020;
        let mut dsp = cpu(&code)?;
        dsp.pc = BASE + 44;
        dsp.regs.write(false, 0, before)?;
        dsp.issue()?;
        assert_eq!(dsp.regs.read(false, 0)?, after);
        for _ in 0..5 {
            dsp.issue()?;
        }
        assert_eq!(dsp.pc, target);
    }
    Ok(())
}

#[test]
fn long_addaw_uses_the_interrupt_stack_for_both_banks() -> Result<()> {
    let mut dsp = cpu(&[0x1000_20fe, 0x1080_20fc, 0, 0, 0, 0, 0, 0])?;
    dsp.regs.write(true, 15, 0x1183_e500)?;
    dsp.issue()?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 0)?, 0x1183_e580);
    assert_eq!(dsp.regs.read(false, 1)?, 0x1183_e580);
    Ok(())
}
