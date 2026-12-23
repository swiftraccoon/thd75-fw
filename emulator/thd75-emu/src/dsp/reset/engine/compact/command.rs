// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compact comparisons and predicated moves in ARM command handlers.

use super::Cpu;
use crate::dsp::reset::prefix::Trace;
use anyhow::{Context as _, Result};
use std::{env, path::PathBuf};

fn packet(pair: u32, header: u32) -> Result<Cpu> {
    let image: Vec<_> = [pair, 0, 0, 0, 0, 0, 0, header]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    Cpu::start(
        &image,
        &Trace {
            target: 0x1180_0000,
            ..Trace::default()
        },
    )
}

#[test]
fn equalizer_compares_an_unsigned_byte_after_incrementing_b4()
-> Result<(), Box<dyn std::error::Error>> {
    for (value, equal) in [(0xfe, 1), (0xff, 0), (0xffff_fffe, 0)] {
        let mut cpu = packet(0x6c6e_1e6d, 0xe060_0000)?;
        cpu.memory.store(0x1180_0004, 2, 0x7768)?;
        cpu.memory.store(0x1180_0010, 1, 0xfe)?;
        cpu.regs.write(true, 4, 0x1180_0010)?;
        cpu.regs.write(false, 3, value)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 4)?, 0x1180_0011);
        assert_eq!(cpu.regs.read(true, 6)?, 0);
        cpu.until(0x1180_0006)?;
        assert_eq!(cpu.regs.read(true, 6)?, 0xfe);
        assert_eq!(cpu.regs.read(false, 0)?, equal);
    }
    Ok(())
}

#[test]
fn callback_shifts_use_the_full_immediate_and_reject_branch_mode()
-> Result<(), Box<dyn std::error::Error>> {
    // Ssh5 (Figure F-25) has bits 3:1 = 001, outside the branch map,
    // so BR does not change its decoding.
    for (op, src, dest, shift) in [
        (0x4603, 4, 4, 2),
        (0x5e03, 4, 4, 26),
        (0x6603, 4, 4, 3),
        (0x6683, 5, 5, 3),
        (0x8703, 6, 6, 4),
        (0xa683, 5, 5, 5),
    ] {
        for header in [0xe020_0000, 0xe020_8000] {
            let mut cpu = packet(op, header)?;
            cpu.regs.write(true, src, 0x81)?;
            cpu.issue()?;
            assert_eq!(
                cpu.regs.read(true, dest)?,
                0x81 << shift,
                "op {op:#x} header {header:#010x}"
            );
        }
    }
    // S3i (Figure F-23) has bits 3:1 = 101, which overlaps CALLP when
    // BR is set; that form is not modeled here and must stop.
    let mut cpu = packet(0x465b, 0xe020_0000)?;
    cpu.regs.write(true, 4, 0x81)?;
    cpu.issue()?;
    assert_eq!(cpu.regs.read(true, 5)?, 0x81 << 2);
    let mut branch = packet(0x465b, 0xe020_8000)?;
    assert!(
        branch.issue().is_err(),
        "unexpected branch-mode shift 0x465b"
    );
    Ok(())
}

#[test]
fn fm_maximum_and_thresholds_preserve_lane_signs_and_cross_paths()
-> Result<(), Box<dyn std::error::Error>> {
    // MAX2.L and MAX2.S each select the larger signed value in each
    // halfword. Pick opposite winners, including a negative result.
    for code in [0x858, 0xf70] {
        let mut cpu = packet((5 << 23) | (4 << 18) | (3 << 13) | 0x1000 | code, 0)?;
        cpu.regs.write(false, 3, 0x8000_7fff)?;
        cpu.regs.write(false, 4, 0x7fff_8000)?;
        cpu.regs.write(true, 4, 0xffff_8000)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 5)?, 0xffff_7fff);
    }
    // 0x1180F240 tests unsigned B4 < A3. The following predicated
    // move to B2 reads B0, independently of the comparison in B1.
    for (value, predicate) in [(0, 1), (3, 0), (u32::MAX, 0)] {
        let mut cpu = packet(0x8967_9dd9, 0xe020_0000)?;
        cpu.regs.write(false, 3, 3)?;
        cpu.regs.write(true, 3, 0)?;
        cpu.regs.write(true, 4, value)?;
        cpu.regs.write(true, 0, 1 - predicate)?;
        cpu.regs.write(true, 2, 0xff)?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 1)?, predicate);
        assert_eq!(cpu.regs.read(true, 2)?, predicate * 0xff);
    }
    Ok(())
}

