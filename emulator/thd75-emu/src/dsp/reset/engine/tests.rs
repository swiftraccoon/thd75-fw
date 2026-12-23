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
fn parallel_multiply_retires_before_the_load_in_either_issue_order()
-> Result<(), Box<dyn std::error::Error>> {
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
fn skipped_cycles_retire_in_deadline_then_issue_order() -> Result<(), Box<dyn std::error::Error>> {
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
fn protected_product_does_not_inherit_an_earlier_load_deadline()
-> Result<(), Box<dyn std::error::Error>> {
    // Queue a result at +5. The protected MPYLI issues a new result at
    // +4. Neither result should cause a new load stall.
    let multiply = (4 << 23) | (2 << 18) | (1 << 13) | 0x570;
    let mut dsp = cpu(&[multiply, 0, 0, 0, 0, 0, 0, 0xe010_0000])?;
    dsp.loads.push_back(Load {
        due: 5,
        bank: false,
        reg: 6,
        pair: false,
        value: 10,
    });
    dsp.issue()?;
    assert_eq!(dsp.clock, 1);
    Ok(())
}

#[test]
fn protected_packet_does_not_stall_on_intdp_high_word() -> Result<(), Box<dyn std::error::Error>> {
    // At this gain helper INTDP produces A8 at +4 and A9 at +5.
    // Set the packet's PROT bit. Only an actual load should add a stall.
    let mut dsp = cpu(&vec![0; 0x1_edc0 / 4])?;
    dsp.pc = 0x1181_edac;
    dsp.write_data(dsp.pc, 4, 0x040c_0738)?;
    dsp.write_data(0x1181_edbc, 4, 0xe010_0000)?;
    dsp.regs.write(false, 3, 1)?;
    dsp.issue()?;
    assert_eq!(dsp.clock, 1);
    assert_eq!(dsp.loads.len(), 2);
    dsp.clock = 4;
    dsp.retire()?;
    assert_eq!(dsp.regs.read(false, 9)?, 0);
    dsp.clock = 5;
    dsp.retire()?;
    assert_eq!(dsp.regs.read(false, 9)?, 0x3ff0_0000);
    Ok(())
}

#[test]
fn staged_writes_cover_both_banks_and_leave_retired_values_intact()
-> Result<(), Box<dyn std::error::Error>> {
    // Write opposite ends of the mask in one packet. A delayed write
    // retires into A0 before the second packet, which only updates B31.
    let set_a0 = (3 << 7) | 0x28;
    let set_b31 = (31 << 23) | (5 << 7) | 0x2a;
    let mut dsp = cpu(&[set_a0 | 1, set_b31, set_b31, 0, 0, 0, 0, 0])?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 0)?, 3);
    assert_eq!(dsp.regs.read(true, 31)?, 5);
    dsp.loads.push_back(Load {
        due: dsp.clock,
        bank: false,
        reg: 0,
        pair: false,
        value: 11,
    });
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 0)?, 11);
    Ok(())
}

