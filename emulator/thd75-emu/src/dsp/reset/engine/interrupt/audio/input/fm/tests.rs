// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::{Cpu, HIGH, LOW, SRC};
use crate::dsp::reset::prefix::Trace;
use anyhow::{Context as _, Result};
use std::{env, path::PathBuf};

const START: u32 = 0x1181_1c60;

fn entry() -> Result<Cpu> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut cpu = Cpu::start(
        &data,
        &Trace {
            target: START,
            ..Trace::default()
        },
    )?;
    for (reg, value) in [
        (3, 32),
        (5, SRC - 4),
        (6, LOW),
        (7, 0xffff),
        (8, HIGH),
        (10, HIGH - 2),
    ] {
        cpu.regs.write(false, reg, value)?;
    }
    cpu.regs.write(true, 2, 1)?;
    cpu.regs.write(true, 4, 2000)?;
    cpu.regs.ilc = u32::MAX;
    Ok(cpu)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn stock_fm_callback_marks_and_activates_one_pair() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = entry()?;
    cpu.regs.write(false, 16, LOW)?;
    cpu.memory.store(SRC, 4, 0x0575_0032)?;
    cpu.memory.store(SRC + 4, 4, 0xffff_ffff)?;
    cpu.memory.changes.clear();
    cpu.fm_pairs()?;
    // Continue through the ordinary instructions after SPKERNEL. The
    // callback terminates both arrays and sets up the first active pair.
    cpu.until(0x1181_1d60)?;
    assert_eq!(
        cpu.memory.changes,
        [
            (HIGH - 1, 0),
            (HIGH, 0x75),
            (HIGH + 1, 0x05),
            (LOW, 50),
            (LOW + 1, 0),
            (HIGH + 2, 0xff),
            (HIGH + 3, 0xff),
            (LOW + 2, 0xff),
            (LOW + 3, 0xff),
            (0x1183_37ea, 1),
            (0x1183_37eb, 0),
            (0x1183_37ec, 0),
            (0x1183_37ed, 0),
            (0x1183_37ee, 100),
            (0x1183_37ef, 0),
            (HIGH - 2, 1),
            (0x1183_37ec, 1),
            (0x1183_37ed, 0),
        ]
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn split_caps_each_lane_and_prefetches_after_the_terminator()
-> Result<(), Box<dyn std::error::Error>> {
    let mut base = entry()?;
    // The first word matches the FM settings sent by a fresh ARM guest.
    // Exercise each half above the limit with the other half in range.
    for (addr, value) in
        (SRC..)
            .step_by(4)
            .zip([0x0575_0032_u32, 0xfffe_0001, 0x0000_07d1, 0x07d0_07d0])
    {
        base.memory.store(addr, 4, u64::from(value))?;
    }
    for end in [0xffff_0001_u32, 0x1234_ffff, 0xffff_ffff, 0x000c_0000] {
        let mut cpu = base.clone();
        cpu.memory.store(SRC + 16, 4, u64::from(end))?;
        cpu.memory.store(SRC + 20, 4, 0x0002_0001)?;
        cpu.memory.changes.clear();
        cpu.fm_pairs()?;
        assert_eq!(cpu.halfwords::<4>(HIGH)?, [1397, 2000, 0, 2000]);
        assert_eq!(cpu.halfwords::<4>(LOW)?, [50, 1, 2000, 2000]);
        let has_zero = end == 0x000c_0000;
        if has_zero {
            assert_eq!(cpu.memory.load(HIGH + 8, 2)?, 12);
            assert_eq!(cpu.memory.load(LOW + 8, 2)?, 0);
        }
        assert_eq!(cpu.memory.changes.len(), if has_zero { 21 } else { 17 });
        assert_eq!(cpu.regs.read(false, 5)?, SRC + 20);
        assert_eq!(cpu.regs.read(true, 7)?, 2);
        assert_eq!(cpu.regs.read(false, 0)?, 1);
        assert_eq!(cpu.clock, 14 + 13 * 5);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn full_fm_table_never_stores_the_extra_word() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = entry()?;
    for i in 0..33 {
        cpu.memory
            .store(SRC + 4 * i, 4, u64::from(0x0064_0001 + 0x0001_0001 * i))?;
    }
    cpu.memory.changes.clear();
    cpu.fm_pairs()?;
    assert_eq!(cpu.regs.read(true, 6)?, 0);
    assert_eq!(cpu.regs.read(false, 5)?, SRC + 128);
    assert_eq!(cpu.memory.changes.len(), 129);
    assert_eq!(cpu.clock, 14 + 13 * 32);
    for i in 0..32 {
        assert_eq!(cpu.memory.load(HIGH + 2 * i, 2)?, u64::from(100 + i));
        assert_eq!(cpu.memory.load(LOW + 2 * i, 2)?, u64::from(i + 1));
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn invalid_fm_schedule_fails_before_the_first_table_write() -> Result<(), Box<dyn std::error::Error>>
{
    let base = entry()?;
    // Include the protected load, expansion header, parallel compares,
    // both stores, predicate update and the final kernel instruction.
    for (addr, width) in [
        (START, 4),
        (START + 6, 2),
        (0x1181_1c78, 4),
        (0x1181_1c7c, 4),
        (0x1181_1ca0, 4),
        (0x1181_1cc0, 4),
        (0x1181_1cc8, 4),
        (0x1181_1cd6, 2),
        (0x1181_1ce0, 2),
        (0x1181_1ce6, 2),
    ] {
        let mut cpu = base.clone();
        cpu.memory.store(addr, width, 0)?;
        cpu.memory.changes.clear();
        assert!(
            cpu.fm_pairs().is_err(),
            "accepted modified FM instruction at {addr:#x}"
        );
        assert!(
            cpu.memory.changes.is_empty(),
            "partial FM table update after damage at {addr:#x}"
        );
    }
    Ok(())
}

fn wave(phase: u32, step: u32) -> Result<Cpu> {
    let mut cpu = entry()?;
    cpu.pc = 0x1182_53c0;
    for (b, reg, value) in [
        (false, 1, 0),
        (false, 4, 0x1183_37f0),
        (false, 18, 0x1183_e4d8),
        (true, 3, 0x1181_19d8),
        (true, 4, 0x1183_e348),
        (true, 15, 0x1183_e340),
    ] {
        cpu.regs.write(b, reg, value)?;
    }
    cpu.memory.store(0x1183_37f0, 4, u64::from(step))?;
    cpu.memory.store(0x1183_37f4, 4, u64::from(phase))?;
    cpu.memory.store(0x1183_37f8, 2, 8)?;
    cpu.memory.changes.clear();
    Ok(cpu)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn oscillator_wraps_phase_and_clips_both_signed_lanes() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = wave(0xff00_0000, 0x0080_0000)?;
    let inputs = [i16::MIN, 8192, -8192, -8193, 8193, 19, -1, i16::MAX];
    for (i, sample) in (510..).zip(inputs) {
        cpu.memory.store(
            0x1182_bb70 + 2 * (i % 512),
            2,
            u64::from(sample.cast_unsigned()),
        )?;
    }
    cpu.fm_oscillator()?;
    assert_eq!(cpu.halfwords::<8>(0x1183_e348)?, inputs);
    assert_eq!(cpu.memory.load(0x1183_37f4, 4)?, 0x0300_0000);
    assert_eq!(
        cpu.halfwords::<8>(0x1183_e4d8)?,
        [-16384, 16384, -16384, -16384, 16384, 38, -2, 16384]
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn oscillator_rejects_changed_count_kernel_or_stores() -> Result<(), Box<dyn std::error::Error>> {
    let base = wave(0, 0x165a_1cc0)?;
    for (addr, width, bits) in [
        (0x1183_37f8, 2, 7),           // short descriptor
        (0x1182_53f2, 2, 0x0c6e),      // missing masked setup
        (0x1182_5428, 4, 0x0003_4001), // altered kernel stage
        (0x1182_5436, 2, 0x0c6e),      // skipped phase store
        (0x1181_1ae0, 4, 1),           // skipped clipped sample
        (0x1181_1af6, 2, 0x0c6e),      // no output postincrement or store
    ] {
        let mut cpu = base.clone();
        cpu.memory.store(addr, width, bits)?;
        assert!(
            cpu.fm_oscillator().is_err(),
            "accepted FM change at {addr:#x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn fm_gain_truncates_both_lanes_and_tracks_each_store() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = entry()?;
    cpu.pc = 0x1181_7224;
    cpu.regs.write(false, 3, 2)?;
    cpu.regs.write(false, 11, 32768.0_f32.to_bits())?;
    cpu.regs.write(true, 10, 0x1183_e4d4)?;
    cpu.regs.write(true, 11, 0x1183_e348)?;
    cpu.regs.write(true, 15, 0x1183_e340)?;
    let inputs = [-32768.0_f32, 32767.0, 5.9, -3.7, -0.9, 0.9, 7.25, -11.5];
    for (i, sample) in (0..).zip(inputs) {
        cpu.memory.store(
            0x1183_e348 + 4 * i,
            4,
            u64::from((sample / 32768.0).to_bits()),
        )?;
    }
    let mut broken = cpu.clone();
    cpu.fm_gain()?;
    assert_eq!(
        cpu.halfwords::<8>(0x1183_e4d8)?,
        [i16::MIN, i16::MAX, 5, -3, 0, 0, 7, -11]
    );
    broken.memory.store(0x1181_726c, 2, 0x0c6e)?;
    assert!(broken.fm_gain().is_err());
    Ok(())
}