#[test]
fn receiver_commands_compare_local_bytes_and_clear_the_upper_half()
-> Result<(), Box<dyn std::error::Error>> {
    // The LDBU at 0x80002DE4 loads A7 through A7.
    let mut cpu = packet(0x6c6e_03fc, 0xe020_0000)?;
    cpu.regs.write(false, 7, 0x1180_000b)?;
    cpu.memory.store(0x1180_000b, 1, 0xfd)?;
    cpu.until(0x1180_0004)?;
    assert_eq!(cpu.regs.read(false, 7)?, 0xfd);

    for equal in [false, true] {
        // 0x80002DF4 compares B6 to B7, 0x800065C8 extracts B6's low half.
        let mut cpu = packet(0x9363_c7e9, 0xe020_0000)?;
        cpu.regs.write(true, 6, 0xabcd_ef01)?;
        cpu.regs
            .write(true, 7, if equal { 0xabcd_ef01 } else { 0xef01 })?;
        cpu.regs.write(false, 7, 0xabcd_ef01)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 0)?, u32::from(equal));
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 4)?, 0xef01);
    }
    Ok(())
}

#[test]
fn comparison_controls_the_next_move_across_register_banks()
-> Result<(), Box<dyn std::error::Error>> {
    // CMPEQ.L1X A4,B4,A0 then [!A0] MVK.L2 1,B4.
    // CMPEQ.L2X B5,A6,B0 then [!B0] MVK.L1 1,A3.
    for (pair, bank, lhs, rhs, dest) in [
        (0x6a67_9668_u32, false, 4, 4, 4),
        (0x6a6f_9768, false, 4, 6, 4),
        (0xe9e6_b769, true, 5, 6, 3),
    ] {
        for equal in [false, true] {
            let mut cpu = packet(pair, 0xe020_0000)?;
            cpu.regs.write(!bank, dest, 42)?;
            cpu.regs.write(!bank, rhs, 42)?;
            cpu.regs.write(bank, lhs, if equal { 42 } else { 23 })?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(bank, 0)?, u32::from(equal));
            cpu.issue()?;
            assert_eq!(cpu.regs.read(!bank, dest)?, if equal { 42 } else { 1 });
        }
    }
    Ok(())
}

#[test]
fn transition_keeps_only_the_low_byte_and_sets_the_descriptor_flag()
-> Result<(), Box<dyn std::error::Error>> {
    for predicate in [0, 1] {
        let mut cpu = packet(0xc9f6_9a62, 0xe020_0000)?;
        cpu.regs.write(false, 3, 17)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.regs.write(true, 0, predicate)?;
        cpu.issue()?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 4)?, 0xef);
        assert_eq!(cpu.regs.read(false, 3)?, 17 * predicate);

        let mut cpu = packet(0x3294_28f0, 0)?;
        cpu.regs.write(true, 0, predicate)?;
        cpu.regs.write(false, 5, 2)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 5)?, 3 - predicate);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn handlers_copy_configuration_and_report_individual_changes()
-> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    // Entries are the expected change mask for each byte of the record.
    // Command 7 shares one flag between bytes 6 and 7.
    let config: &[u16] = &[1, 2, 0, 4, 8, 16, 32, 32, 64, 128, 0, 0, 0, 0, 0, 0];
    let handlers = [
        (
            0x8000_2660,
            0x8000_0468,
            0x1182_9d94,
            0x1183_eb58,
            0x8000_4a40_u64,
            config,
        ),
        (
            0x8000_3ac0,
            0x8000_0548,
            0x1182_9e74,
            0x1183_eb5e,
            0x8000_68a0,
            &[0, 0, 1, 2],
        ),
        (
            0x8000_4ac0,
            0x8000_0478,
            0x1182_9da4,
            0x1183_eb5a,
            0x8000_5520,
            &[1, 0, 0, 0],
        ),
        (
            0x8000_36c0,
            0x8000_047c,
            0x1182_9da8,
            0x1183_eb5c,
            0x8000_62a0,
            &[1, 2, 4, 0],
        ),
        (
            0x8000_2cc0,
            0x8000_0134,
            0x1182_9d14,
            0x1183_eb60,
            0x8000_3220,
            &[1, 2, 4, 8, 16, 32, 64, 0],
        ),
        (
            0x8000_3180,
            0x8000_0420,
            0x1182_9d4c,
            0x1183_eb52,
            0x8000_5420,
            &[1, 2, 4, 8, 0, 0, 0, 0],
        ),
        (
            0x8000_39c0,
            0x8000_0a28,
            0x1182_a0e4,
            0x1183_eb48,
            0x8000_67a0,
            &[1, 2, 0, 0, 0, 0, 0, 0],
        ),
    ];
    for (target, src, dst, flags, callback, masks) in handlers {
        check_handler(&data, target, src, dst, flags, callback, masks)?;
    }
    Ok(())
}