#[test]
fn parallel_operands_see_the_pre_packet_registers() -> Result<(), Box<dyn std::error::Error>> {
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
fn callp_links_after_the_entire_packet_and_preserves_its_delay()
-> Result<(), Box<dyn std::error::Error>> {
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
fn register_bnop_keeps_its_delay_even_when_the_branch_is_disabled()
-> Result<(), Box<dyn std::error::Error>> {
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
fn compact_bnop_uses_signed_halfwords_from_fetch_base_and_tests_a0()
-> Result<(), Box<dyn std::error::Error>> {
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
fn load_becomes_visible_to_the_fifth_following_packet() -> Result<(), Box<dyn std::error::Error>> {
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
fn control_registers_are_private_to_each_cpu() -> Result<(), Box<dyn std::error::Error>> {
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
fn unmapped_controls_and_bad_widths_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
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
fn malformed_instructions_and_packets_stop_issue() -> Result<(), Box<dyn std::error::Error>> {
    for (case, words) in [
        ("unsupported wide", [0x0000_0020, 0, 0, 0, 0, 0, 0, 0]),
        ("unknown predicate", [0xf000_0000, 0, 0, 0, 0, 0, 0, 0]),
        (
            "unsupported compact",
            [0x0002, 0, 0, 0, 0, 0, 0, 0xe020_0000],
        ),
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
fn bdec_tests_the_predicate_and_the_signed_counter_before_branching()
-> Result<(), Box<dyn std::error::Error>> {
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
fn long_addaw_uses_the_interrupt_stack_for_both_banks() -> Result<(), Box<dyn std::error::Error>> {
    let mut dsp = cpu(&[0x1000_20fe, 0x1080_20fc, 0, 0, 0, 0, 0, 0])?;
    dsp.regs.write(true, 15, 0x1183_e500)?;
    dsp.issue()?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(true, 0)?, 0x1183_e580);
    assert_eq!(dsp.regs.read(false, 1)?, 0x1183_e580);
    Ok(())
}

#[test]
fn bit_fields_and_signed_loads_use_the_guest_width() -> Result<(), Box<dyn std::error::Error>> {
    // SET A0,0,12,A0 followed by CLR A0,4,12,A0. For bit 24
    // the high bit of the index must not select the cross path.
    let mut dsp = cpu(&[0x0c88, 0x8cc8, 0x094b_1888, 0, 0, 0, 0, 0])?;
    dsp.regs.write(false, 18, 0xff)?;
    dsp.regs.write(true, 18, 0xff00)?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 0)?, 0x1fff);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 0)?, 15);
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 18)?, 0x0100_00ff);
    // LDH and LDHU *A4,A3 share a halfword address and four delay slots.
    for (op, value) in [(0x0190_0244, 0xffff_8001), (0x0190_0204, 0x8001)] {
        let mut dsp = cpu(&[op, 0, 0, 0, 0, 0, 0, 0x8001])?;
        dsp.regs.write(false, 3, 0)?;
        dsp.regs.write(false, 4, BASE + 28)?;
        for _ in 0..5 {
            dsp.issue()?;
        }
        assert_eq!(dsp.regs.read(false, 3)?, 0);
        dsp.retire()?;
        assert_eq!(dsp.regs.read(false, 3)?, value);
    }
    Ok(())
}

#[test]
fn compact_signed_constant_and_register_selection_follow_the_header()
-> Result<(), Box<dyn std::error::Error>> {
    // MVK.L2 -16,B5, then the same op with RS selecting B21.
    // MV.L2X A19,B17 has a short source and a full destination.
    for (header, bank) in [(0xe020_0000, 0), (0xe028_0000, 16)] {
        let mut dsp = cpu(&[0x39c7_16a7, 0, 0, 0, 0, 0, 0, header])?;
        dsp.regs.write(false, 3, 1)?;
        dsp.regs.write(false, 19, 2)?;
        dsp.issue()?;
        assert_eq!(dsp.regs.read(true, 5 + bank)?, (-16_i32).cast_unsigned());
        dsp.issue()?;
        assert_eq!(dsp.regs.read(true, 17)?, if bank == 0 { 1 } else { 2 });
    }
    Ok(())
}

#[test]
fn compact_l3_zero_op_doubles_a0_without_memory_side_effects()
-> Result<(), Box<dyn std::error::Error>> {
    // 0x0000 is ADD.L1 A0,A0,A0. Both sources and the destination are
    // A0, so the sum wraps and leaves B0 and memory untouched.
    let mut dsp = cpu(&[0, 0, 0, 0, 0, 0, 0, 0xe020_0000])?;
    dsp.regs.write(false, 0, 0x8000_0001)?;
    dsp.regs.write(true, 0, 0x1234_5678)?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 0)?, 0x0000_0002);
    assert_eq!(dsp.regs.read(true, 0)?, 0x1234_5678);
    assert!(dsp.memory.changes.is_empty(), "compact ADD wrote memory");
    assert!(dsp.loads.is_empty(), "compact ADD queued a load");
    assert_eq!(dsp.memory.load(BASE, 4)?, 0);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn aprs_abs_clears_sign_bits_in_twelve_doublewords() -> Result<(), Box<dyn std::error::Error>> {
    use anyhow::Context as _;
    use std::{env, path::PathBuf};
    const SP: u32 = 0x1183_e198;
    const INPUT: u32 = SP + 8;
    const OUTPUT: u32 = SP + 104;

    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut base = Cpu::start(
        &data,
        &Trace {
            target: 0x1181_c2d4,
            stack: SP,
            ..Trace::default()
        },
    )?;
    base.regs.write(true, 4, 10)?;
    base.regs.write(false, 31, 0x1183_5b50)?;
    base.memory.store(SP, 8, 0x0123_4567_89ab_cdef)?;
    base.memory.store(SP + 200, 8, 0xfedc_ba98_7654_3210)?;
    let mut input = [0_u32; 24];
    for (i, word) in input.iter_mut().enumerate() {
        let index = u32::try_from(i)?;
        let bits = if index.is_multiple_of(2) {
            0x3f80_0000 + index * 0x0001_0000
        } else {
            0xbf80_0000 + index * 0x0001_0000
        };
        *word = bits;
        base.memory.store(INPUT + index * 4, 4, u64::from(bits))?;
    }
    let mut cpu = base.clone();
    let before = cpu.memory.changes.len();
    cpu.aprs_abs()?;
    assert_eq!(cpu.pc, 0x1181_c2fa);
    assert_eq!(cpu.regs.ilc, 0);
    assert_eq!(cpu.regs.read(false, 6)?, INPUT + 96);
    assert_eq!(cpu.regs.read(true, 6)?, OUTPUT + 96);
    assert_eq!(cpu.regs.read(true, 8)?, 0x1183_5b50);
    for (i, &bits) in input.iter().enumerate() {
        let offset = u32::try_from(i)? * 4;
        assert_eq!(
            cpu.memory.load(INPUT + offset, 4)?,
            u64::from(bits),
            "input {i}"
        );
        assert_eq!(
            cpu.memory.load(OUTPUT + offset, 4)?,
            u64::from(bits & 0x7fff_ffff),
            "output {i}"
        );
    }
    assert_eq!(cpu.memory.load(SP, 8)?, 0x0123_4567_89ab_cdef);
    assert_eq!(cpu.memory.load(SP + 200, 8)?, 0xfedc_ba98_7654_3210);
    let changes = cpu
        .memory
        .changes
        .get(before..)
        .context("missing APRS stores")?;
    assert!(
        changes
            .iter()
            .map(|&(address, _)| address)
            .eq(OUTPUT..OUTPUT + 96),
        "unexpected APRS stores"
    );
    for (address, width, replacement) in [
        (0x1181_c2e0, 2, 0x0d4d_u64),
        (0x1181_c2e2, 2, 0x2ce7),
        (0x1181_c2e4, 4, 0x047c_1fdd),
        (0x1181_c2f0, 2, 0xac67),
        (0x1181_c2f2, 2, 0x5f36),
    ] {
        let mut damaged = base.clone();
        damaged.memory.store(address, width, replacement)?;
        assert!(
            damaged.aprs_abs().is_err(),
            "accepted corrupted APRS kernel at {address:#x}"
        );
    }
    let mut damaged = base.clone();
    damaged.regs.write(true, 4, 9)?;
    assert!(damaged.aprs_abs().is_err(), "accepted wrong APRS count");
    Ok(())
}
