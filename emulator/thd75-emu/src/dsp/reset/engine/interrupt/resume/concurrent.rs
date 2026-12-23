// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Concurrent mailbox posts during a live audio interrupt. The guest can
//! wake the DDR worker before the audio receiver, so both tasks are ready
//! when the interrupt unlocks the scheduler.

use super::super::{Cpu, Post, tasks, word};
use crate::dsp::reset::engine::dispatch;
use crate::dsp::reset::memory::{APRS_RING, APRS_RING_BYTES, Memory};
use anyhow::{Context as _, Result, ensure};

// Byte address of the worker mailbox, its message kind, priority, node
// width in bytes, slot count, channel scratch base and stride.
const WORKER_MAILBOX: u32 = 0x1183_a258;
const WORKER_KIND: u32 = 3;
const WORKER_PRIORITY: u32 = 2;
const WORKER_WIDTH: u32 = 32;
const WORKER_SLOTS: u32 = 8;
const WORKER_CHANNEL_BASE: u32 = 0xc203_0008;
const WORKER_CHANNEL_STRIDE: u32 = 0xfe8;
// D-STAR worker message kind, source byte address, shared base, frame
// length in bytes, band destination pairs, and scratch offset and size.
const DSTAR_KIND: u32 = 1;
const DSTAR_SOURCE: u32 = 0x1183_bbe0;
const DSTAR_SHARED_BASE: u32 = 0x8000_0000;
const DSTAR_LENGTH: u16 = 0x50;
const DSTAR_DEST_A: [u32; 2] = [0x8000_c9b8, 0x8000_d51c];
const DSTAR_DEST_B: [u32; 2] = [0x8000_d534, 0x8000_e098];
const DSTAR_WORKER_OFFSET: u32 = 0xf58;
const DSTAR_WORKER_BYTES: u32 = 0x90;
// Byte offset from LOCK for the active task record and the resume,
// receive and schedule entry PCs.
const ACTIVE: u32 = super::ACTIVE;
const RESUME: u32 = 0x1182_2a48;
const RECEIVE: u32 = 0x1182_1cc0;
const SCHEDULE: u32 = 0x1182_5d40;

fn checked_add(address: u32, offset: u32) -> Result<u32> {
    address
        .checked_add(offset)
        .with_context(|| format!("DSP address overflow at {address:#010x} + {offset:#x}"))
}

fn word_at(memory: &Memory, address: u32, offset: u32) -> Result<u32> {
    word(memory, checked_add(address, offset)?)
}

fn field_u16(message: &[u8; 32], start: usize) -> Result<u16> {
    message
        .get(start..start + 2)
        .and_then(|bytes| bytes.first_chunk::<2>())
        .copied()
        .map(u16::from_le_bytes)
        .with_context(|| format!("short DSP worker message field at {start}"))
}

fn field_u32(message: &[u8; 32], start: usize) -> Result<u32> {
    message
        .get(start..start + 4)
        .and_then(|bytes| bytes.first_chunk::<4>())
        .copied()
        .map(u32::from_le_bytes)
        .with_context(|| format!("short DSP worker message field at {start}"))
}

// The D-STAR worker message carries the shared source and destination
// pointers, a shared base, the frame length and the channel in its
// high half. Band A and band B use different destination pairs.
fn dstar_worker_message(message: &[u8; 32]) -> Result<()> {
    let channel = field_u16(message, 26)?;
    let destinations = match channel {
        0 => DSTAR_DEST_A,
        1 => DSTAR_DEST_B,
        _ => anyhow::bail!("unexpected DSP D-STAR worker channel {channel}"),
    };
    ensure!(
        field_u32(message, 4)? == DSTAR_SOURCE
            && field_u32(message, 8)? == destinations[0]
            && field_u32(message, 12)? == destinations[1]
            && field_u32(message, 16)? == DSTAR_SHARED_BASE
            && field_u32(message, 20)? == 0
            && field_u16(message, 24)? == DSTAR_LENGTH
            && field_u32(message, 28)? == 0,
        "unexpected DSP D-STAR worker message"
    );
    Ok(())
}

pub(in crate::dsp::reset::engine::interrupt) struct Worker {
    pub index: usize,
    pub record: u32,
    pub priority: u32,
    pub node: u32,
    pub message: [u8; 32],
}

// Byte addresses of the task 4 and APRS mailboxes, their kinds,
// priorities, node widths in bytes, slot counts, pools and message copies.
const TASK_MAILBOX: u32 = 0x1183_a2b0;
const TASK_KIND: u32 = 1;
const TASK_PRIORITY: u32 = 3;
const TASK_WIDTH: u32 = 16;
const TASK_SLOTS: u32 = 8;
const TASK_POOL: u32 = 0x1183_9620;
const APRS_MAILBOX: u32 = 0x1183_a308;
const APRS_PRIORITY: u32 = 1;
const APRS_WIDTH: u32 = 8;
const APRS_SLOTS: u32 = 4;
const APRS_POOL: u32 = 0x1183_96e0;
const APRS_MESSAGE_COPY: u32 = 0x1183_8640;
// Task 3 reads the frame bytes from the 4 KiB shared source ring at
// APRS_SOURCE plus the task message's first word and writes them to
// the 4 KiB DDR ring at APRS_RING plus the 16-bit ring cursor. Both
// offsets advance by the frame length and wrap at their ring size.
const APRS_RING_CURSOR: u32 = 0x1183_625c;
const APRS_SOURCE: u32 = 0x8000_b4b0;
const APRS_SOURCE_BYTES: u32 = 0x1000;
const APRS_SHARED_END: u32 = 0x8002_0000;
// The task 4 handler copies the 16-byte message to the top of its
// stack at SP+0x24. Both band A and band B traces write 0x1183_8a3c.
const TASK_MESSAGE_COPY: u32 = 0x1183_8a3c;
const TASK_SOURCE_BASE: u32 = 0x1182_e9c0;
const TASK_SOURCE_STRIDE: u32 = 0x3000;
const TASK_GROUP_BASE: u32 = 0x1183_e488;
const TASK_GROUP_STRIDE: u32 = 8;
const TASK_OUTPUT_BASE: u32 = 0x1182_d3c8;
const TASK_OUTPUT_STRIDE: u32 = 96;
const TASK_CHANNELS: u32 = 2;
// Band A selects channel 0 and group 4; band B selects channel 1 and
// group 5. The three pointers are the channel source state, the group
// slot and the channel output buffer.
const TASK_MESSAGE_A: [u32; 4] = [TASK_KIND, 0x1182_e9c0, 0x1183_e488, 0x1182_d3c8];
const TASK_MESSAGE_B: [u32; 4] = [TASK_KIND, 0x1183_19c0, 0x1183_e490, 0x1182_d428];
const IDLE_RECORD: u32 = 0x1183_a600;
const IDLE_PRIORITY: u32 = 0;
const IDLE_READY: u32 = 1;
// A damaged PFCS can wake the higher-priority receiver before the
// pending task waits on its own mailbox. Bound the intervening switches.
const MAX_INTERVENING: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TaskMessage {
    kind: u32,
    source: u32,
    group: u32,
    output: u32,
    channel: u32,
}