fn check_handler(
    data: &[u8],
    target: u32,
    src: u32,
    dst: u32,
    flags: u32,
    callback: u64,
    masks: &[u16],
) -> Result<()> {
    let trace = Trace {
        target,
        link: 0x1180_f6ac,
        stack: 0x1183_8218,
        dp: 0x1183_eb20,
        ..Trace::default()
    };
    let len = u32::try_from(masks.len())?;
    for (changed, &mask) in (0..).zip(masks) {
        let mut cpu = Cpu::start(data, &trace)?;
        for offset in 0..len {
            cpu.memory.store(src + offset, 1, u64::from(offset))?;
            cpu.memory.store(dst + offset, 1, u64::from(offset))?;
        }
        cpu.memory.store(src + changed, 1, 0x9d)?;
        cpu.memory.store(0x8000_052c, 4, 0xe701)?;
        cpu.memory.store(flags, 2, 0xffff)?;
        cpu.until(trace.link)?;
        assert_eq!(cpu.regs.read(true, 15)?, trace.stack);
        assert_eq!(
            cpu.memory.load(flags, 2)?,
            u64::from(mask),
            "{target:#x}+{changed}"
        );
        assert_eq!(cpu.memory.load(0x8000_98a4, 4)?, callback);
        for offset in 0..len {
            let expected = if offset == changed {
                0x9d
            } else {
                u64::from(offset)
            };
            assert_eq!(cpu.memory.load(dst + offset, 1)?, expected);
        }
        if target == 0x8000_2660 {
            assert_eq!(cpu.memory.load(0x1182_9e58, 4)?, 0xe701);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn broadcast_followup_copies_all_164_bytes_and_restores_the_stack()
-> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let trace = Trace {
        target: 0x8000_3a40,
        link: 0x1180_f6ac,
        stack: 0x1183_8218,
        dp: 0x1183_eb20,
        ..Trace::default()
    };
    let mut cpu = Cpu::start(&data, &trace)?;
    let bytes = 1..=164_u32;
    for offset in bytes.clone() {
        cpu.memory
            .store(0x8000_0550 + offset - 1, 1, u64::from(offset))?;
    }
    cpu.memory.changes.clear();
    cpu.until(trace.link)?;
    assert_eq!(cpu.regs.read(true, 15)?, trace.stack);
    assert_eq!(cpu.memory.load(0x8000_98a4, 4)?, 0x8000_6e80);
    for offset in bytes {
        assert_eq!(
            cpu.memory.load(0x1182_9e7c + offset - 1, 1)?,
            u64::from(offset)
        );
    }
    Ok(())
}

#[test]
fn carrier_arithmetic_extends_halfwords_and_saturates_absolute_value()
-> Result<(), Box<dyn std::error::Error>> {
    // The parallel S2ext pair at 0x11809F00 sign-extends on both sides.
    let mut cpu = packet(0x61e2_8263, 0xe020_0001)?;
    cpu.regs.write(true, 4, 0x4321_8000)?;
    cpu.regs.write(false, 3, 0xffff_7fff)?;
    cpu.issue()?;
    assert_eq!(cpu.regs.read(true, 4)?, 0xffff_8000);
    assert_eq!(cpu.regs.read(false, 3)?, 0x7fff);

    // ABS.L2 B5,B6 must saturate at i32::MIN (SPRUFE8B p. 101).
    for (sample, result) in [(i32::MIN, i32::MAX), (-2, 2), (0, 0), (3, 3)] {
        let mut cpu = packet(0x0314_035a, 0)?;
        cpu.regs.write(true, 5, sample.cast_unsigned())?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 6)?, result.cast_unsigned());
    }
    Ok(())
}

#[test]
fn carrier_predicates_distinguish_signed_and_unsigned_thresholds()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = packet(0x6ec8_7f38, 0xe020_0000)?;
    cpu.regs.write(false, 3, 1)?;
    cpu.regs.write(true, 6, u32::MAX)?;
    cpu.regs.write(false, 5, u32::MAX)?;
    cpu.issue()?;
    assert_eq!(cpu.regs.read(false, 1)?, 1);
    cpu.issue()?;
    assert_eq!(cpu.regs.read(false, 0)?, 1);
    Ok(())
}
