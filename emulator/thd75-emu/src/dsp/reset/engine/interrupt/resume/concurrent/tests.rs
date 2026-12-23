// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::dsp::reset::engine::{
    Trace,
    schedule::{Handoff, Wait},
    tasks::Task,
};
use anyhow::Result;

mod live;

const READY: u32 = tasks::READY;
const HEADS: u32 = tasks::HEADS;
const LOCK: u32 = super::super::super::LOCK;
const RECEIVER_MAILBOX: u32 = 0x1183_a200;
const RECEIVER_PRIORITY: u32 = 4;
const IDLE_PRIORITY: u32 = 0;
const READY_MASK: u32 = (1 << IDLE_PRIORITY) | (1 << WORKER_PRIORITY) | (1 << RECEIVER_PRIORITY);

const TASK0_RECORD: u32 = 0x1183_a438;
const WORKER_RECORD: u32 = 0x1183_a484;
const RECEIVER_RECORD: u32 = 0x1183_a4d0;
const TASK3_RECORD: u32 = 0x1183_a51c;
const TASK4_RECORD: u32 = 0x1183_a568;
const TASK5_RECORD: u32 = 0x1183_a5b4;
const TASK6_RECORD: u32 = 0x1183_a600;

const WORKER_HEAD: u32 = WORKER_MAILBOX + 0x18;
const WORKER_TAIL: u32 = WORKER_MAILBOX + 0x1c;
const WORKER_FREE: u32 = WORKER_MAILBOX + 0x20;
const WORKER_WAIT: u32 = WORKER_MAILBOX + 0x38;
const WORKER_SLOTS_FIELD: u32 = WORKER_MAILBOX + 0x10;
const WORKER_WIDTH_FIELD: u32 = WORKER_MAILBOX + 4;
const WORKER_MAX_SLOTS_FIELD: u32 = WORKER_MAILBOX + 8;
const WORKER_POOL_FIELD: u32 = WORKER_MAILBOX + 0x14;
const WORKER_POOL: u32 = 0x1183_94e0;
const WORKER_NODE_SIZE: u32 = WORKER_WIDTH + 8;
const WORKER_NODE: u32 = WORKER_POOL + 4 * WORKER_NODE_SIZE;
const WORKER_FREE_PENULTIMATE: u32 = WORKER_POOL + 6 * WORKER_NODE_SIZE;
const WORKER_FREE_LAST: u32 = WORKER_POOL + 7 * WORKER_NODE_SIZE;
const WORKER_WAITER: u32 = 0x1183_7dcc;
const WORKER_SAVED_FRAME: u32 = 0x1183_7d70;

const DSTAR_MESSAGE_A: [u8; 32] = [
    1, 0, 0, 0, 0xe0, 0xbb, 0x83, 0x11, 0xb8, 0xc9, 0, 0x80, 0x1c, 0xd5, 0, 0x80, 0, 0, 0, 0x80, 0,
    0, 0, 0, 0x50, 0, 0, 0, 0, 0, 0, 0,
];
const DSTAR_MESSAGE_B: [u8; 32] = [
    1, 0, 0, 0, 0xe0, 0xbb, 0x83, 0x11, 0x34, 0xd5, 0, 0x80, 0x98, 0xe0, 0, 0x80, 0, 0, 0, 0x80, 0,
    0, 0, 0, 0x50, 0, 1, 0, 0, 0, 0, 0,
];

const RECEIVER_HEAD: u32 = RECEIVER_MAILBOX + 0x18;
const RECEIVER_TAIL: u32 = RECEIVER_MAILBOX + 0x1c;
const RECEIVER_FREE: u32 = RECEIVER_MAILBOX + 0x20;
const RECEIVER_WAIT: u32 = RECEIVER_MAILBOX + 0x38;
const RECEIVER_NODE: u32 = 0x1183_9420;
const RECEIVER_WAITER: u32 = 0x1183_81c4;
const RECEIVER_SAVED_FRAME: u32 = 0x1183_8168;

const RING: u32 = 0x8000_9800;
const DV_BUILDER: u32 = 0x8000_3e40;

const TASK_HEAD: u32 = TASK_MAILBOX + 0x18;
const TASK_TAIL: u32 = TASK_MAILBOX + 0x1c;
const TASK_FREE: u32 = TASK_MAILBOX + 0x20;
const TASK_WAIT: u32 = TASK_MAILBOX + 0x38;
const TASK_SLOTS_FIELD: u32 = TASK_MAILBOX + 0x10;
const TASK_WIDTH_FIELD: u32 = TASK_MAILBOX + 4;
const TASK_MAX_SLOTS_FIELD: u32 = TASK_MAILBOX + 8;
const TASK_POOL_FIELD: u32 = TASK_MAILBOX + 0x14;
const TASK_NODE_SIZE: u32 = TASK_WIDTH + 8;
const TASK_NODE: u32 = TASK_POOL;
const TASK_WAITER: u32 = 0x1183_89e4;
const TASK_SAVED_FRAME: u32 = 0x1183_8988;

const APRS_HEAD: u32 = APRS_MAILBOX + 0x18;
const APRS_TAIL: u32 = APRS_MAILBOX + 0x1c;
const APRS_FREE: u32 = APRS_MAILBOX + 0x20;
const APRS_WAIT: u32 = APRS_MAILBOX + 0x38;
const APRS_SLOTS_FIELD: u32 = APRS_MAILBOX + 0x10;
const APRS_WIDTH_FIELD: u32 = APRS_MAILBOX + 4;
const APRS_MAX_SLOTS_FIELD: u32 = APRS_MAILBOX + 8;
const APRS_POOL_FIELD: u32 = APRS_MAILBOX + 0x14;
const APRS_NODE_SIZE: u32 = APRS_WIDTH + 8;
const APRS_NODE: u32 = APRS_POOL;
const APRS_OFFSET: u32 = 0;
const APRS_WAITER: u32 = 0x1183_85e4;
const APRS_SAVED_FRAME: u32 = 0x1183_8588;

fn put(cpu: &mut Cpu, address: u32, value: u32) -> Result<()> {
    cpu.memory.store(address, 4, u64::from(value))?;
    Ok(())
}

fn put16(cpu: &mut Cpu, address: u32, value: u32) -> Result<()> {
    cpu.memory.store(address, 2, u64::from(value))?;
    Ok(())
}

fn post() -> Post {
    Post {
        mailbox: RECEIVER_MAILBOX,
        record: 0x1183_65fc,
        node: 0x1183_9260,
        receiver: 2,
        ready: 0x13,
        ring: RING,
        builder: 0x8000_55e0,
        payload: [0; 16],
        count: 1,
    }
}

fn tasks() -> Vec<Task> {
    [
        (
            TASK0_RECORD,
            1,
            0xc203_5ae0,
            0x1183_6260,
            0x400,
            0x1183_6618,
        ),
        (
            WORKER_RECORD,
            WORKER_PRIORITY,
            0x1182_5840,
            0x1183_6660,
            0x1800,
            0x1183_7e18,
        ),
        (
            RECEIVER_RECORD,
            RECEIVER_PRIORITY,
            0x1180_f420,
            0x1183_7e60,
            0x400,
            0x1183_8218,
        ),
        (
            TASK3_RECORD,
            1,
            0x1182_6ba0,
            0x1183_8260,
            0x400,
            0x1183_8618,
        ),
        (
            TASK4_RECORD,
            3,
            0x1182_5540,
            0x1183_8660,
            0x400,
            0x1183_8a18,
        ),
        (
            TASK5_RECORD,
            1,
            0x1182_8220,
            0x1183_8a60,
            0x400,
            0x1183_8e18,
        ),
        (
            TASK6_RECORD,
            IDLE_PRIORITY,
            0x1182_8ce0,
            0x1183_8e60,
            0x400,
            0x1183_9218,
        ),
    ]
    .into_iter()
    .map(|(record, priority, entry, base, size, sp)| Task {
        record,
        priority,
        entry,
        base,
        size,
        sp,
    })
    .collect()
}

fn handoffs() -> Vec<Handoff> {
    [
        (
            2,
            0x1f,
            0x1183_8258,
            Some((RECEIVER_MAILBOX, RECEIVER_SAVED_FRAME)),
        ),
        (4, 0xf, 0x1183_8a58, Some((0x1183_a2b0, 0x1183_8988))),
        (
            1,
            0x7,
            0x1183_7e58,
            Some((WORKER_MAILBOX, WORKER_SAVED_FRAME)),
        ),
        (0, 0x3, 0x1183_6658, None),
        (3, 0x3, 0x1183_8658, Some((0x1183_a308, 0x1183_8588))),
        (5, 0x3, 0x1183_8e58, None),
        (6, 0x1, 0x1183_9258, None),
    ]
    .into_iter()
    .map(|(index, ready, stack, wait)| Handoff {
        index,
        ready,
        stack,
        wait: wait.map(|(mailbox, saved)| Wait { mailbox, saved }),
    })
    .collect()
}

