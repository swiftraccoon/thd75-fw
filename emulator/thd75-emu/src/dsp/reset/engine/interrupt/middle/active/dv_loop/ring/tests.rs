// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Schedule, guard and progress checks for the shared receive ring loop.

use super::*;
use crate::dsp::reset::{packet::BASE, prefix::Trace};
use anyhow::Result;
use std::{env, path::PathBuf};

const RING_BASE: u32 = 0x1181_2000;
const PRE_BUFFER: u32 = 500;
const FIRST_SAMPLE: u32 = 1000;

fn put_u16(image: &mut [u8], address: u32, value: u16) -> Result<()> {
    let offset = usize::try_from(address - BASE)?;
    image
        .get_mut(offset..offset + 2)
        .context("short ring image")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u32(image: &mut [u8], address: u32, value: u32) -> Result<()> {
    let offset = usize::try_from(address - BASE)?;
    image
        .get_mut(offset..offset + 4)
        .context("short ring image")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn schedule_image() -> Result<Vec<u8>> {
    let mut image = vec![0; 0x1_2100];
    put_u32(&mut image, 0x1181_1edc, 0xed80_3840)?;
    put_u32(&mut image, 0x1181_1efc, 0xefe3_028c)?;
    put_u16(&mut image, 0x1181_1ecc, 0x0de7)?;
    put_u16(&mut image, 0x1181_1ece, 0xdaef)?;
    put_u32(&mut image, 0x1181_1ed0, 0x0394_9a41)?;
    put_u16(&mut image, 0x1181_1ed4, 0x2640)?;
    put_u16(&mut image, 0x1181_1ed6, 0x2c67)?;
    put_u16(&mut image, 0x1181_1ed8, 0xc0c6)?;
    put_u16(&mut image, 0x1181_1eda, 0x9262)?;
    put_u16(&mut image, 0x1181_1ee0, 0x4bfc)?;
    put_u16(&mut image, 0x1181_1ee2, 0x8f48)?;
    put_u16(&mut image, 0x1181_1ee4, 0x2d66)?;
    put_u16(&mut image, 0x1181_1ee6, 0x73ce)?;
    put_u16(&mut image, 0x1181_1ee8, 0x4a66)?;
    put_u16(&mut image, 0x1181_1eea, 0x0c6e)?;
    put_u16(&mut image, 0x1181_1eec, 0x0c6e)?;
    put_u16(&mut image, 0x1181_1eee, 0x1c66)?;
    put_u16(&mut image, 0x1181_1ef0, 0xe1ba)?;
    put_u16(&mut image, 0x1181_1ef2, 0x2346)?;
    Ok(image)
}

fn ring_cpu(ring: u32, index: u32) -> Result<Cpu> {
    let image = schedule_image()?;
    let mut cpu = Cpu::start(
        &image,
        &Trace {
            target: ENTRY,
            ..Trace::default()
        },
    )?;
    cpu.regs.write(false, 1, ring)?;
    cpu.regs.write(false, 3, 0xdead_beef)?;
    cpu.regs.write(false, 4, index)?;
    cpu.regs.write(false, 5, RING_BASE)?;
    cpu.regs.write(false, 6, 0x1234)?;
    cpu.regs.write(false, 7, 0x5678)?;
    cpu.regs
        .write(true, 5, ring.checked_sub(1).context("zero ring")?)?;
    cpu.regs.write(true, 7, 0)?;
    cpu.memory.store(RING_BASE + 18, 2, u64::from(PRE_BUFFER))?;
    for i in 0..MAX_RING {
        cpu.memory
            .store(RING_BASE + 20 + 2 * i, 2, u64::from(FIRST_SAMPLE + i))?;
    }
    cpu.memory.changes.clear();
    Ok(cpu)
}

fn snapshot(cpu: &Cpu) -> Result<([u32; 8], u32, u32, u32)> {
    Ok((
        [
            cpu.regs.read(false, 1)?,
            cpu.regs.read(false, 3)?,
            cpu.regs.read(false, 4)?,
            cpu.regs.read(false, 5)?,
            cpu.regs.read(false, 6)?,
            cpu.regs.read(false, 7)?,
            cpu.regs.read(true, 5)?,
            cpu.regs.read(true, 7)?,
        ],
        cpu.regs.ilc,
        cpu.pc,
        cpu.clock,
    ))
}

fn assert_rejected(cpu: &mut Cpu, what: &str) -> Result<()> {
    let before = snapshot(cpu)?;
    let changes = cpu.memory.changes.len();
    assert!(cpu.dv_ring_loop().is_err(), "{what}");
    assert_eq!(snapshot(cpu)?, before, "{what}: register progress");
    assert_eq!(cpu.memory.changes.len(), changes, "{what}: memory changes");
    Ok(())
}

#[test]
fn ring_loop_advances_observed_eight_and_twenty_eight_entry_rings()
-> Result<(), Box<dyn std::error::Error>> {
    for (ring, index, sum, final_index, last_sample) in [
        (8_u32, 1_u32, 8028_u32, 1_u32, 1000_u32),
        (28, u32::MAX, 27_851, 27, 1026),
    ] {
        let mut cpu = ring_cpu(ring, index)?;
        cpu.dv_ring_loop()?;
        assert_eq!(cpu.pc, END, "ring {ring} did not return");
        assert_eq!(cpu.regs.ilc, 0, "ring {ring} did not clear ILC");
        assert_eq!(cpu.regs.read(false, 6)?, ring, "ring {ring} bound");
        assert_eq!(cpu.regs.read(false, 3)?, sum, "ring {ring} sum");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            final_index,
            "ring {ring} final index"
        );
        assert_eq!(
            cpu.regs.read(false, 7)?,
            last_sample,
            "ring {ring} last sample"
        );
        assert!(cpu.memory.changes.is_empty(), "ring {ring} stored");
        assert!(cpu.loads.is_empty(), "ring {ring} left a load");
        assert!(cpu.branches.is_empty(), "ring {ring} left a branch");
    }
    Ok(())
}

#[test]
fn ring_loop_rejects_corrupted_schedule_before_progress() -> Result<(), Box<dyn std::error::Error>>
{
    for (address, width, value, what) in [
        (0x1181_1ecc, 2, 0x0de6_u64, "SPLOOP instead of SPLOOPD"),
        (0x1181_1ece, 2, 0xda6f, "setup move"),
        (0x1181_1ed0, 4, 0x0394_9a40, "wide body parallel bit"),
        (0x1181_1ed8, 2, 0xc0c7, "masked move"),
        (0x1181_1eea, 2, 0x0c6f, "body NOP"),
        (0x1181_1eee, 2, 0x1c67, "kernel"),
        (0x1181_1ef0, 2, 0xe1bb, "last body"),
    ] {
        let mut cpu = ring_cpu(8, 1)?;
        cpu.memory.store(address, width, value)?;
        cpu.memory.changes.clear();
        assert_rejected(&mut cpu, what)?;
    }
    let mut cpu = ring_cpu(8, 1)?;
    cpu.pc = ENTRY + 1;
    assert_rejected(&mut cpu, "wrong entry")?;
    Ok(())
}

#[test]
fn ring_loop_rejects_corrupted_guards_before_progress() -> Result<(), Box<dyn std::error::Error>> {
    for (ring, b5, base, what) in [
        (0_u32, 0_u32, RING_BASE, "zero ring"),
        (29, 28, RING_BASE, "long ring"),
        (8, 8, RING_BASE, "count too high"),
        (8, 6, RING_BASE, "count too low"),
        (8, 7, RING_BASE + 1, "misaligned base"),
        (8, 7, 0xffff_fffe, "overflow base"),
        (8, 7, 0x1183_fffe, "out of range base"),
    ] {
        let mut cpu = ring_cpu(8, 1)?;
        cpu.regs.write(false, 1, ring)?;
        cpu.regs.write(true, 5, b5)?;
        cpu.regs.write(false, 5, base)?;
        assert_rejected(&mut cpu, what)?;
    }
    let mut cpu = ring_cpu(8, 1)?;
    cpu.regs.write(false, 4, 0x4000_0000)?;
    assert_rejected(&mut cpu, "out of range index")?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn stock_ring_loop_matches_schedule_and_advances() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut cpu = Cpu::start(
        &data,
        &Trace {
            target: ENTRY,
            ..Trace::default()
        },
    )?;
    cpu.regs.write(false, 1, 28)?;
    cpu.regs.write(false, 3, 0x1182_e8fe)?;
    cpu.regs.write(false, 4, u32::MAX)?;
    cpu.regs.write(false, 5, 0x1182_e8fc)?;
    cpu.regs.write(false, 6, 2)?;
    cpu.regs.write(false, 7, 0x2383_253a)?;
    cpu.regs.write(true, 5, 27)?;
    cpu.regs.write(true, 7, 0)?;
    cpu.memory.changes.clear();
    cpu.dv_ring_loop()?;
    assert_eq!(cpu.pc, END, "stock ring loop did not return");
    assert_eq!(cpu.regs.ilc, 0, "stock ring loop did not clear ILC");
    assert_eq!(cpu.regs.read(false, 6)?, 28, "stock ring length");
    assert_eq!(cpu.regs.read(false, 3)?, 0, "stock ring accumulator");
    assert_eq!(cpu.regs.read(false, 4)?, 27, "stock ring index");
    assert!(cpu.memory.changes.is_empty(), "stock ring loop stored");
    Ok(())
}
