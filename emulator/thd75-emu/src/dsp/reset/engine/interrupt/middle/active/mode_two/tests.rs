// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Operands and issue timing in the channel mode 2 receiver.

use super::Cpu;
use crate::dsp::reset::{
    packet::{BASE, Op},
    prefix::Trace,
};
use anyhow::{Context as _, Result};
use std::{env, path::PathBuf};

#[test]
fn reset_stores_a_full_pair_at_unscaled_byte_offsets() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = Cpu::start(&[0; 32], &Trace::default())?;
    cpu.regs.write(false, 7, BASE)?;
    cpu.regs.write(false, 2, 0x0403_0201)?;
    cpu.regs.write(false, 3, 0x0807_0605)?;
    cpu.regs.write(false, 5, 6)?;
    cpu.regs.write(false, 4, 14)?;
    for (pc, bits, offset) in [(0x1181_d92e, 0xa5b4, 6), (0x1181_d936, 0x85b4, 14)] {
        cpu.shared_packet([Op {
            pc,
            bits,
            short: true,
            header: 0xeda7_0cb2,
            parallel: true,
            next: pc + 2,
        }])?;
        assert_eq!(cpu.memory.load(BASE + offset, 8)?, 0x0807_0605_0403_0201);
    }
    assert_eq!(cpu.memory.changes.len(), 16);
    Ok(())
}

#[test]
fn mpysu_signs_only_the_first_low_half_and_waits_one_slot() -> Result<(), Box<dyn std::error::Error>>
{
    // MPYSU.M2X B4,A10,B4. The second half is unsigned even with bit 15 set.
    let mut cpu = Cpu::start(
        &[0; 32],
        &Trace {
            target: BASE,
            ..Trace::default()
        },
    )?;
    cpu.memory.store(BASE, 4, 0x0228_9d82)?;
    cpu.regs.write(true, 4, 0x1234_fffd)?;
    cpu.regs.write(false, 10, 0xff00_ffff)?;
    cpu.issue()?;
    cpu.issue()?;
    assert_eq!(cpu.regs.read(true, 4)?, 0x1234_fffd);
    cpu.retire()?;
    assert_eq!(cpu.regs.read(true, 4)?, (-3_i32 * 65_535).cast_unsigned());
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn padding_writes_one_word_and_rejects_a_changed_mask_before_storing()
-> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let dest = 0x1183_e368;
    for valid in [true, false] {
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_a248,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 3, dest)?;
        cpu.regs.write(true, 0, 1)?;
        cpu.memory.store(dest, 8, u64::MAX)?;
        if !valid {
            cpu.memory.store(0x1180_a250, 2, 0x2ce6)?;
        }
        let before = cpu.memory.changes.len();
        let result = cpu.mode_two_padding();
        if valid {
            result?;
            assert_eq!(cpu.memory.changes.len() - before, 4);
            assert_eq!(cpu.memory.load(dest, 8)?, 0xffff_ffff_0000_0000);
            assert_eq!((cpu.pc, cpu.clock), (0x1180_a26a, 9));
        } else {
            assert!(result.is_err());
            assert_eq!(cpu.memory.changes.len(), before);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn mode_two_fir_matches_an_independent_55_tap_convolution() -> Result<(), Box<dyn std::error::Error>>
{
    const CHANNEL: u32 = 0x1182_d5a8;
    const DESC: u32 = CHANNEL + 0x2940;
    const HISTORY: u32 = CHANNEL + 0x2978;
    const TAPS: u32 = 0x1183_c600;
    const SP: u32 = 0x1183_e308;
    const INPUT: u32 = SP + 200;
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut cpu = Cpu::start(
        &data,
        &Trace {
            target: 0x1182_7560,
            stack: SP,
            link: 0x1180_9df6,
            table: DESC,
            ..Trace::default()
        },
    )?;
    cpu.regs.write(false, 6, INPUT)?;
    cpu.regs.write(true, 4, INPUT + 48)?;
    for (offset, value) in [(0, TAPS), (4, HISTORY), (8, 0x0037_0018)] {
        cpu.memory.store(DESC + offset, 4, u64::from(value))?;
    }

    // The guest reads 14 groups of four coefficients. Poison the
    // unused final lane to check that only 55 taps contribute.
    cpu.memory.store(TAPS + 110, 2, 0x6556)?;
    let taps = cpu.halfwords::<55>(TAPS)?;
    let mut window = [0_i16; 78];
    for (i, sample) in (0..).zip(&mut window) {
        *sample = i16::try_from(i * 319 % 1817)? - 908;
        let ptr = if i < 54 {
            HISTORY + 48 + 2 * i
        } else {
            INPUT + 2 * (i - 54)
        };
        cpu.memory
            .store(ptr, 2, u64::from(sample.cast_unsigned()))?;
    }
    cpu.mode_two_fir(CHANNEL)?;
    assert_eq!(cpu.halfwords::<78>(HISTORY)?, window);
    let output = cpu.halfwords::<24>(INPUT + 48)?;
    for (row, y) in window.array_windows::<55>().zip(output) {
        let sum: i32 = row
            .iter()
            .zip(taps)
            .map(|(x, h)| i32::from(*x) * i32::from(h))
            .sum();
        assert_eq!(i32::from(y), sum >> 15);
    }
    Ok(())
}