fn queues(cpu: &mut Cpu) -> Result<()> {
    for priority in 0..16 {
        let head = HEADS + 8 * priority;
        put(cpu, head, head)?;
        put(cpu, head + 4, head)?;
    }
    for (record, head) in [
        (TASK6_RECORD, HEADS + 8 * IDLE_PRIORITY),
        (WORKER_RECORD, HEADS + 8 * WORKER_PRIORITY),
        (RECEIVER_RECORD, HEADS + 8 * RECEIVER_PRIORITY),
    ] {
        put(cpu, head, record)?;
        put(cpu, head + 4, record)?;
        put(cpu, record, head)?;
        put(cpu, record + 4, head)?;
    }
    Ok(())
}

fn records(cpu: &mut Cpu) -> Result<()> {
    for (record, saved, state, waiter) in [
        (TASK0_RECORD, 0x1183_65e8, 3, 0),
        (WORKER_RECORD, WORKER_SAVED_FRAME, 1, WORKER_WAITER),
        (RECEIVER_RECORD, RECEIVER_SAVED_FRAME, 1, RECEIVER_WAITER),
        (TASK3_RECORD, 0x1183_8588, 2, 0x1183_85e4),
        (TASK4_RECORD, 0x1183_8988, 2, 0x1183_89e4),
        (TASK5_RECORD, 0x1183_8de8, 3, 0),
        (TASK6_RECORD, 0x1183_90c8, 1, 0),
    ] {
        put(cpu, record + 16, saved)?;
        put(cpu, record + 20, state)?;
        put(cpu, record + 24, waiter)?;
    }
    Ok(())
}

fn worker_mailbox(cpu: &mut Cpu) -> Result<()> {
    let free_nodes = [
        WORKER_POOL,
        WORKER_POOL + WORKER_NODE_SIZE,
        WORKER_POOL + 2 * WORKER_NODE_SIZE,
        WORKER_POOL + 3 * WORKER_NODE_SIZE,
        WORKER_POOL + 5 * WORKER_NODE_SIZE,
        WORKER_FREE_PENULTIMATE,
        WORKER_FREE_LAST,
    ];
    put(cpu, WORKER_WIDTH_FIELD, WORKER_WIDTH)?;
    put(cpu, WORKER_MAX_SLOTS_FIELD, WORKER_SLOTS)?;
    put(cpu, WORKER_SLOTS_FIELD, WORKER_SLOTS - 1)?;
    put(cpu, WORKER_POOL_FIELD, WORKER_POOL)?;
    put(cpu, WORKER_HEAD, WORKER_NODE)?;
    put(cpu, WORKER_TAIL, WORKER_NODE)?;
    put(cpu, WORKER_WAIT, WORKER_WAIT)?;
    put(cpu, WORKER_WAIT + 4, WORKER_WAIT)?;
    let mut prev = WORKER_FREE;
    for (i, &node) in free_nodes.iter().enumerate() {
        let next = free_nodes.get(i + 1).copied().unwrap_or(WORKER_FREE);
        put(cpu, node, next)?;
        put(cpu, node + 4, prev)?;
        prev = node;
    }
    put(
        cpu,
        WORKER_FREE,
        free_nodes.first().copied().context("free head")?,
    )?;
    put(cpu, WORKER_FREE + 4, prev)?;
    put(cpu, WORKER_NODE, WORKER_HEAD)?;
    put(cpu, WORKER_NODE + 4, WORKER_HEAD)?;
    for (offset, value) in [
        (8, WORKER_KIND),
        (12, 3),
        (16, 0x0000_30c0),
        (20, 0x0014_fff0),
        (24, 0x0004_fff6),
        (28, 0),
        (32, 0),
        (36, 0),
    ] {
        put(cpu, WORKER_NODE + offset, value)?;
    }
    Ok(())
}

fn set_worker_message(cpu: &mut Cpu, message: [u8; 32]) -> Result<()> {
    for (offset, byte) in message.into_iter().enumerate() {
        let offset = u32::try_from(offset)?;
        cpu.memory
            .store(WORKER_NODE + 8 + offset, 1, u64::from(byte))?;
    }
    Ok(())
}

fn receiver_mailbox(cpu: &mut Cpu) -> Result<()> {
    put(cpu, RECEIVER_MAILBOX + 0x10, 19)?;
    put(cpu, RECEIVER_HEAD, RECEIVER_NODE)?;
    put(cpu, RECEIVER_TAIL, RECEIVER_NODE)?;
    put(cpu, RECEIVER_FREE, 0x1183_9440)?;
    put(cpu, RECEIVER_WAIT, RECEIVER_WAIT)?;
    put(cpu, RECEIVER_WAIT + 4, RECEIVER_WAIT)?;
    put(cpu, RECEIVER_NODE, RECEIVER_HEAD)?;
    put(cpu, RECEIVER_NODE + 4, RECEIVER_HEAD)?;
    put(cpu, RECEIVER_NODE + 8, 0)?;
    put(cpu, RECEIVER_NODE + 12, DV_BUILDER)?;
    put(cpu, RECEIVER_NODE + 16, 1)?;
    Ok(())
}

fn aprs_mailbox(cpu: &mut Cpu) -> Result<()> {
    let free_nodes = [
        APRS_POOL,
        APRS_POOL + APRS_NODE_SIZE,
        APRS_POOL + 2 * APRS_NODE_SIZE,
        APRS_POOL + 3 * APRS_NODE_SIZE,
    ];
    put(cpu, APRS_WIDTH_FIELD, APRS_WIDTH)?;
    put(cpu, APRS_MAX_SLOTS_FIELD, APRS_SLOTS)?;
    put(cpu, APRS_SLOTS_FIELD, APRS_SLOTS)?;
    put(cpu, APRS_POOL_FIELD, APRS_POOL)?;
    put(cpu, APRS_HEAD, APRS_HEAD)?;
    put(cpu, APRS_TAIL, APRS_HEAD)?;
    put(cpu, APRS_WAIT, APRS_WAIT)?;
    put(cpu, APRS_WAIT + 4, APRS_WAIT)?;
    let mut prev = APRS_FREE;
    for (i, &node) in free_nodes.iter().enumerate() {
        let next = free_nodes.get(i + 1).copied().unwrap_or(APRS_FREE);
        put(cpu, node, next)?;
        put(cpu, node + 4, prev)?;
        prev = node;
    }
    put(
        cpu,
        APRS_FREE,
        free_nodes.first().copied().context("free head")?,
    )?;
    put(cpu, APRS_FREE + 4, prev)?;
    Ok(())
}

fn mailboxes(cpu: &mut Cpu) -> Result<()> {
    put(cpu, READY, READY_MASK)?;
    worker_mailbox(cpu)?;
    receiver_mailbox(cpu)?;
    aprs_mailbox(cpu)?;
    for (node, head, owner) in [
        (WORKER_WAITER, WORKER_WAIT, WORKER_RECORD),
        (RECEIVER_WAITER, RECEIVER_WAIT, RECEIVER_RECORD),
        (APRS_WAITER, APRS_WAIT, TASK3_RECORD),
    ] {
        put(cpu, node, head)?;
        put(cpu, node + 4, head)?;
        put(cpu, node + 8, owner)?;
    }
    Ok(())
}

fn fixture() -> Result<Cpu> {
    let mut cpu = Cpu::start(&vec![0; 0x4_0000], &Trace::default())?;
    cpu.progress.ready = 0x1f;
    cpu.exited = vec![0, 5];
    cpu.progress.tasks = tasks();
    cpu.progress.handoffs = handoffs();
    queues(&mut cpu)?;
    records(&mut cpu)?;
    mailboxes(&mut cpu)?;
    Ok(cpu)
}

fn task_mailbox(cpu: &mut Cpu, message: [u32; 4]) -> Result<()> {
    let free_nodes = [
        TASK_POOL + TASK_NODE_SIZE,
        TASK_POOL + 2 * TASK_NODE_SIZE,
        TASK_POOL + 3 * TASK_NODE_SIZE,
        TASK_POOL + 4 * TASK_NODE_SIZE,
        TASK_POOL + 5 * TASK_NODE_SIZE,
        TASK_POOL + 6 * TASK_NODE_SIZE,
        TASK_POOL + 7 * TASK_NODE_SIZE,
    ];
    put(cpu, TASK_WIDTH_FIELD, TASK_WIDTH)?;
    put(cpu, TASK_MAX_SLOTS_FIELD, TASK_SLOTS)?;
    put(cpu, TASK_SLOTS_FIELD, TASK_SLOTS - 1)?;
    put(cpu, TASK_POOL_FIELD, TASK_POOL)?;
    put(cpu, TASK_HEAD, TASK_NODE)?;
    put(cpu, TASK_TAIL, TASK_NODE)?;
    put(cpu, TASK_WAIT, TASK_WAIT)?;
    put(cpu, TASK_WAIT + 4, TASK_WAIT)?;
    let mut prev = TASK_FREE;
    for (i, &node) in free_nodes.iter().enumerate() {
        let next = free_nodes.get(i + 1).copied().unwrap_or(TASK_FREE);
        put(cpu, node, next)?;
        put(cpu, node + 4, prev)?;
        prev = node;
    }
    put(
        cpu,
        TASK_FREE,
        free_nodes.first().copied().context("free head")?,
    )?;
    put(cpu, TASK_FREE + 4, prev)?;
    put(cpu, TASK_NODE, TASK_HEAD)?;
    put(cpu, TASK_NODE + 4, TASK_HEAD)?;
    for (offset, value) in message.into_iter().enumerate() {
        let offset = u32::try_from(offset * 4 + 8)?;
        put(cpu, TASK_NODE + offset, value)?;
    }
    Ok(())
}