impl TaskMessage {
    fn parse(message: [u32; 4]) -> Result<Self> {
        ensure!(message[0] == TASK_KIND, "unexpected DSP pending task ID");
        let source = message[1];
        let group = message[2];
        let output = message[3];
        let channel = task_index(source, TASK_SOURCE_BASE, TASK_SOURCE_STRIDE, "source")?;
        let output_channel = task_index(output, TASK_OUTPUT_BASE, TASK_OUTPUT_STRIDE, "output")?;
        ensure!(
            channel == output_channel,
            "DSP pending task channel mismatch: source {channel}, output {output_channel}"
        );
        let group_index = task_index(group, TASK_GROUP_BASE, TASK_GROUP_STRIDE, "group")?;
        ensure!(
            group_index == channel,
            "DSP pending task group mismatch: channel {channel}, group {group_index}"
        );
        let parsed = Self {
            kind: message[0],
            source,
            group,
            output,
            channel,
        };
        ensure!(
            parsed.words() == TASK_MESSAGE_A || parsed.words() == TASK_MESSAGE_B,
            "unexpected DSP pending task message {message:#x?}"
        );
        Ok(parsed)
    }

    const fn words(self) -> [u32; 4] {
        [self.kind, self.source, self.group, self.output]
    }
}

fn task_index(value: u32, base: u32, stride: u32, name: &str) -> Result<u32> {
    let offset = value.checked_sub(base).with_context(|| {
        format!("DSP pending task {name} pointer {value:#010x} below base {base:#010x}")
    })?;
    ensure!(
        offset.is_multiple_of(stride),
        "unaligned DSP pending task {name} pointer {value:#010x}"
    );
    let index = offset / stride;
    ensure!(
        index < TASK_CHANNELS,
        "DSP pending task {name} index {index} out of range"
    );
    Ok(index)
}

// The APRS task message carries the source offset in the shared buffer
// and the frame length. The output ring offset is separate guest state.
fn aprs_message(message: &[u32; 4]) -> Result<(u32, u32)> {
    let source = message[0];
    let length = message[1];
    ensure!(
        source < APRS_SOURCE_BYTES
            && length > 0
            && length <= APRS_RING_BYTES
            && APRS_SOURCE
                .checked_add(APRS_SOURCE_BYTES)
                .is_some_and(|end| end <= APRS_SHARED_END),
        "unexpected DSP APRS task message {message:#x?}"
    );
    Ok((source, length))
}

// The audio interrupt can post a type 1 message to task 4 while the
// receiver mailbox is empty. Task 4 is the only ready task above idle.
// The APRS path instead wakes task 3 with an 8-byte frame length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Task4,
    Aprs,
}

#[derive(Clone, Copy, Debug)]
struct PendingMailbox {
    kind: PendingKind,
    mailbox: u32,
    width: u32,
    max_slots: u32,
    pool: u32,
    message_words: usize,
}

#[derive(Clone, Debug)]
struct TaskJob {
    kind: PendingKind,
    index: usize,
    record: u32,
    priority: u32,
    frame: u32,
    node: u32,
    free_head: u32,
    free_tail: u32,
    message: [u32; 4],
    message_words: usize,
    channel: u32,
    sender: u32,
    idle_ready: u32,
    message_copy: u32,
    mailbox: u32,
    slots: u32,
    ring_offset: u32,
}

#[derive(Clone, Copy, Debug)]
struct ReceiverMailbox {
    index: usize,
    mailbox: u32,
    max_slots: u32,
    free_head: u32,
    free_tail: u32,
    free_next: u32,
}

impl Cpu {
    // Validate the guest's type 3 post to task 1. The worker mailbox
    // must contain one message and task 1 must have left its wait queue
    // for the priority-2 ready queue. An empty mailbox keeps the old
    // single-receiver path.
    pub(super) fn worker_post(&self) -> Result<Option<Worker>> {
        let mut waiting = self.progress.handoffs.iter().filter_map(|handoff| {
            let wait = handoff.wait.as_ref()?;
            (wait.mailbox == WORKER_MAILBOX).then_some((handoff.index, wait.saved))
        });
        let (index, saved) = waiting.next().context("missing DSP worker handoff")?;
        ensure!(waiting.next().is_none(), "ambiguous DSP worker handoff");
        let task = self
            .progress
            .tasks
            .get(index)
            .context("unknown DSP worker")?;
        let memory = &self.memory;
        let head = WORKER_MAILBOX + 0x18;
        let filled = word(memory, head)?;
        let tail = word(memory, WORKER_MAILBOX + 0x1c)?;
        let state = word_at(memory, task.record, 20)?;
        if filled == head {
            ensure!(
                tail == head && state == 2,
                "DSP worker ready without a message"
            );
            return Ok(None);
        }
        let message = self.worker_message(filled)?;
        let wait_head = WORKER_MAILBOX + 0x38;
        let waiter = word_at(memory, task.record, 24)?;
        let stack_end = checked_add(task.base, task.size)?;
        ensure!(
            task.priority == WORKER_PRIORITY
                && state == 1
                && word_at(memory, task.record, 16)? == saved
                && waiter >= task.base
                && waiter.checked_add(20).is_some_and(|end| end <= stack_end)
                && word(memory, wait_head)? == wait_head
                && word_at(memory, wait_head, 4)? == wait_head
                && word(memory, waiter)? == wait_head
                && word_at(memory, waiter, 4)? == wait_head
                && word_at(memory, waiter, 8)? == task.record,
            "DSP worker did not leave its wait queue"
        );
        let queue = tasks::HEADS
            .checked_add(
                task.priority
                    .checked_mul(8)
                    .context("DSP worker priority overflow")?,
            )
            .context("DSP worker queue overflow")?;
        let worker_bit = 1_u32
            .checked_shl(task.priority)
            .context("DSP worker priority overflow")?;
        ensure!(
            word(memory, queue)? == task.record
                && word_at(memory, queue, 4)? == task.record
                && word(memory, task.record)? == queue
                && word_at(memory, task.record, 4)? == queue
                && word(memory, tasks::READY)? & worker_bit != 0,
            "DSP worker not linked on its ready queue"
        );
        Ok(Some(Worker {
            index,
            record: task.record,
            priority: task.priority,
            node: filled,
            message,
        }))
    }

