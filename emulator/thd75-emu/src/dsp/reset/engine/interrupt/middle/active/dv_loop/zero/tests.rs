// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Schedule, guard and progress checks for the DV zero-fill loops.

use super::*;
use crate::dsp::reset::prefix::Trace;
use anyhow::Result;
use std::{env, path::PathBuf};

const BASE: u32 = 0x1180_0000;
const BUFFER: u32 = 0x1182_e8fc;
const IMAGE: usize = 0x2f000;

fn put_u16(image: &mut [u8], address: u32, value: u16) -> Result<()> {
    let offset = usize::try_from(address - BASE)?;
    image
        .get_mut(offset..offset + 2)
        .context("short zero image")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u32(image: &mut [u8], address: u32, value: u32) -> Result<()> {
    let offset = usize::try_from(address - BASE)?;
    image
        .get_mut(offset..offset + 4)
        .context("short zero image")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn schedule_image() -> Result<Vec<u8>> {
    let mut image = vec![0; IMAGE];
    put_u16(&mut image, 0x1181_1f54, 0x0c66)?;
    put_u16(&mut image, 0x1181_1f56, 0x05a6)?;
    put_u32(&mut image, 0x1181_1f58, 0x0216_8940)?;
    put_u32(&mut image, 0x1181_1f5c, 0xe602_0c00)?;
    put_u16(&mut image, 0x1181_1f60, 0x0e34)?;
    put_u16(&mut image, 0x1181_1f62, 0x1c67)?;
    put_u32(&mut image, 0x1181_1f7c, 0xe623_0000)?;
    put_u16(&mut image, 0x1181_1fa2, 0x0c66)?;
    put_u32(&mut image, 0x1181_1fa4, 0x0216_8941)?;
    put_u16(&mut image, 0x1181_1fa8, 0x05a6)?;
    put_u16(&mut image, 0x1181_1faa, 0x0e34)?;
    put_u32(&mut image, 0x1181_1fac, 0x0803_4000)?;
    put_u32(&mut image, 0x1181_1fbc, 0xe2a3_0002)?;
    Ok(image)
}

fn fill_buffer(cpu: &mut Cpu) -> Result<()> {
    for offset in 0..(20 + 2 * MAX_RING + 8) {
        cpu.memory.store(BUFFER + offset, 1, 0xff)?;
    }
    cpu.memory.changes.clear();
    Ok(())
}

fn zero_cpu(first: bool, count: u32) -> Result<Cpu> {
    let image = schedule_image()?;
    let target = if first { ZERO_FIRST } else { ZERO_SECOND };
    let mut cpu = Cpu::start(
        &image,
        &Trace {
            target,
            ..Trace::default()
        },
    )?;
    cpu.regs.write(false, 1, count)?;
    cpu.regs.write(false, 3, 0)?;
    cpu.regs.write(false, 4, BUFFER + 20)?;
    cpu.regs.write(false, 5, BUFFER)?;
    cpu.regs.ilc = count;
    fill_buffer(&mut cpu)?;
    Ok(cpu)
}

fn issue_cpu(first: bool, count: u32) -> Result<Cpu> {
    let image = schedule_image()?;
    let target = if first { 0x1181_1f54 } else { 0x1181_1fa2 };
    let mut cpu = Cpu::start(
        &image,
        &Trace {
            target,
            ..Trace::default()
        },
    )?;
    cpu.regs.write(false, 1, count)?;
    cpu.regs.write(false, 5, BUFFER)?;
    cpu.regs.ilc = count;
    fill_buffer(&mut cpu)?;
    Ok(cpu)
}

fn snapshot(cpu: &Cpu) -> Result<([u32; 6], u32, u32, u32)> {
    Ok((
        [
            cpu.regs.read(false, 1)?,
            cpu.regs.read(false, 3)?,
            cpu.regs.read(false, 4)?,
            cpu.regs.read(false, 5)?,
            cpu.regs.ilc,
            cpu.pc,
        ],
        cpu.clock,
        cpu.progress.packets,
        u32::try_from(cpu.memory.changes.len())?,
    ))
}

fn assert_rejected(cpu: &mut Cpu, what: &str) -> Result<()> {
    let before = snapshot(cpu)?;
    assert!(cpu.dv_zero_loop().is_err(), "{what}");
    assert_eq!(snapshot(cpu)?, before, "{what}: progress");
    Ok(())
}

#[test]
fn zero_loop_clears_observed_eight_and_twenty_eight_entry_rings()
-> Result<(), Box<dyn std::error::Error>> {
    for first in [true, false] {
        for count in [8_u32, 28] {
            let mut cpu = zero_cpu(first, count)?;
            cpu.dv_zero_loop()?;
            let end = if first { 0x1181_1f64 } else { 0x1181_1fb0 };
            assert_eq!(cpu.pc, end, "first={first} count={count} return");
            assert_eq!(cpu.regs.read(false, 3)?, 0, "zero value");
            assert_eq!(
                cpu.regs.read(false, 4)?,
                BUFFER + 20 + 2 * count,
                "first={first} count={count} pointer"
            );
            assert_eq!(cpu.clock, count, "first={first} count={count} clock");
            assert_eq!(
                cpu.progress.packets, count,
                "first={first} count={count} packets"
            );
            assert!(cpu.loads.is_empty(), "first={first} count={count} loads");
            assert!(
                cpu.branches.is_empty(),
                "first={first} count={count} branches"
            );
            for offset in 0..(20 + 2 * MAX_RING + 8) {
                let expected: u8 = if (20..20 + 2 * count).contains(&offset) {
                    0
                } else {
                    0xff
                };
                assert_eq!(
                    cpu.memory.load(BUFFER + offset, 1)?,
                    u64::from(expected),
                    "first={first} count={count} byte {offset}"
                );
            }
            let expected: Vec<_> = (0..2 * count)
                .map(|offset| (BUFFER + 20 + offset, 0))
                .collect();
            assert_eq!(
                cpu.memory.changes, expected,
                "first={first} count={count} stores"
            );
        }
    }
    Ok(())
}

#[test]
fn zero_loop_issue_counts_setup_packet_and_body_cycles() -> Result<(), Box<dyn std::error::Error>> {
    for first in [true, false] {
        for count in [8_u32, 28] {
            let mut cpu = issue_cpu(first, count)?;
            cpu.issue()?;
            let end = if first { 0x1181_1f64 } else { 0x1181_1fb0 };
            assert_eq!(cpu.pc, end, "first={first} count={count} return");
            assert_eq!(cpu.regs.read(false, 3)?, 0, "zero value");
            assert_eq!(
                cpu.regs.read(false, 4)?,
                BUFFER + 20 + 2 * count,
                "first={first} count={count} pointer"
            );
            assert_eq!(cpu.clock, count + 1, "first={first} count={count} clock");
            assert_eq!(
                cpu.progress.packets,
                count + 1,
                "first={first} count={count} packets"
            );
            for offset in 0..2 * count {
                assert_eq!(
                    cpu.memory.load(BUFFER + 20 + offset, 1)?,
                    0,
                    "first={first} count={count} byte {offset}"
                );
            }
            assert_eq!(
                cpu.memory.load(BUFFER + 20 + 2 * count, 1)?,
                0xff,
                "first={first} count={count} overrun"
            );
        }
    }
    Ok(())
}

#[test]
fn zero_loop_rejects_corrupted_schedule_before_progress() -> Result<(), Box<dyn std::error::Error>>
{
    for first in [true, false] {
        let edits: Vec<(u32, usize, u64, &str)> = if first {
            vec![
                (0x1181_1f54, 2, 0x0c67, "marker opcode"),
                (0x1181_1f56, 2, 0x05a7, "first setup"),
                (0x1181_1f58, 4, 0x0216_8941, "second setup parallel"),
                (0x1181_1f60, 2, 0x0e35, "store opcode"),
                (0x1181_1f62, 2, 0x1c66, "kernel opcode"),
            ]
        } else {
            vec![
                (0x1181_1fa2, 2, 0x0c67, "marker opcode"),
                (0x1181_1fa4, 4, 0x0216_8940, "first setup parallel"),
                (0x1181_1fa8, 2, 0x05a7, "second setup"),
                (0x1181_1faa, 2, 0x0e35, "store opcode"),
                (0x1181_1fac, 4, 0x0803_4001, "kernel parallel"),
            ]
        };
        for (address, width, value, what) in edits {
            let mut cpu = zero_cpu(first, 8)?;
            cpu.memory.store(address, width, value)?;
            cpu.memory.changes.clear();
            assert_rejected(&mut cpu, what)?;
        }
        let mut cpu = zero_cpu(first, 8)?;
        cpu.pc = if first { ZERO_FIRST } else { ZERO_SECOND } + 2;
        assert_rejected(&mut cpu, "wrong entry")?;
    }
    Ok(())
}

#[test]
fn zero_loop_rejects_corrupted_count_and_operands_before_progress()
-> Result<(), Box<dyn std::error::Error>> {
    for first in [true, false] {
        for (count, a1, what) in [
            (0_u32, 0_u32, "zero count"),
            (29, 29, "long count"),
            (0x100, 0x100, "huge count"),
            (8, 28, "length too high"),
            (28, 8, "length too low"),
        ] {
            let mut cpu = zero_cpu(first, count)?;
            cpu.regs.write(false, 1, a1)?;
            assert_rejected(&mut cpu, what)?;
        }
        let mut cpu = zero_cpu(first, 8)?;
        cpu.regs.write(false, 3, 1)?;
        assert_rejected(&mut cpu, "nonzero value")?;
        let mut cpu = zero_cpu(first, 8)?;
        cpu.regs.write(false, 4, BUFFER + 18)?;
        assert_rejected(&mut cpu, "wrong destination")?;
        let mut cpu = zero_cpu(first, 8)?;
        cpu.regs.write(false, 5, BUFFER + 1)?;
        cpu.regs.write(false, 4, BUFFER + 21)?;
        assert_rejected(&mut cpu, "misaligned destination")?;
        let mut cpu = zero_cpu(first, 8)?;
        cpu.regs.write(false, 5, 0xffff_fffe)?;
        cpu.regs.write(false, 4, 0xffff_fffe_u32.wrapping_add(20))?;
        assert_rejected(&mut cpu, "out of range base")?;
        let mut cpu = zero_cpu(first, 28)?;
        cpu.regs.write(false, 5, 0x1183_ffdc)?;
        cpu.regs.write(false, 4, 0x1183_fff0)?;
        assert_rejected(&mut cpu, "span out of range")?;
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn stock_zero_loop_matches_guest_span() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    for (first, count) in [(true, 8_u32), (true, 28), (false, 8), (false, 28)] {
        let target = if first { ZERO_FIRST } else { ZERO_SECOND };
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 1, count)?;
        cpu.regs.write(false, 3, 0)?;
        cpu.regs.write(false, 4, BUFFER + 20)?;
        cpu.regs.write(false, 5, BUFFER)?;
        cpu.regs.ilc = count;
        fill_buffer(&mut cpu)?;
        cpu.dv_zero_loop()?;
        let end = if first { 0x1181_1f64 } else { 0x1181_1fb0 };
        assert_eq!(cpu.pc, end, "first={first} count={count} return");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            BUFFER + 20 + 2 * count,
            "first={first} count={count} pointer"
        );
        for offset in 0..2 * count {
            assert_eq!(
                cpu.memory.load(BUFFER + 20 + offset, 1)?,
                0,
                "first={first} count={count} byte {offset}"
            );
        }
        assert_eq!(
            cpu.memory.load(BUFFER + 20 + 2 * count, 1)?,
            0xff,
            "first={first} count={count} overrun"
        );
    }
    Ok(())
}
