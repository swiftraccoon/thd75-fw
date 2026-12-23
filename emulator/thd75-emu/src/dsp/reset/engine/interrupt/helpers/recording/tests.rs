// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::super::super::Cpu;
use super::*;
use crate::dsp::reset::prefix::Trace;
use anyhow::Result;
use std::{env, path::PathBuf};

const RECORDING_SP: u32 = 0x1183_e310;
const RECORDING_POOL_TEST: u32 = 0x1183_9260;
const RECORDING_MAX_SLOTS: u32 = 20;
const RECORDING_NODE_TEST: u32 = 32;
const RECORDING_WAITER_TEST: u32 = 0x1183_81c4;
const RECORDING_QUEUE_TEST: u32 = 0x1183_a670;

fn link_list(memory: &mut Memory, sentinel: u32, nodes: &[u32]) -> Result<()> {
    let mut prev = sentinel;
    for &node in nodes {
        memory.store(prev, 4, u64::from(node))?;
        memory.store(node + 4, 4, u64::from(prev))?;
        prev = node;
    }
    memory.store(prev, 4, u64::from(sentinel))?;
    memory.store(sentinel + 4, 4, u64::from(prev))?;
    Ok(())
}

fn recording_cpu(waiting: bool, free_head: u32) -> Result<Cpu> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut trace = crate::dsp::reset::prefix::run(&data, 0x1180_0000)?;
    trace.target = 0x1181_d120;
    trace.link = 0x1180_8dd0;
    trace.table = ACTIVE;
    trace.stack = RECORDING_SP;
    let mut cpu = Cpu::start(&data, &trace)?;
    cpu.regs.write(false, 10, 1)?;
    cpu.regs.write(false, 11, 0x1183_35a8)?;
    cpu.regs.write(true, 11, 0x1182_d3a8)?;
    cpu.memory.store(ACTIVE, 4, 0x0000_0200)?;
    cpu.memory.store(SELECTOR, 1, 0)?;
    cpu.memory.store(0x1183_ec00, 4, 0x1183_a200)?;
    cpu.memory.store(0x1183_ce3c, 4, 0x40)?;
    cpu.memory.store(0x1183_cd74, 4, 0x28)?;
    cpu.memory.store(0x1183_cd2c, 4, 0x18)?;
    cpu.memory.store(0x1183_cfc4, 4, 0x10)?;
    cpu.memory.store(0x1183_cdfc, 4, 0x20)?;
    let filled_node = RECORDING_POOL_TEST + 7 * RECORDING_NODE_TEST;
    let filled = if waiting {
        Vec::new()
    } else {
        vec![filled_node]
    };
    let mut free = Vec::new();
    for k in 0..RECORDING_MAX_SLOTS {
        let node = RECORDING_POOL_TEST + k * RECORDING_NODE_TEST;
        if !filled.contains(&node) {
            free.push(node);
        }
    }
    let position = free
        .iter()
        .position(|&node| node == free_head)
        .context("free head is not in the pool")?;
    free.rotate_left(position);
    let slots = u32::try_from(free.len())?;
    link_list(&mut cpu.memory, FREE, &free)?;
    link_list(&mut cpu.memory, FILLED, &filled)?;
    if waiting {
        link_list(&mut cpu.memory, WAIT, &[RECORDING_WAITER_TEST])?;
        link_list(&mut cpu.memory, RECORDING_QUEUE_TEST, &[])?;
    } else {
        link_list(&mut cpu.memory, WAIT, &[])?;
        link_list(&mut cpu.memory, RECORDING_QUEUE_TEST, &[TASK])?;
    }
    let task_state = if waiting { 2 } else { 1 };
    let waiter_state = if waiting { 3 } else { 1 };
    let ready = if waiting { 1 } else { 0x11 };
    let switch = u32::from(!waiting);
    for (address, value) in [
        (MAILBOX + 4, 24),
        (MAILBOX + 8, RECORDING_MAX_SLOTS),
        (SLOTS, slots),
        (POOL, RECORDING_POOL_TEST),
        (MAILBOX + 0x28, 0),
        (MAILBOX + 0x2c, 1),
        (MODE, 0),
        (TASK, RECORDING_QUEUE_TEST),
        (TASK + 4, RECORDING_QUEUE_TEST),
        (TASK + 8, 4),
        (TASK + 12, 0x10),
        (TASK + 20, task_state),
        (TASK + 24, RECORDING_WAITER_TEST),
        (TASK + 64, RECORDING_QUEUE_TEST),
        (RECORDING_WAITER_TEST, WAIT),
        (RECORDING_WAITER_TEST + 4, WAIT),
        (RECORDING_WAITER_TEST + 8, TASK),
        (RECORDING_WAITER_TEST + 16, waiter_state),
        (LOCK, 1),
        (READY, ready),
        (SWITCH, switch),
        (0x1183_a6e0, 5),
        (0x1183_a6e4, 0x1183_a600),
        (0x1183_a6d0, 0x1183_a600),
        (0x1183_a244, 1),
    ] {
        cpu.memory.store(address, 4, u64::from(value))?;
    }
    cpu.memory.store(PENDING, 2, 0)?;
    cpu.memory.store(COUNT, 2, u64::from(slots))?;
    link_list(&mut cpu.memory, 0x1183_a250, &[])?;
    cpu.memory.changes.clear();
    Ok(cpu)
}