    // Validate the worker mailbox slot and its type 3 or D-STAR type 1
    // message before the guest's post is allowed to schedule the worker.
    fn worker_message(&self, filled: u32) -> Result<[u8; 32]> {
        let memory = &self.memory;
        let head = WORKER_MAILBOX + 0x18;
        let tail = word(memory, WORKER_MAILBOX + 0x1c)?;
        let slots = word(memory, WORKER_MAILBOX + 0x10)?;
        let width = word(memory, WORKER_MAILBOX + 4)?;
        let max_slots = word(memory, WORKER_MAILBOX + 8)?;
        let pool = word(memory, WORKER_MAILBOX + 0x14)?;
        let node_size = width
            .checked_add(8)
            .context("DSP worker node size overflow")?;
        let pool_end = pool
            .checked_add(
                max_slots
                    .checked_mul(node_size)
                    .context("DSP worker pool overflow")?,
            )
            .context("DSP worker pool overflow")?;
        ensure!(
            width == WORKER_WIDTH
                && max_slots == WORKER_SLOTS
                && slots > 0
                && slots.checked_add(1) == Some(max_slots)
                && tail == filled
                && filled.is_multiple_of(4)
                && pool >= 0x1180_0000
                && pool_end <= 0x1184_0000
                && filled >= pool
                && filled < pool_end
                && filled
                    .checked_sub(pool)
                    .is_some_and(|offset| offset.is_multiple_of(node_size))
                && filled
                    .checked_add(node_size)
                    .is_some_and(|end| end <= 0x1184_0000)
                && word(memory, filled)? == head
                && word_at(memory, filled, 4)? == head
                && word(memory, head)? == filled
                && word_at(memory, head, 4)? == filled,
            "invalid DSP worker mailbox chain or slot"
        );
        self.check_worker_free_list(filled, slots, max_slots, pool, pool_end, node_size)?;
        let message_start = filled
            .checked_add(8)
            .context("DSP worker message overflow")?;
        let message_end = message_start
            .checked_add(32)
            .context("DSP worker message overflow")?;
        let mut message = [0; 32];
        for (byte, address) in message.iter_mut().zip(message_start..message_end) {
            *byte = u8::try_from(memory.load(address, 1)?)?;
        }
        match field_u32(&message, 0)? {
            WORKER_KIND => ensure!(
                field_u16(&message, 4)? == 3
                    && field_u16(&message, 18)? == 4
                    && field_u16(&message, 20)? < 2,
                "unexpected DSP worker message TLV"
            ),
            DSTAR_KIND => dstar_worker_message(&message)?,
            kind => anyhow::bail!("unexpected DSP worker message kind {kind}"),
        }
        Ok(message)
    }

    fn check_worker_free_list(
        &self,
        filled: u32,
        slots: u32,
        max_slots: u32,
        pool: u32,
        pool_end: u32,
        node_size: u32,
    ) -> Result<()> {
        let memory = &self.memory;
        let free = WORKER_MAILBOX + 0x20;
        let mut prev = free;
        let mut next = word(memory, free)?;
        let mut free_count = 0_u32;
        while next != free {
            ensure!(
                free_count < max_slots
                    && next >= pool
                    && next < pool_end
                    && next
                        .checked_sub(pool)
                        .is_some_and(|offset| offset.is_multiple_of(node_size))
                    && next != filled
                    && word_at(memory, next, 4)? == prev
                    && word(memory, prev)? == next,
                "invalid DSP worker free list"
            );
            prev = next;
            next = word(memory, next)?;
            free_count = free_count
                .checked_add(1)
                .context("DSP worker free count overflow")?;
        }
        ensure!(
            word_at(memory, free, 4)? == prev && free_count == slots,
            "invalid DSP worker free list tail or count"
        );
        Ok(())
    }

    // The guest post routine unlinks the receiver from its mailbox wait
    // queue before the interrupt unlocks. Check that transition and the
    // saved frame the scheduler will restore.
    pub(super) fn check_receiver_wakeup(&self, post: &Post) -> Result<()> {
        let task = self
            .progress
            .tasks
            .get(post.receiver)
            .context("unknown DSP receiver")?;
        let frame = self
            .progress
            .handoffs
            .iter()
            .find(|handoff| handoff.index == post.receiver)
            .and_then(|handoff| handoff.wait.as_ref())
            .filter(|wait| wait.mailbox == post.mailbox)
            .context("missing suspended DSP receiver")?
            .saved;
        let head = checked_add(post.mailbox, 0x38)?;
        let waiter = word_at(&self.memory, task.record, 24)?;
        let stack_end = checked_add(task.base, task.size)?;
        ensure!(
            word_at(&self.memory, task.record, 16)? == frame
                && word_at(&self.memory, task.record, 20)? == 1
                && waiter >= task.base
                && waiter.checked_add(20).is_some_and(|end| end <= stack_end)
                && word(&self.memory, head)? == head
                && word_at(&self.memory, head, 4)? == head
                && word(&self.memory, waiter)? == head
                && word_at(&self.memory, waiter, 4)? == head
                && word_at(&self.memory, waiter, 8)? == task.record,
            "DSP receiver did not leave its wait queue"
        );
        Ok(())
    }

    // The live receiver is the highest-priority ready task. A pending
    // worker post adds its lower-priority bit to the ready mask.
    pub(super) fn live_ready(&self, post: &Post, worker: Option<&Worker>) -> Result<u32> {
        let receiver = self
            .progress
            .tasks
            .get(post.receiver)
            .context("unknown DSP receiver")?;
        let mut expected = self.receiver_ready(post)?;
        if let Some(worker) = worker {
            let task = self
                .progress
                .tasks
                .get(worker.index)
                .context("missing DSP worker")?;
            ensure!(
                task.record == worker.record
                    && task.priority == worker.priority
                    && worker.priority < receiver.priority
                    && word_at(&self.memory, task.record, 20)? == 1
                    && word(&self.memory, WORKER_MAILBOX + 0x18)? == worker.node
                    && word_at(&self.memory, worker.node, 8)? == field_u32(&worker.message, 0)?
                    && self.worker_message_matches(worker.node, &worker.message)?,
                "DSP worker post changed before scheduling"
            );
            let worker_bit = 1_u32
                .checked_shl(worker.priority)
                .context("DSP worker priority overflow")?;
            expected |= worker_bit;
        }
        let blocked = self.blocked_tasks(Some(post.receiver))?;
        tasks::check_queues(&self.memory, &self.progress.tasks, &blocked)?;
        ensure!(
            word(&self.memory, tasks::READY)? == expected,
            "unexpected DSP ready mask {:#x}, expected {expected:#x}",
            word(&self.memory, tasks::READY)?
        );
        Ok(expected)
    }

    fn worker_message_matches(&self, node: u32, message: &[u8; 32]) -> Result<bool> {
        let start = node.checked_add(8).context("DSP worker message overflow")?;
        let mut bytes = [0; 32];
        for (byte, address) in bytes.iter_mut().zip(start..) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        Ok(bytes == *message)
    }