fn task_frame(cpu: &mut Cpu) -> Result<()> {
    // The saved task 4 frame resumes through the scheduler and stores
    // the message buffer pointer at SP+68.
    put(cpu, TASK_SAVED_FRAME + 4, RESUME)?;
    put(cpu, TASK_SAVED_FRAME + 48, RESUME)?;
    put(cpu, TASK_SAVED_FRAME + 68, TASK_MESSAGE_COPY)?;
    Ok(())
}

fn pending_fixture_with(message: [u32; 4]) -> Result<Cpu> {
    let mut cpu = fixture()?;
    for (record, priority) in [
        (WORKER_RECORD, WORKER_PRIORITY),
        (RECEIVER_RECORD, RECEIVER_PRIORITY),
    ] {
        let head = HEADS + 8 * priority;
        put(&mut cpu, head, head)?;
        put(&mut cpu, head + 4, head)?;
        put(&mut cpu, record, head)?;
        put(&mut cpu, record + 4, head)?;
    }
    let queue = HEADS + 8 * TASK_PRIORITY;
    put(&mut cpu, queue, TASK4_RECORD)?;
    put(&mut cpu, queue + 4, TASK4_RECORD)?;
    put(&mut cpu, TASK4_RECORD, queue)?;
    put(&mut cpu, TASK4_RECORD + 4, queue)?;
    put(&mut cpu, TASK4_RECORD + 8, TASK_PRIORITY)?;
    put(&mut cpu, TASK4_RECORD + 12, 1 << TASK_PRIORITY)?;
    put(&mut cpu, TASK4_RECORD + 16, TASK_SAVED_FRAME)?;
    put(&mut cpu, TASK4_RECORD + 20, 1)?;
    put(&mut cpu, TASK4_RECORD + 24, TASK_WAITER)?;
    put(&mut cpu, TASK4_RECORD + 64, queue)?;
    put(&mut cpu, TASK_WAITER, TASK_WAIT)?;
    put(&mut cpu, TASK_WAITER + 4, TASK_WAIT)?;
    put(&mut cpu, TASK_WAITER + 8, TASK4_RECORD)?;
    put(&mut cpu, TASK6_RECORD + 8, IDLE_PRIORITY)?;
    put(&mut cpu, TASK6_RECORD + 12, 1 << IDLE_PRIORITY)?;
    put(&mut cpu, TASK6_RECORD + 64, HEADS)?;
    put(&mut cpu, READY, 0x9)?;
    put(&mut cpu, LOCK, 1)?;
    put(&mut cpu, LOCK + 8, 1)?;
    put(&mut cpu, 0x1183_a6e4, TASK6_RECORD)?;
    put(&mut cpu, 0x1183_a6e8, HEADS)?;
    task_frame(&mut cpu)?;
    task_mailbox(&mut cpu, message)?;
    for (offset, value) in message.into_iter().enumerate() {
        let offset = u32::try_from(offset * 4)?;
        put(&mut cpu, TASK_MESSAGE_COPY + offset, value)?;
    }
    Ok(cpu)
}

fn pending_fixture() -> Result<Cpu> {
    pending_fixture_with(TASK_MESSAGE_A)
}

fn assert_worker_rejected(base: &Cpu, post: &Post, address: u32, value: u32) -> Result<()> {
    let mut cpu = base.clone();
    put(&mut cpu, address, value)?;
    let Ok(worker) = cpu.worker_post() else {
        return Ok(());
    };
    assert!(
        cpu.live_ready(post, worker.as_ref()).is_err(),
        "accepted damaged worker state at {address:#010x}"
    );
    Ok(())
}

#[test]
fn concurrent_worker_and_receiver_posts_share_the_live_ready_mask()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = fixture()?;
    let post = post();
    let worker = cpu.worker_post()?.context("missing worker post")?;
    assert_eq!(worker.index, 1, "wrong worker task");
    assert_eq!(worker.priority, WORKER_PRIORITY, "wrong worker priority");
    assert_eq!(worker.node, WORKER_NODE, "wrong worker node");
    assert_eq!(
        worker.message.first_chunk::<4>().copied(),
        Some(WORKER_KIND.to_le_bytes()),
        "wrong worker message type"
    );
    cpu.check_receiver_wakeup(&post)?;
    let expected = cpu.live_ready(&post, Some(&worker))?;
    assert_eq!(expected, READY_MASK, "wrong concurrent ready mask");
    assert!(
        cpu.live_ready(&post, None).is_err(),
        "ignored the ready worker bit"
    );
    put(&mut cpu, LOCK, 1)?;
    put(&mut cpu, LOCK + 8, 1)?;
    let kinds = [0_u32];
    let mut nodes = [0_u32];
    let mut builders = [0_u32];
    cpu.check_nodes_ready(&post, &kinds, &mut nodes, &mut builders, expected)?;
    assert_eq!(nodes, [RECEIVER_NODE], "wrong receiver node");
    assert_eq!(builders, [DV_BUILDER], "wrong receiver builder");
    Ok(())
}

#[test]
fn reject_damaged_worker_state() -> Result<(), Box<dyn std::error::Error>> {
    let base = fixture()?;
    let post = post();
    for (address, value) in [
        (WORKER_HEAD, WORKER_HEAD), // empty worker mailbox
        (WORKER_TAIL, WORKER_HEAD),
        (WORKER_NODE + 8, 0),                   // wrong worker message type
        (WORKER_NODE, 0),                       // broken worker node next link
        (WORKER_NODE + 4, 0),                   // broken worker node back link
        (WORKER_RECORD + 20, 2),                // worker still waiting
        (WORKER_WAIT, 0),                       // worker wait queue head not empty
        (WORKER_WAIT + 4, 0),                   // worker wait queue tail not empty
        (WORKER_WAITER + 4, 0),                 // worker waiter back link changed
        (WORKER_WAITER + 8, 0),                 // worker waiter owner changed
        (HEADS + 8 * WORKER_PRIORITY, 0),       // worker ready queue head changed
        (HEADS + 8 * WORKER_PRIORITY + 4, 0),   // worker ready queue tail changed
        (WORKER_RECORD, 0),                     // worker ready queue next link changed
        (WORKER_RECORD + 4, 0),                 // worker ready queue prev link changed
        (READY, 0x11),                          // worker ready bit missing
        (READY, 0x5),                           // receiver ready bit missing
        (WORKER_SLOTS_FIELD, 0),                // no worker mailbox slots
        (WORKER_SLOTS_FIELD, WORKER_SLOTS - 2), // free count disagrees with free list
        (WORKER_SLOTS_FIELD, WORKER_SLOTS),     // free count says no filled slot
        (WORKER_SLOTS_FIELD, u32::MAX),         // free count overflows capacity check
        (WORKER_WIDTH_FIELD, 24),               // wrong worker message width
        (WORKER_WIDTH_FIELD, u32::MAX),         // malformed width overflows node size
        (WORKER_MAX_SLOTS_FIELD, 7),            // wrong worker mailbox slot count
        (WORKER_MAX_SLOTS_FIELD, u32::MAX),     // max slots overflows pool size
        (WORKER_POOL_FIELD, WORKER_POOL + 8),   // worker node outside its slot
        (WORKER_POOL_FIELD, u32::MAX),          // pool overflow
        (WORKER_FREE, 0),                       // broken worker free list head
        (WORKER_FREE + 4, 0),                   // broken worker free list tail
        (WORKER_NODE + 12, 4),                  // wrong worker message command
        (WORKER_NODE + 24, 0x0005_fff6),        // wrong worker message length
        (WORKER_NODE + 28, 2),                  // wrong worker message channel
        (WORKER_RECORD + 16, 0),                // worker saved frame changed
        (WORKER_RECORD + 24, u32::MAX),         // worker waiter pointer overflow
    ] {
        assert_worker_rejected(&base, &post, address, value)?;
    }
    Ok(())
}

#[test]
fn worker_message_accepts_type1_dstar_messages_for_both_bands()
-> Result<(), Box<dyn std::error::Error>> {
    for (message, channel) in [(DSTAR_MESSAGE_A, 0_u16), (DSTAR_MESSAGE_B, 1_u16)] {
        let mut cpu = fixture()?;
        set_worker_message(&mut cpu, message)?;
        let worker = cpu.worker_post()?.context("missing D-STAR worker post")?;
        assert_eq!(worker.message, message, "wrong D-STAR worker message");
        assert_eq!(
            u16::from_le_bytes([message[26], message[27]]),
            channel,
            "wrong D-STAR worker channel"
        );
    }
    Ok(())
}