fn set_recording_state(
    cpu: &mut Cpu,
    active: u8,
    flag: u8,
    remaining: u16,
    selector: u8,
) -> Result<()> {
    let destination = RECORDING_DDR
        + u32::from(selector) * RECORDING_BUFFER_BYTES
        + FRAMES.saturating_sub(u32::from(remaining)) * FRAME_BYTES;
    cpu.memory.store(ACTIVE, 1, u64::from(active))?;
    cpu.memory.store(FLAG, 1, u64::from(flag))?;
    cpu.memory.store(DESTINATION, 4, u64::from(destination))?;
    cpu.memory.store(REMAINING, 2, u64::from(remaining))?;
    cpu.memory.store(SELECTOR, 1, u64::from(selector))?;
    cpu.regs.write(true, 4, 0x1182_d388)?;
    cpu.regs.write(false, 4, ACTIVE)?;
    cpu.memory.changes.clear();
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_control_message_updates_the_scheduler_and_stack()
-> Result<(), Box<dyn std::error::Error>> {
    let base = recording_cpu(true, 0x1183_9380)?;
    // A clear flag keeps the original four-byte control path.
    let mut silent = base.clone();
    silent.memory.store(FLAG, 1, 0)?;
    silent.memory.changes.clear();
    silent.call_1d120()?;
    assert_eq!(silent.pc, 0x1180_8dd0, "silent control return");
    assert_eq!(silent.regs.read(true, 15)?, RECORDING_SP, "silent stack");
    assert_eq!(silent.regs.read(false, 4)?, 255, "silent control message");
    assert_eq!(
        silent.memory.changes,
        (RECORDING_SP..)
            .zip(0x1180_8dd0u32.to_le_bytes())
            .collect::<Vec<_>>(),
        "silent control message writes"
    );
    let mut recording = base.clone();
    recording.call_1d120()?;
    assert_eq!(recording.pc, 0x1180_8dd0, "recording control return");
    assert_eq!(
        recording.regs.read(true, 15)?,
        RECORDING_SP,
        "recording stack"
    );
    assert_eq!(
        recording.regs.read(false, 4)?,
        1,
        "recording control message"
    );
    assert_eq!(word(&recording.memory, SLOTS)?, 19, "recording slot count");
    assert_eq!(
        word(&recording.memory, READY)?,
        0x11,
        "recording ready mask"
    );
    // A different but valid free-list head must be accepted.
    let mut rotated = recording_cpu(true, 0x1183_93a0)?;
    rotated.call_1d120()?;
    assert_eq!(
        word(&rotated.memory, FILLED + 4)?,
        0x1183_93a0,
        "rotated free head was not filled"
    );
    // Wrong node references and invalid queue or count state must fail.
    for (address, value) in [
        (FREE, 0x1183_9000),
        (FREE + 4, 0x1183_9380),
        (0x1183_9384, 0x1183_9380),
        (FILLED + 4, 0x1183_93a0),
        (SLOTS, 0),
        (SLOTS, 21),
        (COUNT, 0),
        (COUNT, 19),
        (MAILBOX + 8, 0),
        (MAILBOX + 4, 23),
        (WAIT + 4, 0x1183_81cc),
        (TASK + 20, 1),
        (READY, 0),
        (RECORDING_QUEUE_TEST, TASK),
        (RECORDING_WAITER_TEST + 16, 1),
        (RECORDING_WAITER_TEST + 8, 0x1183_a51c),
    ] {
        let mut damaged = base.clone();
        damaged.memory.store(address, 4, u64::from(value))?;
        damaged.memory.changes.clear();
        assert!(
            damaged.call_1d120().is_err(),
            "accepted damaged recording state at {address:#010x}={value:#x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_control_posts_while_the_receiver_is_ready() -> Result<(), Box<dyn std::error::Error>> {
    let base = recording_cpu(false, 0x1183_9360)?;
    let mut recording = base.clone();
    recording.call_1d120()?;
    assert_eq!(recording.pc, 0x1180_8dd0, "ready recording return");
    assert_eq!(
        recording.regs.read(true, 15)?,
        RECORDING_SP,
        "ready recording stack"
    );
    assert_eq!(
        recording.regs.read(false, 4)?,
        1,
        "ready recording control message"
    );
    assert_eq!(
        word(&recording.memory, SLOTS)?,
        18,
        "ready recording slot count"
    );
    assert_eq!(
        recording.memory.load(PENDING, 2)?,
        1,
        "ready recording pending count"
    );
    assert_eq!(
        word(&recording.memory, FILLED + 4)?,
        0x1183_9360,
        "ready recording filled tail"
    );
    // A different valid free-list head and a nonzero mode must also pass.
    let mut rotated = recording_cpu(false, 0x1183_93a0)?;
    rotated.memory.store(MODE, 4, 1)?;
    rotated.memory.store(PENDING, 2, 5)?;
    rotated.memory.changes.clear();
    rotated.call_1d120()?;
    assert_eq!(
        rotated.memory.load(PENDING, 2)?,
        1,
        "mode one pending count"
    );
    for (address, value) in [
        (FREE, 0x1183_9340),
        (FILLED, 0x1183_9360),
        (SLOTS, 0),
        (COUNT, 18),
        (TASK + 20, 2),
        (READY, 1),
        (SWITCH, 0),
        (RECORDING_QUEUE_TEST, RECORDING_QUEUE_TEST),
        (RECORDING_WAITER_TEST + 16, 3),
    ] {
        let mut damaged = base.clone();
        damaged.memory.store(address, 4, u64::from(value))?;
        damaged.memory.changes.clear();
        assert!(
            damaged.call_1d120().is_err(),
            "accepted damaged ready state at {address:#010x}={value:#x}"
        );
    }
    Ok(())
}

#[test]
fn recording_descriptor_requires_half_count_and_destination()
-> Result<(), Box<dyn std::error::Error>> {
    for selector in 0..=1_u8 {
        for remaining in [1_u16, 2, 100, 2000] {
            let destination = RECORDING_DDR
                + u32::from(selector) * RECORDING_BUFFER_BYTES
                + (FRAMES - u32::from(remaining)) * FRAME_BYTES;
            Descriptor {
                destination,
                remaining,
                selector,
            }
            .validate()?;
        }
    }
    // Selector errors must not be confused with destination or buffer
    // errors. With selector 2 and the destination expected for selector
    // 2, only the selector bound rejects the descriptor before the
    // buffer check sees the second buffer's end.
    for (destination, remaining, selector, label) in [
        (RECORDING_DDR, 2000, 2, "selector"),
        (
            RECORDING_DDR + 2 * RECORDING_BUFFER_BYTES,
            2000,
            2,
            "selector",
        ),
        (RECORDING_DDR + 16, 2000, 0, "destination"),
        (
            RECORDING_DDR + RECORDING_BUFFER_BYTES,
            2000,
            0,
            "destination",
        ),
        (RECORDING_DDR, 2001, 0, "remaining"),
        (RECORDING_DDR, 0, 0, "remaining"),
    ] {
        let error = Descriptor {
            destination,
            remaining,
            selector,
        }
        .validate()
        .err()
        .with_context(|| {
            format!("accepted recording descriptor {destination:#x}/{remaining}/{selector}")
        })?;
        let message = error.root_cause().to_string();
        assert!(
            message.contains(label),
            "descriptor {destination:#x}/{remaining}/{selector} reported {message:?}, expected {label}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_boundary_clears_active_after_stop() -> Result<(), Box<dyn std::error::Error>> {
    let base = recording_cpu(false, 0x1183_9360)?;
    for (active, selector, expected_active, next) in [
        (1_u8, 0_u8, 1_u8, 1_u8),
        (1, 1, 1, 0),
        (3, 0, 0, 1),
        (3, 1, 0, 0),
    ] {
        let mut cpu = base.clone();
        set_recording_state(&mut cpu, active, 0, 1, selector)?;
        cpu.call_1d120()?;
        assert_eq!(
            cpu.memory.load(ACTIVE, 1)?,
            u64::from(expected_active),
            "boundary active {active}/{selector}"
        );
        assert_eq!(
            cpu.memory.load(FLAG, 1)?,
            0,
            "boundary flag {active}/{selector}"
        );
        assert_eq!(
            cpu.memory.load(SELECTOR, 1)?,
            u64::from(next),
            "boundary selector {active}/{selector}"
        );
        assert_eq!(
            word(&cpu.memory, DESTINATION)?,
            RECORDING_DDR + u32::from(next) * RECORDING_BUFFER_BYTES,
            "boundary destination {active}/{selector}"
        );
        assert_eq!(
            cpu.memory.load(REMAINING, 2)?,
            u64::from(u16::try_from(FRAMES)?),
            "boundary remaining {active}/{selector}"
        );
    }
    for (active, remaining, selector, destination) in [
        (1, 1, 0, RECORDING_DDR + RECORDING_BUFFER_BYTES + 0x7cf0),
        (1, 1, 2, RECORDING_DDR + 0x7cf0),
        (1, 1, 0, RECORDING_DDR + 0x7cf0 + 16),
        (2, 1, 0, RECORDING_DDR + 0x7cf0),
    ] {
        let mut cpu = base.clone();
        set_recording_state(&mut cpu, active, 0, remaining, selector)?;
        cpu.memory.store(DESTINATION, 4, u64::from(destination))?;
        assert!(
            cpu.call_1d120().is_err(),
            "accepted boundary {active}/{remaining}/{selector}/{destination:#x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_frames_validate_descriptor_and_stop_transition()
-> Result<(), Box<dyn std::error::Error>> {
    let base = recording_cpu(false, 0x1183_9360)?;
    for (flag, active, expected_active) in [(0_u8, 1_u8, 1_u8), (1, 1, 3), (0, 3, 3)] {
        let mut cpu = base.clone();
        set_recording_state(&mut cpu, active, flag, 100, 0)?;
        cpu.call_1d120()?;
        assert_eq!(
            cpu.memory.load(ACTIVE, 1)?,
            u64::from(expected_active),
            "frame active {flag}/{active}"
        );
        assert_eq!(cpu.memory.load(FLAG, 1)?, 0, "frame flag {flag}/{active}");
        assert_eq!(
            cpu.memory.load(REMAINING, 2)?,
            99,
            "frame remaining {flag}/{active}"
        );
        assert_eq!(
            word(&cpu.memory, DESTINATION)?,
            RECORDING_DDR + (FRAMES - 99) * FRAME_BYTES,
            "frame destination {flag}/{active}"
        );
    }
    for (remaining, selector, destination) in [
        (100, 0, RECORDING_DDR + RECORDING_BUFFER_BYTES),
        (2001, 0, RECORDING_DDR),
        (0, 0, RECORDING_DDR),
        (100, 2, RECORDING_DDR + 1900 * FRAME_BYTES),
        (100, 0, RECORDING_DDR + 1900 * FRAME_BYTES + 16),
    ] {
        let mut cpu = base.clone();
        set_recording_state(&mut cpu, 1, 0, remaining, selector)?;
        cpu.memory.store(DESTINATION, 4, u64::from(destination))?;
        assert!(
            cpu.call_1d120().is_err(),
            "accepted frame {remaining}/{selector}/{destination:#x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_unrecorded_block_ignores_recording_mailbox() -> Result<(), Box<dyn std::error::Error>>
{
    let mut cpu = recording_cpu(false, 0x1183_9360)?;
    cpu.memory.store(FLAG, 1, 0)?;
    cpu.memory.store(FREE, 4, 0xdead_beef)?;
    cpu.memory.store(FILLED, 4, 0xdead_beef)?;
    cpu.memory.changes.clear();
    cpu.call_1d120()?;
    assert_eq!(cpu.pc, 0x1180_8dd0, "unrecorded return");
    assert_eq!(cpu.regs.read(false, 4)?, 255, "unrecorded message");
    assert_eq!(
        cpu.memory.changes,
        (RECORDING_SP..)
            .zip(0x1180_8dd0u32.to_le_bytes())
            .collect::<Vec<_>>(),
        "unrecorded writes"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_non_posting_frame_skips_free_list_and_leaves_queue()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = recording_cpu(false, 0x1183_9360)?;
    set_recording_state(&mut cpu, 1, 0, 100, 0)?;
    cpu.memory.store(FREE, 4, 0xdead_beef)?;
    cpu.memory.store(FILLED, 4, 0xdead_beef)?;
    cpu.memory.changes.clear();
    cpu.call_1d120()?;
    assert_eq!(cpu.regs.read(false, 4)?, 255, "frame message");
    assert_eq!(cpu.memory.load(REMAINING, 2)?, 99, "frame remaining count");
    assert_eq!(
        word(&cpu.memory, FREE)?,
        0xdead_beef,
        "frame changed free head"
    );
    assert_eq!(
        word(&cpu.memory, FILLED)?,
        0xdead_beef,
        "frame changed filled head"
    );
    assert!(
        cpu.memory.changes.iter().all(|&(address, _)| {
            !(MAILBOX..MAILBOX + 0x50).contains(&address)
                && !(TASK..TASK + 68).contains(&address)
                && !(RECORDING_WAITER_TEST..RECORDING_WAITER_TEST + 20).contains(&address)
                && !(RECORDING_QUEUE_TEST..RECORDING_QUEUE_TEST + 8).contains(&address)
        }),
        "non-posting frame wrote queue state"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_boundary_posting_validates_free_list() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = recording_cpu(false, 0x1183_9360)?;
    set_recording_state(&mut cpu, 1, 0, 1, 0)?;
    cpu.memory.store(FREE, 4, 0xdead_beef)?;
    cpu.memory.changes.clear();
    assert!(
        cpu.call_1d120().is_err(),
        "accepted corrupt free list at boundary"
    );
    Ok(())
}

#[test]
fn recording_stack_address_checks_underflow() -> Result<(), Box<dyn std::error::Error>> {
    assert!(
        stack_address(0x10, -0x98).is_err(),
        "accepted stack underflow"
    );
    assert_eq!(
        stack_address(RECORDING_SP, -0x98)?,
        RECORDING_SP - 0x98,
        "wrong stack address"
    );
    Ok(())
}

fn assert_recording_q15_rejects(
    cpu: &Cpu,
    label: &str,
    mutate: impl FnOnce(&mut Cpu) -> Result<()>,
) -> Result<()> {
    let mut invalid = (*cpu).clone();
    mutate(&mut invalid)?;
    let changes = invalid.memory.changes.len();
    assert!(invalid.call_24200().is_err(), "accepted recording {label}");
    assert_eq!(
        invalid.memory.changes.len(),
        changes,
        "recording {label} wrote memory"
    );
    Ok(())
}

fn recording_q15_channel(data: &[u8], link: u32, input: u32, other: (u32, u32)) -> Result<()> {
    const SP: u32 = 0x1183_e310;
    const OUTPUT: u32 = SP + 424;
    let pairs = [
        (-1.1_f32, i16::MIN),
        (-1.0, i16::MIN),
        (-0.1, -3277),
        (0.1, 3276),
        (1.0, i16::MAX),
        (1.1, i16::MAX),
        (-0.01, -328),
        (0.01, 327),
    ];
    let mut cpu = Cpu::start(
        data,
        &Trace {
            target: 0x1182_4200,
            link,
            table: OUTPUT,
            stack: SP,
            ..Trace::default()
        },
    )?;
    cpu.regs.fadcr = 0x0200_0400;
    cpu.regs.write(true, 4, input)?;
    cpu.regs.write(false, 6, 8)?;
    cpu.memory.store(0x1183_eb54, 1, 1)?;
    cpu.memory
        .store(0x1183_3950, 1, u64::from(link == 0x1180_8d8c) + 1)?;
    let mut restart = cpu.clone();
    restart.memory.store(0x1183_eb54, 1, 0)?;
    for (i, (value, _)) in (0..8).zip(pairs) {
        cpu.memory
            .store(input + i * 4, 4, u64::from(value.to_bits()))?;
    }
    cpu.call_24200()?;
    restart.call_24200()?;
    assert_eq!(restart.pc, link, "wrong restart return link {link:#x}");
    assert_eq!(cpu.pc, link, "wrong recording return link {link:#x}");
    assert_eq!(
        cpu.regs.fadcr, 0x0200_0400,
        "FADCR not restored for {link:#x}"
    );
    for (i, (_, expected)) in (0..8).zip(pairs) {
        assert_eq!(
            cpu.memory.load(OUTPUT + i * 2, 2)?,
            u64::from(expected.cast_unsigned()),
            "recording sample {i} for {link:#x}"
        );
    }
    for (i, (value, _)) in (0..8).zip(pairs) {
        assert_eq!(
            cpu.memory.load(input + i * 4, 4)?,
            u64::from(value.to_bits()),
            "recording input {i} changed for {link:#x}"
        );
    }
    // Wrong link, count, buffers, flag and entry point must all fail
    // before the conversion writes anything.
    for (bank, register, value) in [
        (true, 3, link - 4),
        (true, 3, other.0),
        (false, 6, 24),
        (true, 4, input + 4),
        (true, 4, other.1),
        (false, 4, OUTPUT - 4),
    ] {
        assert_recording_q15_rejects(
            &cpu,
            &format!("argument {value:#x} for {link:#x}"),
            |invalid| invalid.regs.write(bank, register, value),
        )?;
    }
    assert_recording_q15_rejects(&cpu, &format!("gate clear for {link:#x}"), |invalid| {
        invalid.memory.store(0x1183_3950, 1, 0)
    })?;
    assert_recording_q15_rejects(&cpu, &format!("wrong entry for {link:#x}"), |invalid| {
        invalid.pc = 0x1182_4204;
        Ok(())
    })?;
    assert_recording_q15_rejects(&cpu, &format!("receive link for {link:#x}"), |invalid| {
        invalid.regs.write(true, 3, 0x1180_6520)
    })?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_q15_conversion_uses_eight_samples_and_guards_its_buffers()
-> Result<(), Box<dyn std::error::Error>> {
    const CHANNELS: [(u32, u32); 2] = [(0x1180_8db8, 0x1182_d388), (0x1180_8d8c, 0x1182_d3a8)];
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    for (link, input) in CHANNELS {
        let other = CHANNELS
            .into_iter()
            .find(|&(other, _)| other != link)
            .context("missing other recording channel")?;
        recording_q15_channel(&data, link, input, other)?;
    }
    Ok(())
}