    // The receiver has blocked and the scheduler selected the pending
    // worker. Run the worker on its saved frame until it blocks on its
    // mailbox, then return to the interrupted task.
    pub(super) fn finish_worker(
        &mut self,
        post: &Post,
        worker: &Worker,
        receiver: u32,
        sender: u32,
        idle_ready: u32,
    ) -> Result<()> {
        let sender_record = checked_add(sender, 16)?;
        let idle_frame = word(&self.memory, sender_record)?;
        let worker_bit = 1_u32
            .checked_shl(worker.priority)
            .context("DSP worker priority overflow")?;
        let expected_ready = idle_ready | worker_bit;
        let receiver_record = checked_add(receiver, 16)?;
        let worker_record = checked_add(worker.record, 16)?;
        ensure!(
            self.pc == SCHEDULE
                && self.regs.read(false, 4)? == receiver_record
                && self.regs.read(true, 4)? == worker_record
                && word(&self.memory, ACTIVE)? == worker.record
                && word(&self.memory, tasks::READY)? == expected_ready
                && word_at(&self.memory, worker.record, 20)? == 1,
            "DSP did not select the pending worker"
        );
        let worker_frame = word(&self.memory, worker_record)?;
        self.restore_task(receiver, worker.record, worker_frame)?;
        ensure!(
            self.pc == RESUME && worker_frame.checked_add(48) == Some(self.regs.read(true, 15)?),
            "DSP worker did not resume"
        );
        let changes = self.memory.changes.len();
        self.ddr_scratch = true;
        let result = self.until(RECEIVE);
        self.ddr_scratch = false;
        result?;
        ensure!(
            self.regs.read(false, 4)? == WORKER_MAILBOX && self.regs.read(false, 6)? == u32::MAX,
            "DSP worker did not wait on its mailbox"
        );
        self.check_worker_receive(post, worker, changes)?;
        // Let the worker block and the scheduler select the interrupted
        // task. The wait function rejoins the mailbox wait queue and the
        // context switch saves the worker frame at its record.
        self.until(SCHEDULE)?;
        let wait_head = WORKER_MAILBOX + 0x38;
        let waiter = word_at(&self.memory, worker.record, 24)?;
        let task = self
            .progress
            .tasks
            .get(worker.index)
            .context("missing DSP worker")?;
        let stack_end = checked_add(task.base, task.size)?;
        ensure!(
            self.regs.read(false, 4)? == worker_record
                && self.regs.read(true, 4)? == sender_record
                && word(&self.memory, ACTIVE)? == sender
                && word(&self.memory, tasks::READY)? == idle_ready
                && word(&self.memory, worker_record)? == worker_frame
                && word_at(&self.memory, worker.record, 20)? == 2
                && waiter >= task.base
                && waiter.checked_add(20).is_some_and(|end| end <= stack_end)
                && word(&self.memory, wait_head)? == waiter
                && word_at(&self.memory, wait_head, 4)? == waiter
                && word(&self.memory, waiter)? == wait_head
                && word_at(&self.memory, waiter, 4)? == wait_head
                && word_at(&self.memory, waiter, 8)? == worker.record,
            "DSP did not return to the interrupted task after the worker"
        );
        self.restore_task(worker.record, sender, idle_frame)?;
        ensure!(
            self.pc == RESUME && idle_frame.checked_add(48) == Some(self.regs.read(true, 15)?),
            "interrupted DSP task did not resume after the worker"
        );
        let mut blocked = self.blocked_tasks(None)?;
        blocked.retain(|&index| index != worker.index);
        blocked.push(worker.index);
        ensure!(
            dispatch::suspended(self, worker.index, &blocked)? == wait_head,
            "DSP worker did not suspend cleanly"
        );
        Ok(())
    }

    // The worker copies the 32-byte message to its stack before
    // dispatching on the type. Check every received byte, the callback's
    // DDR scratch stores and both mailboxes.
    fn check_worker_receive(&self, post: &Post, worker: &Worker, changes: usize) -> Result<()> {
        let message_address = self
            .regs
            .read(true, 15)?
            .checked_add(4)
            .context("DSP worker message stack overflow")?;
        let message_end = message_address
            .checked_add(32)
            .context("DSP worker message stack overflow")?;
        let mut payload = [0; 32];
        for (byte, address) in payload.iter_mut().zip(message_address..message_end) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        ensure!(
            payload == worker.message,
            "DSP worker received a different message"
        );
        // The type 3 callback writes the channel value and its fixed
        // length to the channel's DDR scratch slot. The D-STAR type 1
        // handler writes the channel's 0x90-byte frame scratch.
        let ddr = self
            .memory
            .changes
            .iter()
            .skip(changes)
            .copied()
            .filter(|&(address, _)| address >= 0x8000_0000);
        match field_u32(&worker.message, 0)? {
            WORKER_KIND => {
                let channel = field_u16(&worker.message, 20)?;
                let value = field_u32(&worker.message, 8)?;
                let stride = u32::from(channel)
                    .checked_mul(WORKER_CHANNEL_STRIDE)
                    .context("DSP worker channel slot overflow")?;
                let slot = WORKER_CHANNEL_BASE
                    .checked_add(stride)
                    .context("DSP worker channel slot overflow")?;
                let value_end = slot
                    .checked_add(4)
                    .context("DSP worker channel slot overflow")?;
                let length_end = value_end
                    .checked_add(4)
                    .context("DSP worker channel slot overflow")?;
                let expected = (value_end..length_end)
                    .zip(4_u16.to_le_bytes())
                    .chain((slot..value_end).zip(value.to_le_bytes()));
                ensure!(ddr.eq(expected), "incorrect DSP worker callback stores");
            }
            DSTAR_KIND => {
                let channel = field_u16(&worker.message, 26)?;
                let stride = u32::from(channel)
                    .checked_mul(WORKER_CHANNEL_STRIDE)
                    .context("DSP D-STAR worker channel slot overflow")?;
                let base = WORKER_CHANNEL_BASE
                    .checked_add(stride)
                    .and_then(|slot| slot.checked_add(DSTAR_WORKER_OFFSET))
                    .context("DSP D-STAR worker channel slot overflow")?;
                let end = base
                    .checked_add(DSTAR_WORKER_BYTES)
                    .context("DSP D-STAR worker channel slot overflow")?;
                ensure!(
                    ddr.map(|(address, _)| address).eq(base..end),
                    "incorrect DSP D-STAR worker callback stores"
                );
            }
            kind => anyhow::bail!("unexpected DSP worker message kind {kind}"),
        }
        // The worker consumed the message and returned its node to the
        // free list. The receiver mailbox must remain empty and intact.
        let head = WORKER_MAILBOX + 0x18;
        let free = WORKER_MAILBOX + 0x20;
        let rx_head = checked_add(post.mailbox, 0x18)?;
        ensure!(
            word(&self.memory, head)? == head
                && word_at(&self.memory, head, 4)? == head
                && word(&self.memory, WORKER_MAILBOX + 8)? == WORKER_SLOTS
                && word(&self.memory, WORKER_MAILBOX + 0x10)? == WORKER_SLOTS
                && word_at(&self.memory, free, 4)? == worker.node
                && word(&self.memory, worker.node)? == free
                && word(&self.memory, rx_head)? == rx_head
                && word_at(&self.memory, rx_head, 4)? == rx_head
                && word_at(&self.memory, post.mailbox, 0x10)?
                    == word_at(&self.memory, post.mailbox, 8)?,
            "DSP worker did not drain its mailbox or changed the receiver mailbox"
        );
        Ok(())
    }