#[test]
fn reject_damaged_type1_worker_message() -> Result<(), Box<dyn std::error::Error>> {
    let base = fixture()?;
    let mut damaged = Vec::new();
    for (offset, value) in [
        (0, 0_u8),
        (0, 2),
        (4, 0),
        (8, 0x34),
        (12, 0x98),
        (19, 0),
        (20, 1),
        (24, 0x51),
        (26, 2),
        (28, 1),
    ] {
        let mut message = DSTAR_MESSAGE_A;
        *message
            .get_mut(offset)
            .context("short D-STAR worker message")? = value;
        damaged.push(message);
    }
    let mut mixed = DSTAR_MESSAGE_A;
    mixed[8..12].copy_from_slice(&DSTAR_MESSAGE_B[8..12]);
    mixed[12..16].copy_from_slice(&DSTAR_MESSAGE_B[12..16]);
    damaged.push(mixed);
    let mut mixed = DSTAR_MESSAGE_B;
    mixed[8..12].copy_from_slice(&DSTAR_MESSAGE_A[8..12]);
    mixed[12..16].copy_from_slice(&DSTAR_MESSAGE_A[12..16]);
    damaged.push(mixed);
    for message in damaged {
        let mut cpu = base.clone();
        set_worker_message(&mut cpu, message)?;
        assert!(
            cpu.worker_post().is_err(),
            "accepted damaged D-STAR worker message {message:02x?}"
        );
    }
    Ok(())
}

#[test]
fn check_worker_receive_accepts_type1_dstar_channel_stores()
-> Result<(), Box<dyn std::error::Error>> {
    for (message, channel) in [(DSTAR_MESSAGE_A, 0_u32), (DSTAR_MESSAGE_B, 1_u32)] {
        let mut cpu = fixture()?;
        set_worker_message(&mut cpu, message)?;
        let post = post();
        let worker = cpu.worker_post()?.context("missing D-STAR worker post")?;
        put(&mut cpu, WORKER_HEAD, WORKER_HEAD)?;
        put(&mut cpu, WORKER_TAIL, WORKER_HEAD)?;
        put(&mut cpu, WORKER_SLOTS_FIELD, WORKER_SLOTS)?;
        put(&mut cpu, WORKER_FREE + 4, worker.node)?;
        put(&mut cpu, worker.node, WORKER_FREE)?;
        put(&mut cpu, RECEIVER_HEAD, RECEIVER_HEAD)?;
        put(&mut cpu, RECEIVER_TAIL, RECEIVER_HEAD)?;
        put(&mut cpu, RECEIVER_MAILBOX + 8, 19)?;
        put(&mut cpu, RECEIVER_MAILBOX + 0x10, 19)?;
        let message_address = 0x1183_7000_u32;
        cpu.regs.write(true, 15, message_address - 4)?;
        for (offset, byte) in message.into_iter().enumerate() {
            let offset = u32::try_from(offset)?;
            cpu.memory
                .store(message_address + offset, 1, u64::from(byte))?;
        }
        cpu.memory.changes.clear();
        let base = WORKER_CHANNEL_BASE + channel * WORKER_CHANNEL_STRIDE + DSTAR_WORKER_OFFSET;
        cpu.memory
            .changes
            .extend((base..base + DSTAR_WORKER_BYTES).map(|address| (address, 0)));
        cpu.check_worker_receive(&post, &worker, 0)?;
        let mut wrong = cpu.clone();
        wrong.memory.changes.clear();
        let other =
            WORKER_CHANNEL_BASE + (1 - channel) * WORKER_CHANNEL_STRIDE + DSTAR_WORKER_OFFSET;
        wrong
            .memory
            .changes
            .extend((other..other + DSTAR_WORKER_BYTES).map(|address| (address, 0)));
        assert!(
            wrong.check_worker_receive(&post, &worker, 0).is_err(),
            "accepted wrong D-STAR channel destination"
        );
    }
    Ok(())
}

#[test]
fn live_ready_rejects_changed_type1_worker_message_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = fixture()?;
    set_worker_message(&mut cpu, DSTAR_MESSAGE_A)?;
    let post = post();
    let worker = cpu.worker_post()?.context("missing D-STAR worker post")?;
    put(&mut cpu, WORKER_NODE + 12, 0)?;
    assert!(
        cpu.live_ready(&post, Some(&worker)).is_err(),
        "accepted changed D-STAR worker message snapshot"
    );
    Ok(())
}

#[test]
fn worker_message_rejects_bad_slot() -> Result<(), Box<dyn std::error::Error>> {
    let base = fixture()?;
    for filled in [
        WORKER_POOL - 4,
        WORKER_POOL,
        WORKER_POOL + 4,
        WORKER_NODE + 8,
        WORKER_POOL + WORKER_NODE_SIZE - 4,
        WORKER_POOL + WORKER_SLOTS * WORKER_NODE_SIZE,
        u32::MAX,
    ] {
        let mut cpu = base.clone();
        put(&mut cpu, WORKER_HEAD, filled)?;
        put(&mut cpu, WORKER_TAIL, filled)?;
        assert!(
            cpu.worker_post().is_err(),
            "accepted bad worker slot {filled:#010x}"
        );
    }
    Ok(())
}

#[test]
fn worker_free_count_must_account_for_the_filled_slot() -> Result<(), Box<dyn std::error::Error>> {
    let base = fixture()?;
    // Drop the last free node and lower the count to match the shortened
    // list. One pool slot would otherwise be unaccounted for.
    let mut cpu = base;
    put(&mut cpu, WORKER_FREE_PENULTIMATE, WORKER_FREE)?;
    put(&mut cpu, WORKER_FREE + 4, WORKER_FREE_PENULTIMATE)?;
    put(&mut cpu, WORKER_SLOTS_FIELD, WORKER_SLOTS - 2)?;
    assert!(
        cpu.worker_post().is_err(),
        "accepted a free list that lost a pool slot"
    );
    Ok(())
}