    // The audio interrupt runs in the interrupted idle task. Check that
    // the sender is task 6, still active on the priority-0 queue, and
    // that only the pending task has been added to the ready mask.
    fn pending_sender(&self, ready_bit: u32) -> Result<(u32, u32)> {
        let (sender, idle_ready) = self.interrupted_task()?;
        let task = self
            .progress
            .tasks
            .iter()
            .find(|task| task.record == sender)
            .context("unknown DSP pending task sender")?;
        let queue = tasks::HEADS
            .checked_add(
                task.priority
                    .checked_mul(8)
                    .context("DSP pending task sender priority overflow")?,
            )
            .context("DSP pending task sender queue overflow")?;
        let frame = word_at(&self.memory, task.record, 16)?;
        let stack_end = checked_add(task.base, task.size)?;
        ensure!(
            sender == IDLE_RECORD
                && task.priority == IDLE_PRIORITY
                && idle_ready == IDLE_READY
                && word_at(&self.memory, task.record, 8)? == IDLE_PRIORITY
                && word_at(&self.memory, task.record, 12)? == IDLE_READY
                && word_at(&self.memory, task.record, 20)? == 1
                && frame.is_multiple_of(8)
                && frame >= task.base
                && frame.checked_add(52).is_some_and(|end| end <= stack_end)
                && word_at(&self.memory, task.record, 64)? == queue
                && word(&self.memory, ACTIVE)? == sender
                && word(&self.memory, ACTIVE + 4)? == queue
                && word(&self.memory, queue)? == sender
                && word_at(&self.memory, queue, 4)? == sender
                && word(&self.memory, task.record)? == queue
                && word_at(&self.memory, task.record, 4)? == queue
                && word(&self.memory, tasks::READY)? == idle_ready | ready_bit,
            "unexpected DSP pending task sender"
        );
        Ok((sender, idle_ready))
    }

    fn pending_mailbox(&self) -> Result<PendingMailbox> {
        let task4_filled = word_at(&self.memory, TASK_MAILBOX, 0x18)? != TASK_MAILBOX + 0x18;
        let aprs_filled = word_at(&self.memory, APRS_MAILBOX, 0x18)? != APRS_MAILBOX + 0x18;
        ensure!(
            task4_filled != aprs_filled,
            "ambiguous DSP pending task mailbox"
        );
        Ok(if task4_filled {
            PendingMailbox {
                kind: PendingKind::Task4,
                mailbox: TASK_MAILBOX,
                width: TASK_WIDTH,
                max_slots: TASK_SLOTS,
                pool: TASK_POOL,
                message_words: 4,
            }
        } else {
            PendingMailbox {
                kind: PendingKind::Aprs,
                mailbox: APRS_MAILBOX,
                width: APRS_WIDTH,
                max_slots: APRS_SLOTS,
                pool: APRS_POOL,
                message_words: 2,
            }
        })
    }

    fn pending_task_frame(
        &self,
        mailbox: PendingMailbox,
        task: &tasks::Task,
        saved: u32,
        stack_end: u32,
    ) -> Result<u32> {
        let memory = &self.memory;
        ensure!(
            saved.is_multiple_of(8)
                && saved >= task.base
                && saved.checked_add(52).is_some_and(|end| end <= stack_end)
                && word_at(memory, saved, 4)? == RESUME
                && word_at(memory, saved, 48)? == RESUME,
            "invalid DSP pending task frame"
        );
        let message_copy = word_at(memory, saved, 68)?;
        let expected_copy = match mailbox.kind {
            PendingKind::Task4 => (TASK_MESSAGE_COPY, task.sp.checked_add(0x24)),
            PendingKind::Aprs => (APRS_MESSAGE_COPY, task.sp.checked_add(0x28)),
        };
        let message_bytes = u32::try_from(mailbox.message_words * 4)?;
        ensure!(
            message_copy == expected_copy.0
                && expected_copy.1 == Some(message_copy)
                && message_copy.is_multiple_of(4)
                && message_copy >= task.base
                && message_copy
                    .checked_add(message_bytes)
                    .is_some_and(|end| end <= stack_end),
            "unexpected DSP pending task message buffer"
        );
        Ok(message_copy)
    }

    // The audio interrupt can wake task 4 or task 3 without a receiver
    // message. Check the sender, the mailbox that holds the message, the
    // wait queue it left, its ready queue and the saved frame that holds
    // the message buffer pointer.
    fn pending_task(&self) -> Result<Option<TaskJob>> {
        if word(&self.memory, super::super::LOCK + 8)? == 0 {
            return Ok(None);
        }
        let mailbox = self.pending_mailbox()?;
        let mut waiting = self.progress.handoffs.iter().filter_map(|handoff| {
            let wait = handoff.wait.as_ref()?;
            (wait.mailbox == mailbox.mailbox).then_some((handoff.index, wait.saved))
        });
        let (index, saved) = waiting.next().context("missing DSP pending task handoff")?;
        ensure!(
            waiting.next().is_none(),
            "ambiguous DSP pending task handoff"
        );
        let task = self
            .progress
            .tasks
            .get(index)
            .context("unknown DSP pending task")?;
        let task_bit = 1_u32
            .checked_shl(task.priority)
            .context("DSP pending task priority overflow")?;
        let (sender, idle_ready) = self.pending_sender(task_bit)?;
        let memory = &self.memory;
        let head = checked_add(mailbox.mailbox, 0x18)?;
        let filled = word(memory, head)?;
        let tail = word_at(memory, mailbox.mailbox, 0x1c)?;
        let queue = tasks::HEADS
            .checked_add(
                task.priority
                    .checked_mul(8)
                    .context("DSP pending task priority overflow")?,
            )
            .context("DSP pending task queue overflow")?;
        let wait_head = checked_add(mailbox.mailbox, 0x38)?;
        let waiter = word_at(memory, task.record, 24)?;
        let stack_end = checked_add(task.base, task.size)?;
        let expected_priority = match mailbox.kind {
            PendingKind::Task4 => TASK_PRIORITY,
            PendingKind::Aprs => APRS_PRIORITY,
        };
        ensure!(
            task.priority == expected_priority
                && word_at(memory, task.record, 20)? == 1
                && word_at(memory, task.record, 16)? == saved
                && word_at(memory, task.record, 8)? == task.priority
                && word_at(memory, task.record, 12)? == task_bit
                && word_at(memory, task.record, 64)? == queue
                && waiter >= task.base
                && waiter.checked_add(20).is_some_and(|end| end <= stack_end)
                && word(memory, wait_head)? == wait_head
                && word_at(memory, wait_head, 4)? == wait_head
                && word(memory, waiter)? == wait_head
                && word_at(memory, waiter, 4)? == wait_head
                && word_at(memory, waiter, 8)? == task.record,
            "DSP pending task did not leave its wait queue"
        );
        ensure!(
            word(memory, tasks::READY)? & task_bit != 0
                && word(memory, queue)? == task.record
                && word_at(memory, queue, 4)? == task.record
                && word(memory, task.record)? == queue
                && word_at(memory, task.record, 4)? == queue,
            "DSP pending task not linked on its ready queue"
        );
        let message_copy = self.pending_task_frame(mailbox, task, saved, stack_end)?;
        let ring_offset = match mailbox.kind {
            PendingKind::Task4 => 0,
            PendingKind::Aprs => {
                let offset = u32::try_from(self.memory.load(APRS_RING_CURSOR, 2)?)?;
                ensure!(
                    offset < APRS_RING_BYTES,
                    "DSP APRS ring offset out of range"
                );
                offset
            }
        };
        let free = checked_add(mailbox.mailbox, 0x20)?;
        let free_head = word(memory, free)?;
        let free_tail = word_at(memory, free, 4)?;
        let (message, channel) = self.task_message(mailbox, filled, tail)?;
        Ok(Some(TaskJob {
            kind: mailbox.kind,
            index,
            record: task.record,
            priority: task.priority,
            frame: saved,
            node: filled,
            free_head,
            free_tail,
            message,
            message_words: mailbox.message_words,
            channel,
            sender,
            idle_ready,
            message_copy,
            mailbox: mailbox.mailbox,
            slots: mailbox.max_slots,
            ring_offset,
        }))
    }

    fn task_message(
        &self,
        mailbox: PendingMailbox,
        filled: u32,
        tail: u32,
    ) -> Result<([u32; 4], u32)> {
        let memory = &self.memory;
        let head = checked_add(mailbox.mailbox, 0x18)?;
        let slots = word_at(memory, mailbox.mailbox, 0x10)?;
        let actual_width = word_at(memory, mailbox.mailbox, 4)?;
        let actual_max_slots = word_at(memory, mailbox.mailbox, 8)?;
        let actual_pool = word_at(memory, mailbox.mailbox, 0x14)?;
        let node_size = actual_width
            .checked_add(8)
            .context("DSP pending task node size overflow")?;
        let pool_end = actual_pool
            .checked_add(
                actual_max_slots
                    .checked_mul(node_size)
                    .context("DSP pending task pool overflow")?,
            )
            .context("DSP pending task pool overflow")?;
        ensure!(
            actual_width == mailbox.width
                && actual_max_slots == mailbox.max_slots
                && slots > 0
                && slots.checked_add(1) == Some(mailbox.max_slots)
                && tail == filled
                && filled.is_multiple_of(4)
                && actual_pool == mailbox.pool
                && pool_end <= 0x1184_0000
                && filled >= mailbox.pool
                && filled < pool_end
                && filled
                    .checked_sub(mailbox.pool)
                    .is_some_and(|offset| offset.is_multiple_of(node_size))
                && filled
                    .checked_add(node_size)
                    .is_some_and(|end| end <= 0x1184_0000)
                && word(memory, filled)? == head
                && word_at(memory, filled, 4)? == head
                && word(memory, head)? == filled
                && word_at(memory, head, 4)? == filled,
            "invalid DSP pending task mailbox chain or slot"
        );
        self.check_task_free_list(mailbox, filled, slots, node_size)?;
        let mut message = [0_u32; 4];
        for (i, word) in message.iter_mut().enumerate() {
            let offset = u32::try_from(8 + 4 * i)?;
            if offset < 8 + mailbox.width {
                *word = word_at(memory, filled, offset)?;
            }
        }
        match mailbox.kind {
            PendingKind::Task4 => {
                let parsed = TaskMessage::parse(message)?;
                Ok((parsed.words(), parsed.channel))
            }
            PendingKind::Aprs => {
                let _ = aprs_message(&message)?;
                Ok((message, 0))
            }
        }
    }

    fn check_task_free_list(
        &self,
        mailbox: PendingMailbox,
        filled: u32,
        slots: u32,
        node_size: u32,
    ) -> Result<()> {
        let memory = &self.memory;
        let free = checked_add(mailbox.mailbox, 0x20)?;
        let pool_end = mailbox
            .pool
            .checked_add(
                mailbox
                    .max_slots
                    .checked_mul(node_size)
                    .context("DSP pending task pool overflow")?,
            )
            .context("DSP pending task pool overflow")?;
        let mut prev = free;
        let mut next = word(memory, free)?;
        let mut free_count = 0_u32;
        while next != free {
            ensure!(
                free_count < mailbox.max_slots
                    && next >= mailbox.pool
                    && next < pool_end
                    && next
                        .checked_sub(mailbox.pool)
                        .is_some_and(|offset| offset.is_multiple_of(node_size))
                    && next != filled
                    && word_at(memory, next, 4)? == prev
                    && word(memory, prev)? == next,
                "invalid DSP pending task free list"
            );
            prev = next;
            next = word(memory, next)?;
            free_count = free_count
                .checked_add(1)
                .context("DSP pending task free count overflow")?;
        }
        ensure!(
            word_at(memory, free, 4)? == prev && free_count == slots,
            "invalid DSP pending task free list tail or count"
        );
        Ok(())
    }

    fn check_pending_message_copy(&self, job: &TaskJob) -> Result<()> {
        let mut copy = [0_u32; 4];
        for (i, word) in copy.iter_mut().take(job.message_words).enumerate() {
            let offset = u32::try_from(4 * i)?;
            *word = word_at(&self.memory, job.message_copy, offset)?;
        }
        ensure!(
            copy.get(..job.message_words) == job.message.get(..job.message_words),
            "DSP pending task received a different message"
        );
        match job.kind {
            PendingKind::Task4 => ensure!(
                TaskMessage::parse(copy)?.channel == job.channel,
                "DSP pending task received a different channel"
            ),
            PendingKind::Aprs => {
                let _ =
                    aprs_message(&copy).context("DSP APRS task received a different message")?;
            }
        }
        Ok(())
    }

    fn check_aprs_ring(&self, job: &TaskJob, changes: usize) -> Result<()> {
        let (source_offset, length) = aprs_message(&job.message)?;
        let ring_end = APRS_RING
            .checked_add(APRS_RING_BYTES)
            .context("DSP APRS ring overflow")?;
        ensure!(
            job.ring_offset < APRS_RING_BYTES,
            "DSP APRS ring offset out of range"
        );
        let mut expected = APRS_RING
            .checked_add(job.ring_offset)
            .context("DSP APRS ring offset overflow")?;
        let mut count = 0_u32;
        for &(address, byte) in self
            .memory
            .changes
            .iter()
            .skip(changes)
            .filter(|&&(address, _)| (APRS_RING..ring_end).contains(&address))
        {
            ensure!(address == expected, "DSP APRS ring store out of order");
            let source = APRS_SOURCE
                .checked_add(
                    source_offset
                        .checked_add(count)
                        .context("DSP APRS source overflow")?
                        % APRS_SOURCE_BYTES,
                )
                .context("DSP APRS source address overflow")?;
            let source_byte = self.memory.load(source, 1)?;
            ensure!(
                u64::from(byte) == source_byte,
                "DSP APRS ring store does not match source at count {count} address {address:#x} byte {byte:#x} source {source:#x} source_byte {source_byte:#x} message {:#x?} ring_offset {:#x}",
                job.message,
                job.ring_offset
            );
            let relative = expected
                .checked_sub(APRS_RING)
                .context("DSP APRS ring store below base")?;
            expected = APRS_RING
                .checked_add(
                    relative.checked_add(1).context("DSP APRS ring overflow")? % APRS_RING_BYTES,
                )
                .context("DSP APRS ring overflow")?;
            count = count.checked_add(1).context("DSP APRS ring overflow")?;
        }
        ensure!(count == length, "DSP APRS ring length mismatch");
        let cursor = u32::try_from(self.memory.load(APRS_RING_CURSOR, 2)?)?;
        let expected_cursor = (job.ring_offset + length) % APRS_RING_BYTES;
        ensure!(
            cursor == expected_cursor,
            "DSP APRS ring cursor mismatch: {cursor:#x} != {expected_cursor:#x}"
        );
        Ok(())
    }