#[test]
fn reject_damaged_receiver_wakeup() -> Result<(), Box<dyn std::error::Error>> {
    let base = fixture()?;
    let post = post();
    for (address, value) in [
        (RECEIVER_RECORD + 20, 2),        // receiver still waiting
        (RECEIVER_WAIT, 0),               // receiver wait queue head not empty
        (RECEIVER_WAIT + 4, 0),           // receiver wait queue tail not empty
        (RECEIVER_WAITER + 4, 0),         // receiver waiter back link changed
        (RECEIVER_WAITER + 8, 0),         // receiver waiter owner changed
        (RECEIVER_RECORD + 16, 0),        // receiver saved frame changed
        (RECEIVER_RECORD + 24, 0),        // receiver waiter pointer changed
        (RECEIVER_RECORD + 24, u32::MAX), // receiver waiter pointer overflow
    ] {
        let mut cpu = base.clone();
        put(&mut cpu, address, value)?;
        assert!(
            cpu.check_receiver_wakeup(&post).is_err(),
            "accepted damaged receiver state at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn worker_priority_above_receiver_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = fixture()?;
    let post = post();
    let worker = cpu.worker_post()?.context("missing worker post")?;
    cpu.progress
        .tasks
        .get_mut(1)
        .context("missing worker task")?
        .priority = 5;
    let higher = Worker {
        index: worker.index,
        record: worker.record,
        priority: 5,
        node: worker.node,
        message: worker.message,
    };
    assert!(
        cpu.live_ready(&post, Some(&higher)).is_err(),
        "accepted worker priority above the receiver"
    );
    Ok(())
}

#[test]
fn worker_node_must_fit_the_32_byte_message_in_its_slot() -> Result<(), Box<dyn std::error::Error>>
{
    let base = fixture()?;
    let pool = 0x1183_fec0;
    let node_size = WORKER_NODE_SIZE;
    let filled = pool + (WORKER_SLOTS - 1) * node_size;
    let mut cpu = base.clone();
    put(&mut cpu, WORKER_WIDTH_FIELD, WORKER_WIDTH)?;
    put(&mut cpu, WORKER_MAX_SLOTS_FIELD, WORKER_SLOTS)?;
    put(&mut cpu, WORKER_SLOTS_FIELD, WORKER_SLOTS - 1)?;
    put(&mut cpu, WORKER_POOL_FIELD, pool)?;
    put(&mut cpu, WORKER_HEAD, filled)?;
    put(&mut cpu, WORKER_TAIL, filled)?;
    let mut prev = WORKER_FREE;
    for slot in 0..WORKER_SLOTS - 1 {
        let node = pool + slot * node_size;
        let next = if slot == WORKER_SLOTS - 2 {
            WORKER_FREE
        } else {
            node + node_size
        };
        put(&mut cpu, node, next)?;
        put(&mut cpu, node + 4, prev)?;
        prev = node;
    }
    put(&mut cpu, WORKER_FREE, pool)?;
    put(&mut cpu, WORKER_FREE + 4, prev)?;
    put(&mut cpu, filled, WORKER_HEAD)?;
    put(&mut cpu, filled + 4, WORKER_HEAD)?;
    for (offset, value) in [
        (8, WORKER_KIND),
        (12, 3),
        (16, 0x0000_30c0),
        (20, 0x0014_fff0),
        (24, 0x0004_fff6),
        (28, 0),
        (32, 0),
        (36, 0),
    ] {
        put(&mut cpu, filled + offset, value)?;
    }
    assert!(
        cpu.worker_post()?.is_some(),
        "rejected the last valid worker slot"
    );
    let mut cpu = base;
    put(&mut cpu, WORKER_WIDTH_FIELD, WORKER_WIDTH)?;
    put(&mut cpu, WORKER_MAX_SLOTS_FIELD, WORKER_SLOTS)?;
    put(&mut cpu, WORKER_SLOTS_FIELD, WORKER_SLOTS - 1)?;
    put(&mut cpu, WORKER_POOL_FIELD, pool)?;
    let beyond = pool + WORKER_SLOTS * node_size;
    put(&mut cpu, WORKER_HEAD, beyond)?;
    put(&mut cpu, WORKER_TAIL, beyond)?;
    assert!(
        cpu.worker_post().is_err(),
        "accepted a worker node beyond the memory window"
    );
    Ok(())
}

#[test]
fn pending_task_validates_task4_mailbox_and_ready_queue() -> Result<(), Box<dyn std::error::Error>>
{
    let cpu = pending_fixture()?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    assert_eq!(job.index, 4, "wrong pending task");
    assert_eq!(job.record, TASK4_RECORD, "wrong pending task record");
    assert_eq!(job.priority, TASK_PRIORITY, "wrong pending task priority");
    assert_eq!(job.frame, TASK_SAVED_FRAME, "wrong pending task frame");
    assert_eq!(job.node, TASK_NODE, "wrong pending task node");
    assert_eq!(job.message, TASK_MESSAGE_A, "wrong pending task message");
    assert_eq!(job.channel, 0, "wrong pending task channel");
    assert_eq!(job.sender, TASK6_RECORD, "wrong pending task sender");
    assert_eq!(job.idle_ready, IDLE_READY, "wrong pending task idle mask");
    assert_eq!(
        job.message_copy, TASK_MESSAGE_COPY,
        "wrong pending task message buffer"
    );
    Ok(())
}

#[test]
fn pending_task_validates_task4_mailbox_for_band_b() -> Result<(), Box<dyn std::error::Error>> {
    let cpu = pending_fixture_with(TASK_MESSAGE_B)?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    assert_eq!(job.index, 4, "wrong pending task");
    assert_eq!(job.record, TASK4_RECORD, "wrong pending task record");
    assert_eq!(job.priority, TASK_PRIORITY, "wrong pending task priority");
    assert_eq!(job.frame, TASK_SAVED_FRAME, "wrong pending task frame");
    assert_eq!(job.node, TASK_NODE, "wrong pending task node");
    assert_eq!(job.message, TASK_MESSAGE_B, "wrong pending task message");
    assert_eq!(job.channel, 1, "wrong band B pending task channel");
    assert_eq!(job.sender, TASK6_RECORD, "wrong pending task sender");
    assert_eq!(job.idle_ready, IDLE_READY, "wrong pending task idle mask");
    assert_eq!(
        job.message_copy, TASK_MESSAGE_COPY,
        "wrong pending task message buffer"
    );
    Ok(())
}

fn empty_task_mailbox(cpu: &mut Cpu) -> Result<()> {
    let free_nodes: Vec<u32> = (0..TASK_SLOTS)
        .map(|i| TASK_POOL + i * TASK_NODE_SIZE)
        .collect();
    put(cpu, TASK_WIDTH_FIELD, TASK_WIDTH)?;
    put(cpu, TASK_MAX_SLOTS_FIELD, TASK_SLOTS)?;
    put(cpu, TASK_SLOTS_FIELD, TASK_SLOTS)?;
    put(cpu, TASK_POOL_FIELD, TASK_POOL)?;
    put(cpu, TASK_HEAD, TASK_HEAD)?;
    put(cpu, TASK_TAIL, TASK_HEAD)?;
    put(cpu, TASK_WAIT, TASK_WAIT)?;
    put(cpu, TASK_WAIT + 4, TASK_WAIT)?;
    let mut prev = TASK_FREE;
    for (i, &node) in free_nodes.iter().enumerate() {
        let next = free_nodes.get(i + 1).copied().unwrap_or(TASK_FREE);
        put(cpu, node, next)?;
        put(cpu, node + 4, prev)?;
        prev = node;
    }
    put(
        cpu,
        TASK_FREE,
        free_nodes.first().copied().context("free head")?,
    )?;
    put(cpu, TASK_FREE + 4, prev)?;
    Ok(())
}

fn aprs_pending_fixture(length: u32) -> Result<Cpu> {
    let mut cpu = fixture()?;
    empty_task_mailbox(&mut cpu)?;
    put(&mut cpu, TASK_WAIT, TASK_WAITER)?;
    put(&mut cpu, TASK_WAIT + 4, TASK_WAITER)?;
    put(&mut cpu, TASK_WAITER, TASK_WAIT)?;
    put(&mut cpu, TASK_WAITER + 4, TASK_WAIT)?;
    put(&mut cpu, TASK_WAITER + 8, TASK4_RECORD)?;
    let queue = HEADS + 8 * APRS_PRIORITY;
    put(&mut cpu, queue, TASK3_RECORD)?;
    put(&mut cpu, queue + 4, TASK3_RECORD)?;
    put(&mut cpu, TASK3_RECORD, queue)?;
    put(&mut cpu, TASK3_RECORD + 4, queue)?;
    put(&mut cpu, TASK3_RECORD + 8, APRS_PRIORITY)?;
    put(&mut cpu, TASK3_RECORD + 12, 1 << APRS_PRIORITY)?;
    put(&mut cpu, TASK3_RECORD + 16, APRS_SAVED_FRAME)?;
    put(&mut cpu, TASK3_RECORD + 20, 1)?;
    put(&mut cpu, TASK3_RECORD + 24, APRS_WAITER)?;
    put(&mut cpu, TASK3_RECORD + 64, queue)?;
    put(&mut cpu, APRS_SAVED_FRAME + 4, RESUME)?;
    put(&mut cpu, APRS_SAVED_FRAME + 48, RESUME)?;
    put(&mut cpu, APRS_SAVED_FRAME + 68, APRS_MESSAGE_COPY)?;
    put(&mut cpu, APRS_MESSAGE_COPY, APRS_OFFSET)?;
    put(&mut cpu, APRS_MESSAGE_COPY + 4, length)?;
    put16(&mut cpu, APRS_RING_CURSOR, 0)?;
    let free_nodes = [
        APRS_POOL + APRS_NODE_SIZE,
        APRS_POOL + 2 * APRS_NODE_SIZE,
        APRS_POOL + 3 * APRS_NODE_SIZE,
    ];
    put(&mut cpu, APRS_SLOTS_FIELD, APRS_SLOTS - 1)?;
    put(&mut cpu, APRS_HEAD, APRS_NODE)?;
    put(&mut cpu, APRS_TAIL, APRS_NODE)?;
    put(&mut cpu, APRS_NODE, APRS_HEAD)?;
    put(&mut cpu, APRS_NODE + 4, APRS_HEAD)?;
    put(&mut cpu, APRS_NODE + 8, APRS_OFFSET)?;
    put(&mut cpu, APRS_NODE + 12, length)?;
    let mut prev = APRS_FREE;
    for (i, &node) in free_nodes.iter().enumerate() {
        let next = free_nodes.get(i + 1).copied().unwrap_or(APRS_FREE);
        put(&mut cpu, node, next)?;
        put(&mut cpu, node + 4, prev)?;
        prev = node;
    }
    put(
        &mut cpu,
        APRS_FREE,
        free_nodes.first().copied().context("free head")?,
    )?;
    put(&mut cpu, APRS_FREE + 4, prev)?;
    put(&mut cpu, READY, 1 | (1 << APRS_PRIORITY))?;
    put(&mut cpu, LOCK, 1)?;
    put(&mut cpu, LOCK + 8, 1)?;
    put(&mut cpu, 0x1183_a6e4, TASK6_RECORD)?;
    put(&mut cpu, 0x1183_a6e8, HEADS)?;
    put(&mut cpu, TASK6_RECORD + 8, IDLE_PRIORITY)?;
    put(&mut cpu, TASK6_RECORD + 12, 1 << IDLE_PRIORITY)?;
    put(&mut cpu, TASK6_RECORD + 64, HEADS)?;
    Ok(cpu)
}

#[test]
fn pending_task_validates_aprs_mailbox_and_ready_queue() -> Result<(), Box<dyn std::error::Error>> {
    let cpu = aprs_pending_fixture(51)?;
    let job = cpu.pending_task()?.context("missing APRS pending task")?;
    assert_eq!(job.kind, PendingKind::Aprs, "wrong pending task kind");
    assert_eq!(job.index, 3, "wrong APRS pending task");
    assert_eq!(job.record, TASK3_RECORD, "wrong APRS pending task record");
    assert_eq!(job.priority, APRS_PRIORITY, "wrong APRS pending priority");
    assert_eq!(job.frame, APRS_SAVED_FRAME, "wrong APRS pending frame");
    assert_eq!(job.node, APRS_NODE, "wrong APRS pending node");
    assert_eq!(
        job.message,
        [APRS_OFFSET, 51, 0, 0],
        "wrong APRS pending message"
    );
    assert_eq!(job.message_words, 2, "wrong APRS message words");
    assert_eq!(job.channel, 0, "wrong APRS pending channel");
    assert_eq!(job.sender, TASK6_RECORD, "wrong APRS pending sender");
    assert_eq!(job.idle_ready, IDLE_READY, "wrong APRS pending idle mask");
    assert_eq!(
        job.message_copy, APRS_MESSAGE_COPY,
        "wrong APRS pending message buffer"
    );
    assert_eq!(job.mailbox, APRS_MAILBOX, "wrong APRS pending mailbox");
    assert_eq!(job.slots, APRS_SLOTS, "wrong APRS pending slots");
    assert_eq!(job.ring_offset, 0, "wrong APRS ring offset");
    cpu.check_pending_message_copy(&job)?;
    Ok(())
}

#[test]
fn reject_damaged_aprs_pending_task_state() -> Result<(), Box<dyn std::error::Error>> {
    let base = aprs_pending_fixture(51)?;
    for (address, value) in [
        (APRS_HEAD, APRS_HEAD),
        (APRS_SLOTS_FIELD, APRS_SLOTS),
        (APRS_WIDTH_FIELD, 16),
        (APRS_MAX_SLOTS_FIELD, 8),
        (APRS_POOL_FIELD, 0),
        (APRS_RING_CURSOR, 0x1000),
        (APRS_NODE + 8, 0x1000),
        (APRS_NODE + 12, 0),
        (APRS_NODE + 12, 0x1001),
        (TASK3_RECORD + 8, 2),
        (TASK3_RECORD + 12, 4),
        (TASK3_RECORD + 20, 2),
        (TASK3_RECORD + 64, HEADS),
        (APRS_SAVED_FRAME + 4, 0),
        (APRS_SAVED_FRAME + 68, 0),
        (READY, 0x9),
    ] {
        let mut cpu = base.clone();
        put(&mut cpu, address, value)?;
        assert!(
            cpu.pending_task().is_err(),
            "accepted damaged APRS pending state at {address:#010x}"
        );
    }
    for (address, value) in [(APRS_MESSAGE_COPY, 0x37), (APRS_MESSAGE_COPY + 4, 52)] {
        let mut cpu = base.clone();
        put(&mut cpu, address, value)?;
        let job = cpu.pending_task()?.context("missing APRS pending task")?;
        assert!(
            cpu.check_pending_message_copy(&job).is_err(),
            "accepted damaged APRS message copy at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn pending_task_accepts_aprs_source_offset() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = aprs_pending_fixture(51)?;
    put(&mut cpu, APRS_NODE + 8, 0x36)?;
    put(&mut cpu, APRS_MESSAGE_COPY, 0x36)?;
    let job = cpu.pending_task()?.context("missing APRS pending task")?;
    assert_eq!(job.message[0], 0x36, "wrong APRS source offset");
    assert_eq!(job.ring_offset, 0, "wrong APRS ring offset");
    cpu.check_pending_message_copy(&job)?;
    Ok(())
}

#[test]
fn pending_task_keeps_aprs_source_and_ring_offsets_separate()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = aprs_pending_fixture(51)?;
    put16(&mut cpu, APRS_RING_CURSOR, 0x33)?;
    put(&mut cpu, APRS_NODE + 8, 0x36)?;
    put(&mut cpu, APRS_MESSAGE_COPY, 0x36)?;
    let job = cpu.pending_task()?.context("missing APRS pending task")?;
    assert_eq!(job.ring_offset, 0x33, "wrong APRS ring offset");
    assert_eq!(job.message[0], 0x36, "wrong APRS source offset");
    assert_ne!(
        job.ring_offset, job.message[0],
        "APRS source offset replaced the ring offset"
    );
    Ok(())
}

fn aprs_ring_stores(
    cpu: &mut Cpu,
    ring_offset: u32,
    source_offset: u32,
    length: u32,
) -> Result<()> {
    for i in 0..length {
        let byte = u8::try_from((i * 7 + 3) & 0xff)?;
        let address = APRS_SOURCE + (source_offset + i) % APRS_SOURCE_BYTES;
        cpu.memory.store(address, 1, u64::from(byte))?;
    }
    put16(
        cpu,
        APRS_RING_CURSOR,
        (ring_offset + length) % APRS_RING_BYTES,
    )?;
    cpu.memory.changes.clear();
    for i in 0..length {
        let byte = u8::try_from((i * 7 + 3) & 0xff)?;
        let address = APRS_RING + (ring_offset + i) % APRS_RING_BYTES;
        cpu.memory.store(address, 1, u64::from(byte))?;
    }
    Ok(())
}

fn aprs_ring_job(ring_offset: u32, source_offset: u32, length: u32) -> Result<(Cpu, TaskJob)> {
    let mut cpu = aprs_pending_fixture(length)?;
    put16(&mut cpu, APRS_RING_CURSOR, ring_offset)?;
    put(&mut cpu, APRS_NODE + 8, source_offset)?;
    put(&mut cpu, APRS_MESSAGE_COPY, source_offset)?;
    let job = cpu.pending_task()?.context("missing APRS pending task")?;
    cpu.memory.changes.clear();
    aprs_ring_stores(&mut cpu, ring_offset, source_offset, length)?;
    Ok((cpu, job))
}

#[test]
fn check_aprs_ring_requires_contiguous_stores_and_length() -> Result<(), Box<dyn std::error::Error>>
{
    let (cpu, job) = aprs_ring_job(0x33, 0x36, 51)?;
    cpu.check_aprs_ring(&job, 0)?;
    let mut damaged = cpu.clone();
    damaged.memory.changes.swap(0, 1);
    assert!(
        damaged.check_aprs_ring(&job, 0).is_err(),
        "accepted out-of-order ring stores"
    );
    let mut damaged = cpu.clone();
    assert!(damaged.memory.changes.pop().is_some(), "missing ring store");
    assert!(
        damaged.check_aprs_ring(&job, 0).is_err(),
        "accepted short ring stores"
    );
    let mut damaged = cpu.clone();
    let extra = APRS_RING + (0x33 + 51) % APRS_RING_BYTES;
    damaged.memory.store(extra, 1, 0)?;
    assert!(
        damaged.check_aprs_ring(&job, 0).is_err(),
        "accepted extra ring store"
    );
    let mut skipped = cpu;
    skipped.memory.changes.insert(0, (APRS_RING, 0));
    skipped.check_aprs_ring(&job, 1)?;
    Ok(())
}

#[test]
fn check_aprs_ring_accepts_different_lengths_and_wrap() -> Result<(), Box<dyn std::error::Error>> {
    for (ring_offset, source_offset, length) in [
        (0, 0, 1),
        (0x33, 0x36, 51),
        (0x100, 0x200, 57),
        (0x33, 0xfd2, 51),
        (0xff0, 0x36, 51),
        (0x123, 0, 0x1000),
    ] {
        let (cpu, job) = aprs_ring_job(ring_offset, source_offset, length)?;
        cpu.check_aprs_ring(&job, 0)
            .with_context(|| format!("ring offset {ring_offset:#x} length {length}"))?;
    }
    Ok(())
}

#[test]
fn check_aprs_ring_rejects_mismatched_state_and_source() -> Result<(), Box<dyn std::error::Error>> {
    let (base, job) = aprs_ring_job(0x33, 0x36, 51)?;
    let mut wrong_offset = base.clone();
    put16(&mut wrong_offset, APRS_RING_CURSOR, 0x67)?;
    assert!(
        wrong_offset.check_aprs_ring(&job, 0).is_err(),
        "accepted wrong final ring cursor"
    );
    let mut cpu = aprs_pending_fixture(51)?;
    put16(&mut cpu, APRS_RING_CURSOR, 0x34)?;
    put(&mut cpu, APRS_NODE + 8, 0x36)?;
    put(&mut cpu, APRS_MESSAGE_COPY, 0x36)?;
    let wrong_job = cpu.pending_task()?.context("missing APRS pending task")?;
    cpu.memory.changes.clear();
    aprs_ring_stores(&mut cpu, 0x33, 0x36, 51)?;
    assert!(
        cpu.check_aprs_ring(&wrong_job, 0).is_err(),
        "accepted ring stores at the wrong offset"
    );
    let mut wrong_source = base;
    wrong_source
        .memory
        .store(APRS_SOURCE + 0x36, 1, u64::from(0xff_u8))?;
    assert!(
        wrong_source.check_aprs_ring(&job, 0).is_err(),
        "accepted ring store that did not match the source"
    );
    let (mut wrap_cpu, wrap_job) = aprs_ring_job(0xff0, 0x36, 51)?;
    wrap_cpu.memory.changes.clear();
    for i in 0..51 {
        let byte = u8::try_from((i * 7 + 3) & 0xff)?;
        let address = if i < 16 {
            APRS_RING + 0xff0 + i
        } else {
            APRS_RING + (i - 16) + 1
        };
        wrap_cpu.memory.store(address, 1, u64::from(byte))?;
    }
    assert!(
        wrap_cpu.check_aprs_ring(&wrap_job, 0).is_err(),
        "accepted ring stores that skipped the wrap byte"
    );
    Ok(())
}

#[test]
fn task_message_accepts_only_consistent_band_messages() -> Result<(), Box<dyn std::error::Error>> {
    for (message, channel) in [(TASK_MESSAGE_A, 0), (TASK_MESSAGE_B, 1)] {
        let parsed = TaskMessage::parse(message)?;
        assert_eq!(parsed.channel, channel, "wrong parsed channel");
        assert_eq!(parsed.words(), message, "parsed message changed");
    }
    for message in mixed_task_messages() {
        assert!(
            TaskMessage::parse(message).is_err(),
            "accepted inconsistent task message {message:#x?}"
        );
    }
    Ok(())
}

fn mixed_task_messages() -> [[u32; 4]; 8] {
    [
        // Band A source with band B group.
        [
            TASK_KIND,
            TASK_MESSAGE_A[1],
            TASK_MESSAGE_B[2],
            TASK_MESSAGE_A[3],
        ],
        // Band A source and group with band B output.
        [
            TASK_KIND,
            TASK_MESSAGE_A[1],
            TASK_MESSAGE_A[2],
            TASK_MESSAGE_B[3],
        ],
        // Band B source with band A group.
        [
            TASK_KIND,
            TASK_MESSAGE_B[1],
            TASK_MESSAGE_A[2],
            TASK_MESSAGE_B[3],
        ],
        // Band B source and group with band A output.
        [
            TASK_KIND,
            TASK_MESSAGE_B[1],
            TASK_MESSAGE_B[2],
            TASK_MESSAGE_A[3],
        ],
        // Wrong task ID.
        [0, TASK_MESSAGE_A[1], TASK_MESSAGE_A[2], TASK_MESSAGE_A[3]],
        // Unaligned source pointer.
        [
            TASK_KIND,
            TASK_MESSAGE_A[1] + 4,
            TASK_MESSAGE_A[2],
            TASK_MESSAGE_A[3],
        ],
        // Source pointer past the two channels.
        [
            TASK_KIND,
            TASK_MESSAGE_A[1] + TASK_SOURCE_STRIDE * TASK_CHANNELS,
            TASK_MESSAGE_A[2],
            TASK_MESSAGE_A[3],
        ],
        // Group pointer past the two groups.
        [
            TASK_KIND,
            TASK_MESSAGE_A[1],
            TASK_MESSAGE_A[2] + TASK_GROUP_STRIDE * TASK_CHANNELS,
            TASK_MESSAGE_A[3],
        ],
    ]
}

#[test]
fn reject_mixed_band_pending_task_messages() -> Result<(), Box<dyn std::error::Error>> {
    for message in mixed_task_messages() {
        let cpu = pending_fixture_with(message)?;
        assert!(
            cpu.pending_task().is_err(),
            "accepted mixed pending task message {message:#x?}"
        );
    }
    Ok(())
}

#[test]
fn pending_task_requires_switch_flag() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = pending_fixture()?;
    put(&mut cpu, LOCK + 8, 0)?;
    assert!(
        cpu.pending_task()?.is_none(),
        "accepted missing pending switch flag"
    );
    Ok(())
}

#[test]
fn reject_corrupted_pending_task_frame() -> Result<(), Box<dyn std::error::Error>> {
    let base = pending_fixture()?;
    for (address, value) in [
        (TASK_SAVED_FRAME + 4, 0),                      // resume address
        (TASK_SAVED_FRAME + 48, 0),                     // resume address
        (TASK_SAVED_FRAME + 68, 0),                     // message buffer pointer
        (TASK_SAVED_FRAME + 68, TASK_MESSAGE_COPY + 4), // moved message buffer
        (TASK_SAVED_FRAME + 68, u32::MAX),              // overflowing buffer
    ] {
        let mut cpu = base.clone();
        put(&mut cpu, address, value)?;
        assert!(
            cpu.pending_task().is_err(),
            "accepted corrupted pending task frame at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn reject_corrupted_pending_message_copy() -> Result<(), Box<dyn std::error::Error>> {
    let cpu = pending_fixture()?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    cpu.check_pending_message_copy(&job)?;
    for offset in [0, 4, 8, 12] {
        let mut damaged = cpu.clone();
        put(&mut damaged, job.message_copy + offset, 0)?;
        assert!(
            damaged.check_pending_message_copy(&job).is_err(),
            "accepted corrupted message copy at offset {offset}"
        );
    }
    Ok(())
}

#[test]
fn reject_damaged_pending_task_sender() -> Result<(), Box<dyn std::error::Error>> {
    let base = pending_fixture()?;
    for (address, value) in [
        (TASK6_RECORD + 8, 1),             // sender priority changed
        (TASK6_RECORD + 12, 2),            // sender ready bit changed
        (TASK6_RECORD + 20, 2),            // sender state changed
        (TASK6_RECORD + 64, 0),            // sender queue changed
        (TASK6_RECORD + 16, TASK6_RECORD), // sender frame outside stack
        (0x1183_a6e4, TASK4_RECORD),       // active task changed
        (0x1183_a6e8, 0),                  // active queue changed
        (HEADS, 0),                        // active queue head changed
        (HEADS + 4, 0),                    // active queue tail changed
        (TASK6_RECORD, 0),                 // sender queue next link changed
        (TASK6_RECORD + 4, 0),             // sender queue prev link changed
        (READY, 0x1),                      // task 4 ready bit missing
        (READY, 0x8),                      // idle ready bit missing
    ] {
        let mut cpu = base.clone();
        put(&mut cpu, address, value)?;
        assert!(
            cpu.pending_task().is_err(),
            "accepted damaged pending task sender at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn reject_damaged_band_b_pending_task_state() -> Result<(), Box<dyn std::error::Error>> {
    let base = pending_fixture_with(TASK_MESSAGE_B)?;
    for (address, value) in [
        (TASK_NODE + 8, 0),                      // wrong task ID
        (TASK_NODE + 12, TASK_MESSAGE_A[1]),     // band A source
        (TASK_NODE + 16, TASK_MESSAGE_A[2]),     // band A group
        (TASK_NODE + 20, TASK_MESSAGE_A[3]),     // band A output
        (TASK_NODE + 12, TASK_MESSAGE_B[1] + 4), // unaligned source
        (TASK_NODE + 16, TASK_MESSAGE_B[2] + 4), // unaligned group
        (TASK_NODE + 20, TASK_MESSAGE_B[3] + 4), // unaligned output
    ] {
        let mut cpu = base.clone();
        put(&mut cpu, address, value)?;
        assert!(
            cpu.pending_task().is_err(),
            "accepted damaged band B pending task state at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn reject_damaged_pending_task_state() -> Result<(), Box<dyn std::error::Error>> {
    let base = pending_fixture()?;
    for (address, value) in [
        (TASK_HEAD, TASK_HEAD),             // empty task mailbox
        (TASK_TAIL, TASK_HEAD),             // mailbox tail disagrees
        (TASK_NODE + 8, 0),                 // wrong message kind
        (TASK_NODE + 12, 0),                // wrong message field
        (TASK_NODE, 0),                     // broken node next link
        (TASK_NODE + 4, 0),                 // broken node back link
        (TASK4_RECORD + 20, 2),             // task still waiting
        (TASK_WAIT, 0),                     // wait queue head not empty
        (TASK_WAIT + 4, 0),                 // wait queue tail not empty
        (TASK_WAITER + 4, 0),               // waiter back link changed
        (TASK_WAITER + 8, 0),               // waiter owner changed
        (HEADS + 8 * TASK_PRIORITY, 0),     // ready queue head changed
        (HEADS + 8 * TASK_PRIORITY + 4, 0), // ready queue tail changed
        (TASK4_RECORD, 0),                  // ready queue next link changed
        (TASK4_RECORD + 4, 0),              // ready queue prev link changed
        (READY, 0x1),                       // task4 ready bit missing
        (TASK_SLOTS_FIELD, 0),              // no mailbox slots
        (TASK_SLOTS_FIELD, TASK_SLOTS - 2), // free count disagrees
        (TASK_SLOTS_FIELD, TASK_SLOTS),     // free count says no filled slot
        (TASK_WIDTH_FIELD, 24),             // wrong message width
        (TASK_MAX_SLOTS_FIELD, 7),          // wrong max slots
        (TASK_POOL_FIELD, TASK_POOL + 8),   // node outside its slot
        (TASK_FREE, 0),                     // broken free list head
        (TASK_FREE + 4, 0),                 // broken free list tail
        (TASK4_RECORD + 16, 0),             // saved frame changed
        (TASK4_RECORD + 24, u32::MAX),      // waiter pointer overflow
    ] {
        let mut cpu = base.clone();
        put(&mut cpu, address, value)?;
        assert!(
            cpu.pending_task().is_err(),
            "accepted damaged pending task state at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn pending_task_mailbox_drain_requires_tail_append() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = pending_fixture()?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    // The guest empties the queue and appends the filled node at the
    // free-list tail instead of replacing the free-list head.
    put(&mut cpu, TASK_HEAD, TASK_HEAD)?;
    put(&mut cpu, TASK_TAIL, TASK_HEAD)?;
    put(&mut cpu, TASK_SLOTS_FIELD, TASK_SLOTS)?;
    put(&mut cpu, TASK_FREE + 4, job.node)?;
    put(&mut cpu, job.node, TASK_FREE)?;
    put(&mut cpu, job.node + 4, job.free_tail)?;
    put(&mut cpu, job.free_tail, job.node)?;
    cpu.check_pending_mailbox_drained(&job)?;
    for (address, value) in [
        (TASK_HEAD, 0),
        (TASK_TAIL, 0),
        (TASK_SLOTS_FIELD, TASK_SLOTS - 1),
        (TASK_FREE, job.free_head + TASK_NODE_SIZE),
        (TASK_FREE + 4, job.free_tail),
        (job.node, 0),
        (job.node + 4, 0),
        (job.free_tail, 0),
    ] {
        let mut damaged = cpu.clone();
        put(&mut damaged, address, value)?;
        assert!(
            damaged.check_pending_mailbox_drained(&job).is_err(),
            "accepted damaged pending mailbox at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn mailbox_drain_accepts_receiver_tail_append() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = pending_fixture()?;
    let old_head = TASK_POOL + TASK_NODE_SIZE;
    let next_head = TASK_POOL + 2 * TASK_NODE_SIZE;
    let old_tail = TASK_POOL + 7 * TASK_NODE_SIZE;
    put(&mut cpu, TASK_HEAD, TASK_HEAD)?;
    put(&mut cpu, TASK_TAIL, TASK_HEAD)?;
    put(&mut cpu, TASK_SLOTS_FIELD, TASK_SLOTS)?;
    put(&mut cpu, TASK_FREE, next_head)?;
    put(&mut cpu, TASK_FREE + 4, old_head)?;
    put(&mut cpu, old_head, TASK_FREE)?;
    put(&mut cpu, old_head + 4, old_tail)?;
    put(&mut cpu, old_tail, old_head)?;
    cpu.check_mailbox_drained(TASK_MAILBOX, TASK_SLOTS, next_head, old_tail, old_head)?;
    for (address, value) in [
        (TASK_FREE, old_head),
        (TASK_FREE + 4, old_tail),
        (old_head, 0),
        (old_head + 4, 0),
        (old_tail, 0),
    ] {
        let mut damaged = cpu.clone();
        put(&mut damaged, address, value)?;
        assert!(
            damaged
                .check_mailbox_drained(TASK_MAILBOX, TASK_SLOTS, next_head, old_tail, old_head)
                .is_err(),
            "accepted damaged receiver mailbox at {address:#010x}"
        );
    }
    Ok(())
}

fn intervening_fixture() -> Result<(Cpu, TaskJob)> {
    let mut cpu = pending_fixture()?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    cpu.progress.post = Some(post());
    put(&mut cpu, WORKER_RECORD + 20, 2)?;
    let queue = HEADS + 8 * RECEIVER_PRIORITY;
    put(&mut cpu, queue, RECEIVER_RECORD)?;
    put(&mut cpu, queue + 4, RECEIVER_RECORD)?;
    put(&mut cpu, RECEIVER_RECORD, queue)?;
    put(&mut cpu, RECEIVER_RECORD + 4, queue)?;
    put(&mut cpu, RECEIVER_RECORD + 8, RECEIVER_PRIORITY)?;
    put(&mut cpu, RECEIVER_RECORD + 12, 1 << RECEIVER_PRIORITY)?;
    put(&mut cpu, RECEIVER_RECORD + 16, RECEIVER_SAVED_FRAME)?;
    put(&mut cpu, RECEIVER_RECORD + 20, 1)?;
    put(&mut cpu, RECEIVER_RECORD + 24, RECEIVER_WAITER)?;
    put(&mut cpu, RECEIVER_RECORD + 64, queue)?;
    put(&mut cpu, READY, 0x19)?;
    put(&mut cpu, ACTIVE, RECEIVER_RECORD)?;
    put(&mut cpu, ACTIVE + 4, queue)?;
    Ok((cpu, job))
}

#[test]
fn intervening_receiver_wait_requires_ready_queue_and_mailbox()
-> Result<(), Box<dyn std::error::Error>> {
    let (cpu, job) = intervening_fixture()?;
    cpu.check_intervening_wait(&job, 2, RECEIVER_MAILBOX)?;
    assert!(
        cpu.check_intervening_wait(&job, 2, TASK_MAILBOX).is_err(),
        "accepted the pending mailbox for the receiver"
    );
    assert!(
        cpu.check_intervening_wait(&job, job.index, RECEIVER_MAILBOX)
            .is_err(),
        "accepted the pending task as an intervening task"
    );
    for (address, value) in [
        (RECEIVER_RECORD + 20, 2),
        (READY, 0x9),
        (READY, 0x11),
        (ACTIVE, TASK4_RECORD),
        (ACTIVE + 4, HEADS + 8 * TASK_PRIORITY),
        (HEADS + 8 * RECEIVER_PRIORITY, 0),
        (HEADS + 8 * RECEIVER_PRIORITY + 4, 0),
        (RECEIVER_RECORD, 0),
        (RECEIVER_RECORD + 4, 0),
        (RECEIVER_RECORD + 8, 2),
        (RECEIVER_RECORD + 12, 1 << 2),
        (RECEIVER_RECORD + 64, 0),
    ] {
        let mut damaged = cpu.clone();
        put(&mut damaged, address, value)?;
        assert!(
            damaged
                .check_intervening_wait(&job, 2, RECEIVER_MAILBOX)
                .is_err(),
            "accepted damaged intervening task state at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
fn intervening_switch_requires_pending_task_restore() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = pending_fixture()?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    put(&mut cpu, RECEIVER_RECORD + 20, 2)?;
    put(&mut cpu, ACTIVE, TASK4_RECORD)?;
    put(&mut cpu, ACTIVE + 4, HEADS + 8 * TASK_PRIORITY)?;
    cpu.regs.write(false, 4, RECEIVER_RECORD + 16)?;
    cpu.regs.write(true, 4, TASK4_RECORD + 16)?;
    let frame = cpu.check_intervening_switch(&job, 2, RECEIVER_RECORD + 16, 0x9)?;
    assert_eq!(frame, TASK_SAVED_FRAME, "wrong restored pending frame");
    for (address, value) in [
        (ACTIVE, TASK6_RECORD),
        (READY, 0x1),
        (RECEIVER_RECORD + 20, 1),
        (TASK4_RECORD + 20, 2),
        (TASK4_RECORD + 16, 0),
        (TASK_SAVED_FRAME + 4, 0),
        (TASK_SAVED_FRAME + 48, 0),
        (TASK4_RECORD + 16, TASK4_RECORD),
    ] {
        let mut damaged = cpu.clone();
        put(&mut damaged, address, value)?;
        assert!(
            damaged
                .check_intervening_switch(&job, 2, RECEIVER_RECORD + 16, 0x9)
                .is_err(),
            "accepted damaged intervening switch at {address:#010x}"
        );
    }
    let mut damaged = cpu.clone();
    damaged.regs.write(false, 4, TASK4_RECORD + 16)?;
    assert!(
        damaged
            .check_intervening_switch(&job, 2, RECEIVER_RECORD + 16, 0x9)
            .is_err(),
        "accepted wrong outgoing task"
    );
    let mut damaged = cpu.clone();
    damaged.regs.write(true, 4, RECEIVER_RECORD + 16)?;
    assert!(
        damaged
            .check_intervening_switch(&job, 2, RECEIVER_RECORD + 16, 0x9)
            .is_err(),
        "accepted wrong incoming task"
    );
    assert!(
        cpu.check_intervening_switch(&job, 2, TASK4_RECORD + 16, 0x9)
            .is_err(),
        "accepted wrong save target"
    );
    Ok(())
}

#[test]
fn pending_receive_does_not_accept_intervening_task() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = pending_fixture()?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    assert_eq!(
        cpu.pending_receive()?,
        6,
        "idle task mistaken for the pending task"
    );
    put(&mut cpu, ACTIVE, RECEIVER_RECORD)?;
    assert_eq!(
        cpu.pending_receive()?,
        2,
        "receiver mistaken for the pending task"
    );
    put(&mut cpu, ACTIVE, TASK4_RECORD)?;
    assert_eq!(
        cpu.pending_receive()?,
        job.index,
        "wrong pending task index"
    );
    put(&mut cpu, TASK4_RECORD + 20, 2)?;
    assert!(
        cpu.pending_receive().is_err(),
        "accepted a blocked pending task"
    );
    put(&mut cpu, ACTIVE, 0)?;
    assert!(
        cpu.pending_receive().is_err(),
        "accepted an unknown active task"
    );
    Ok(())
}

#[test]
fn pending_wait_requires_active_task_and_mailbox() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = pending_fixture()?;
    let job = cpu.pending_task()?.context("missing pending task")?;
    put(&mut cpu, ACTIVE, TASK4_RECORD)?;
    put(&mut cpu, ACTIVE + 4, HEADS + 8 * TASK_PRIORITY)?;
    cpu.check_pending_wait(&job, TASK_MAILBOX)?;
    assert!(
        cpu.check_pending_wait(&job, RECEIVER_MAILBOX).is_err(),
        "accepted the receiver mailbox for the pending task"
    );
    for (address, value) in [
        (ACTIVE, TASK6_RECORD),
        (ACTIVE + 4, HEADS),
        (READY, 0x1),
        (TASK4_RECORD + 20, 2),
    ] {
        let mut damaged = cpu.clone();
        put(&mut damaged, address, value)?;
        assert!(
            damaged.check_pending_wait(&job, TASK_MAILBOX).is_err(),
            "accepted damaged pending wait at {address:#010x}"
        );
    }
    Ok(())
}