    fn check_mailbox_drained(
        &self,
        mailbox: u32,
        slots: u32,
        free_head: u32,
        free_tail: u32,
        appended: u32,
    ) -> Result<()> {
        let memory = &self.memory;
        let head = checked_add(mailbox, 0x18)?;
        let free = checked_add(mailbox, 0x20)?;
        ensure!(
            word(memory, head)? == head
                && word_at(memory, head, 4)? == head
                && word_at(memory, mailbox, 0x10)? == slots
                && word(memory, free)? == free_head
                && word_at(memory, free, 4)? == appended
                && word(memory, appended)? == free
                && word_at(memory, appended, 4)? == free_tail
                && word(memory, free_tail)? == appended,
            "DSP mailbox was not drained"
        );
        Ok(())
    }

    fn check_pending_mailbox_drained(&self, job: &TaskJob) -> Result<()> {
        self.check_mailbox_drained(
            job.mailbox,
            job.slots,
            job.free_head,
            job.free_tail,
            job.node,
        )
        .context("DSP pending task did not drain its mailbox")
    }

    fn check_pending_frame(&self, job: &TaskJob, frame: u32) -> Result<()> {
        let task = self
            .progress
            .tasks
            .get(job.index)
            .context("unknown DSP pending task")?;
        let stack_end = checked_add(task.base, task.size)?;
        ensure!(
            task.record == job.record
                && frame.is_multiple_of(8)
                && frame >= task.base
                && frame.checked_add(52).is_some_and(|end| end <= stack_end)
                && word_at(&self.memory, frame, 4)? == RESUME
                && word_at(&self.memory, frame, 48)? == RESUME,
            "invalid DSP pending task frame"
        );
        Ok(())
    }

    fn pending_receive(&self) -> Result<usize> {
        let active = word(&self.memory, ACTIVE)?;
        let index = self
            .progress
            .tasks
            .iter()
            .position(|task| task.record == active)
            .context("unknown active DSP task at receive")?;
        let task = self
            .progress
            .tasks
            .get(index)
            .context("missing active DSP task at receive")?;
        ensure!(
            task.record == active && word(&self.memory, task.record + 20)? == 1,
            "DSP receive from a non-running task"
        );
        Ok(index)
    }

    fn check_pending_wait(&self, job: &TaskJob, mailbox: u32) -> Result<()> {
        let ready = job.idle_ready
            | 1_u32
                .checked_shl(job.priority)
                .context("DSP pending task priority overflow")?;
        let queue = tasks::HEADS
            .checked_add(
                job.priority
                    .checked_mul(8)
                    .context("DSP pending task queue overflow")?,
            )
            .context("DSP pending task queue overflow")?;
        ensure!(
            mailbox == job.mailbox
                && word(&self.memory, ACTIVE)? == job.record
                && word(&self.memory, ACTIVE + 4)? == queue
                && word(&self.memory, job.record + 20)? == 1
                && word(&self.memory, tasks::READY)? == ready,
            "DSP pending task did not wait while active"
        );
        Ok(())
    }

    // A higher-priority receiver can run between the pending task's
    // resume and its own mailbox wait. Check that it is genuinely ready
    // and that its wait is on the receiver mailbox.
    fn check_intervening_wait(&self, job: &TaskJob, index: usize, mailbox: u32) -> Result<()> {
        let task = self
            .progress
            .tasks
            .get(index)
            .context("unknown intervening DSP task")?;
        let post = self.progress.post.as_ref().context("missing DSP post")?;
        let ready = word(&self.memory, tasks::READY)?;
        let task_bit = 1_u32
            .checked_shl(task.priority)
            .context("DSP intervening task priority overflow")?;
        let job_bit = 1_u32
            .checked_shl(job.priority)
            .context("DSP pending task priority overflow")?;
        let queue = tasks::HEADS
            .checked_add(
                task.priority
                    .checked_mul(8)
                    .context("DSP intervening task queue overflow")?,
            )
            .context("DSP intervening task queue overflow")?;
        ensure!(
            index != job.index
                && task.record != job.record
                && task.priority > job.priority
                && index == post.receiver
                && mailbox == post.mailbox
                && word(&self.memory, task.record + 20)? == 1
                && word(&self.memory, task.record + 8)? == task.priority
                && word(&self.memory, task.record + 12)? == task_bit
                && word(&self.memory, task.record + 64)? == queue
                && ready & task_bit != 0
                && ready & job_bit != 0
                && word(&self.memory, ACTIVE)? == task.record
                && word(&self.memory, ACTIVE + 4)? == queue
                && word(&self.memory, queue)? == task.record
                && word_at(&self.memory, queue, 4)? == task.record
                && word(&self.memory, task.record)? == queue
                && word_at(&self.memory, task.record, 4)? == queue,
            "unexpected intervening DSP task state"
        );
        let blocked = self.blocked_tasks(None)?;
        tasks::check_queues(&self.memory, &self.progress.tasks, &blocked)?;
        Ok(())
    }

    fn check_intervening_switch(
        &self,
        job: &TaskJob,
        index: usize,
        save_to: u32,
        expected_ready: u32,
    ) -> Result<u32> {
        let task = self
            .progress
            .tasks
            .get(index)
            .context("unknown intervening DSP task")?;
        ensure!(
            save_to == task.record + 16
                && self.regs.read(false, 4)? == save_to
                && self.regs.read(true, 4)? == job.record + 16
                && word(&self.memory, ACTIVE)? == job.record
                && word(&self.memory, tasks::READY)? == expected_ready
                && word(&self.memory, task.record + 20)? == 2
                && word(&self.memory, job.record + 20)? == 1,
            "DSP did not return to the pending task after the intervening wait"
        );
        let frame = word(&self.memory, job.record + 16)?;
        self.check_pending_frame(job, frame)?;
        Ok(frame)
    }

    fn receiver_mailbox(&self) -> Result<ReceiverMailbox> {
        let post = self.progress.post.as_ref().context("missing DSP post")?;
        let index = post.receiver;
        let mailbox = post.mailbox;
        let head = checked_add(mailbox, 0x18)?;
        let free = checked_add(mailbox, 0x20)?;
        let max_slots = word_at(&self.memory, mailbox, 8)?;
        let free_head = word(&self.memory, free)?;
        let free_tail = word_at(&self.memory, free, 4)?;
        let free_next = word(&self.memory, free_head)?;
        ensure!(
            max_slots > 1
                && word(&self.memory, head)? == head
                && word_at(&self.memory, head, 4)? == head
                && word_at(&self.memory, mailbox, 0x10)? == max_slots
                && free_head != free
                && free_tail != free
                && free_next != free
                && free_next != free_head
                && word_at(&self.memory, free_head, 4)? == free
                && word(&self.memory, free_tail)? == free,
            "DSP receiver mailbox was not empty"
        );
        Ok(ReceiverMailbox {
            index,
            mailbox,
            max_slots,
            free_head,
            free_tail,
            free_next,
        })
    }

    fn run_intervening_task(
        &mut self,
        job: &TaskJob,
        index: usize,
        save_to: u32,
        mailbox: u32,
        expected_ready: u32,
        receiver: ReceiverMailbox,
    ) -> Result<()> {
        self.check_intervening_wait(job, index, mailbox)?;
        self.until(SCHEDULE)?;
        let frame = self.check_intervening_switch(job, index, save_to, expected_ready)?;
        let task = self
            .progress
            .tasks
            .get(index)
            .context("unknown intervening DSP task")?;
        self.restore_task(task.record, job.record, frame)?;
        let mut blocked = self.blocked_tasks(Some(index))?;
        blocked.push(index);
        ensure!(
            dispatch::suspended(self, index, &blocked)? == mailbox + 0x38,
            "intervening DSP task did not suspend cleanly"
        );
        self.check_mailbox_drained(
            receiver.mailbox,
            receiver.max_slots,
            receiver.free_next,
            receiver.free_tail,
            receiver.free_head,
        )
        .context("DSP receiver mailbox was not drained")?;
        Ok(())
    }

    fn finish_pending_idle(
        &mut self,
        job: &TaskJob,
        idle_frame: u32,
        receiver: ReceiverMailbox,
        switches: u32,
        irq: (u32, u32, u32, u32),
    ) -> Result<()> {
        self.until(SCHEDULE)?;
        ensure!(
            self.regs.read(false, 4)? == job.record + 16
                && self.regs.read(true, 4)? == job.sender + 16
                && word(&self.memory, ACTIVE)? == job.sender
                && word(&self.memory, tasks::READY)? == job.idle_ready
                && word(&self.memory, job.record + 20)? == 2,
            "DSP pending task did not return to idle"
        );
        self.restore_task(job.record, job.sender, idle_frame)?;
        self.until(0x1181_bcb8)?;
        let mut blocked = self.blocked_tasks(None)?;
        blocked.retain(|&index| index != job.index);
        blocked.push(job.index);
        ensure!(
            word(&self.memory, super::super::LOCK)? == 0
                && dispatch::suspended(self, job.index, &blocked)? == job.mailbox + 0x38,
            "DSP pending task did not suspend cleanly"
        );
        if switches > 0 {
            let mut receiver_blocked = blocked.clone();
            receiver_blocked.retain(|&index| index != receiver.index);
            receiver_blocked.push(receiver.index);
            ensure!(
                dispatch::suspended(self, receiver.index, &receiver_blocked)?
                    == receiver.mailbox + 0x38,
                "DSP receiver did not remain suspended"
            );
            self.check_mailbox_drained(
                receiver.mailbox,
                receiver.max_slots,
                receiver.free_next,
                receiver.free_tail,
                receiver.free_head,
            )
            .context("DSP receiver mailbox changed after the pending task")?;
        }
        ensure!(
            (self.regs.ier, self.regs.itsr, self.regs.irp, self.regs.tsr) == irq,
            "DSP pending task changed the interrupt state"
        );
        Ok(())
    }

    // The scheduler at the interrupt exit selects the ready pending task.
    // Run it through the mailbox receive and its handler, then restore
    // the interrupted idle frame through the same scheduler. A damaged
    // PFCS can let the receiver run and block before the pending task waits.
    pub(in crate::dsp::reset::engine::interrupt) fn finish_pending_task(&mut self) -> Result<()> {
        let job = self.pending_task()?.context("missing pending DSP task")?;
        let (sender, idle_ready) = self.interrupted_task()?;
        ensure!(
            sender == job.sender && idle_ready == job.idle_ready,
            "DSP pending task sender changed"
        );
        let receiver = self.receiver_mailbox()?;
        let expected_ready = idle_ready
            | 1_u32
                .checked_shl(job.priority)
                .context("DSP pending task priority overflow")?;
        let blocked = self.blocked_tasks(None)?;
        tasks::check_queues(&self.memory, &self.progress.tasks, &blocked)?;
        let active_queue = tasks::HEADS;
        ensure!(
            word(&self.memory, tasks::READY)? == expected_ready
                && word(&self.memory, ACTIVE)? == sender
                && word(&self.memory, ACTIVE + 4)? == active_queue
                && word(&self.memory, active_queue)? == sender
                && word_at(&self.memory, active_queue, 4)? == sender,
            "unexpected DSP pending task ready mask or active task"
        );
        let irq = (self.regs.ier, self.regs.itsr, self.regs.irp, self.regs.tsr);
        self.until(SCHEDULE)?;
        ensure!(
            self.regs.read(false, 4)? == sender + 16
                && self.regs.read(true, 4)? == job.record + 16
                && word(&self.memory, job.record + 16)? == job.frame,
            "DSP scheduler did not select the pending task"
        );
        let changes = self.memory.changes.len();
        self.restore_task(sender, job.record, job.frame)?;
        let idle_frame = word(&self.memory, sender + 16)?;
        let mut switches = 0_u32;
        loop {
            self.until(RECEIVE)?;
            let index = self.pending_receive()?;
            let (save_to, mailbox) = self.wait_call(index)?;
            if index == job.index {
                self.check_pending_wait(&job, mailbox)?;
                break;
            }
            ensure!(
                switches < MAX_INTERVENING,
                "too many intervening DSP task switches"
            );
            self.run_intervening_task(&job, index, save_to, mailbox, expected_ready, receiver)?;
            switches += 1;
        }
        ensure!(
            word(&self.memory, super::super::LOCK)? == 0
                && word(&self.memory, super::super::LOCK + 8)? == 0,
            "DSP pending task waited while holding the scheduler lock"
        );
        self.check_pending_mailbox_drained(&job)?;
        self.check_pending_message_copy(&job)?;
        if job.kind == PendingKind::Aprs {
            self.check_aprs_ring(&job, changes)?;
        }
        self.finish_pending_idle(&job, idle_frame, receiver, switches, irq)
    }
}

#[cfg(test)]
mod tests;
