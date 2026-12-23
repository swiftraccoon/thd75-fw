// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Menu 301 recording control: validate the receiver mailbox and the
//! alternating DDR descriptor, then check every write the guest makes.

use super::super::{Cpu, word};
use crate::dsp::reset::engine::post::check_notification;
use crate::dsp::reset::memory::{Memory, RECORDING_BUFFER_BYTES, RECORDING_BYTES, RECORDING_DDR};
use anyhow::{Context as _, Result, ensure};

const MAILBOX: u32 = 0x1183_a200;
const WIDTH: u32 = 24;
const NODE_SIZE: u32 = WIDTH + 8;
const FRAMES: u32 = 2000;
const FRAME_BYTES: u32 = 16;
const SLOTS: u32 = MAILBOX + 0x10;
const POOL: u32 = MAILBOX + 0x14;
const FILLED: u32 = MAILBOX + 0x18;
const FREE: u32 = MAILBOX + 0x20;
const MODE: u32 = MAILBOX + 0x30;
const PENDING: u32 = MAILBOX + 0x34;
const WAIT: u32 = MAILBOX + 0x38;
const COUNT: u32 = MAILBOX + 0x4c;
const LOCK: u32 = 0x1183_a6d4;
const READY: u32 = 0x1183_a6d8;
const SWITCH: u32 = 0x1183_a6dc;
const TASK: u32 = 0x1183_a4d0;
const HEADS: u32 = 0x1183_a650;
const BUILDER: u32 = 0x8000_6360;
const STACK_RETURN: u32 = 0x1182_3aa8;
const ACTIVE: u32 = 0x1183_391c;
const FLAG: u32 = 0x1183_391d;
const DESTINATION: u32 = 0x1183_3920;
const REMAINING: u32 = 0x1183_3924;
const SELECTOR: u32 = 0x1183_3926;

#[derive(Clone, Copy, Debug)]
struct Descriptor {
    destination: u32,
    remaining: u16,
    selector: u8,
}

impl Descriptor {
    fn capture(memory: &Memory) -> Result<Self> {
        Ok(Self {
            destination: word(memory, DESTINATION)?,
            remaining: u16::try_from(memory.load(REMAINING, 2)?)?,
            selector: u8::try_from(memory.load(SELECTOR, 1)?)?,
        })
    }

    fn validate(self) -> Result<()> {
        ensure!(self.selector <= 1, "invalid DSP recording selector");
        ensure!(
            self.remaining >= 1 && u32::from(self.remaining) <= FRAMES,
            "invalid DSP recording remaining count"
        );
        let offset = u32::from(self.selector)
            .checked_mul(RECORDING_BUFFER_BYTES)
            .and_then(|base| {
                (FRAMES - u32::from(self.remaining))
                    .checked_mul(FRAME_BYTES)
                    .and_then(|used| base.checked_add(used))
            })
            .context("DSP recording destination overflow")?;
        let expected = RECORDING_DDR
            .checked_add(offset)
            .context("DSP recording destination overflow")?;
        ensure!(
            self.destination == expected,
            "unexpected DSP recording destination {:#010x}",
            self.destination
        );
        ensure!(
            self.destination
                .checked_add(FRAME_BYTES)
                .is_some_and(|end| end <= RECORDING_DDR + RECORDING_BYTES),
            "DSP recording destination outside buffer"
        );
        Ok(())
    }
}

// Only the fields compared after a posting control call are captured.
// The transient list heads, links and task state are read once while
// validating the mailbox immediately before the guest runs.
#[derive(Clone, Copy, Debug)]
struct Mailbox {
    max_slots: u32,
    slots: u32,
    count: u16,
    pending: u16,
    mode: u32,
    ready: u32,
    switch: u16,
    priority: u32,
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    waiting: bool,
    node: u32,
    node_next: u32,
    filled_tail: u32,
    queue: u32,
    waiter: u32,
}

impl Mailbox {
    fn capture(memory: &Memory) -> Result<Self> {
        Ok(Self {
            max_slots: word(memory, MAILBOX + 8)?,
            slots: word(memory, SLOTS)?,
            count: u16::try_from(memory.load(COUNT, 2)?)?,
            pending: u16::try_from(memory.load(PENDING, 2)?)?,
            mode: word(memory, MODE)?,
            ready: word(memory, READY)?,
            switch: u16::try_from(memory.load(SWITCH, 2)?)?,
            priority: word(memory, TASK + 8)?,
        })
    }

    fn validate(&self, memory: &Memory) -> Result<Plan> {
        let queue = self.validate_mailbox(memory)?;
        self.validate_task(memory, queue)?;
        let (waiting, waiter) = Self::validate_waiter(memory, queue)?;
        let (free_count, filled_count, filled_tail, node) = self.validate_lists(memory)?;
        ensure!(
            node != FREE && node != FILLED,
            "invalid DSP mailbox free head"
        );
        ensure!(
            word(memory, add(node, 4, "mailbox node")?)? == FREE,
            "DSP mailbox free head is not linked to the sentinel"
        );
        ensure!(
            !list_contains(memory, self.max_slots, FILLED, node)?,
            "DSP mailbox node already filled"
        );
        let node_next = word(memory, node)?;
        ensure!(
            free_count == self.slots && free_count + filled_count == self.max_slots,
            "DSP mailbox pool nodes not accounted for"
        );
        Ok(Plan {
            waiting,
            node,
            node_next,
            filled_tail,
            queue,
            waiter,
        })
    }

    fn validate_mailbox(&self, memory: &Memory) -> Result<u32> {
        let width = word(memory, MAILBOX + 4)?;
        ensure!(width == WIDTH, "unexpected DSP mailbox width");
        ensure!(self.max_slots > 0, "empty DSP mailbox pool");
        let node_size = width.checked_add(8).context("DSP mailbox node overflow")?;
        ensure!(node_size == NODE_SIZE, "unexpected DSP mailbox node size");
        let pool = word(memory, POOL)?;
        let pool_end = pool
            .checked_add(
                self.max_slots
                    .checked_mul(node_size)
                    .context("DSP mailbox pool overflow")?,
            )
            .context("DSP mailbox pool overflow")?;
        ensure!(
            pool >= 0x1180_0000 && pool_end <= 0x1184_0000 && pool.is_multiple_of(4),
            "invalid DSP mailbox pool"
        );
        ensure!(
            self.slots > 0 && self.slots <= self.max_slots,
            "invalid DSP mailbox slot count"
        );
        ensure!(
            self.count > 0 && u32::from(self.count) == self.slots,
            "invalid DSP recording count"
        );
        ensure!(
            memory.load(LOCK, 2)? == 1,
            "DSP recording control without scheduling lock"
        );
        ensure!(self.mode & !1 == 0, "unexpected DSP recording mode");
        ensure!(
            TASK.is_multiple_of(4) && (0x1180_0000..0x1184_0000).contains(&TASK),
            "invalid DSP receiver task"
        );
        ensure!(
            self.priority < 16 && word(memory, TASK + 12)? == 1 << self.priority,
            "invalid DSP receiver task priority"
        );
        let queue = HEADS
            .checked_add(self.priority.checked_mul(8).context("DSP queue overflow")?)
            .context("DSP queue overflow")?;
        ensure!(
            word(memory, TASK + 64)? == queue,
            "DSP receiver task queue mismatch"
        );
        Ok(queue)
    }

    fn validate_task(&self, memory: &Memory, queue: u32) -> Result<()> {
        let waiting = word(memory, WAIT)? != WAIT;
        let task_state = word(memory, TASK + 20)?;
        if waiting {
            ensure!(
                task_state == 2
                    && self.ready & 1 != 0
                    && self.ready & (1 << self.priority) == 0
                    && self.switch == 0,
                "invalid DSP blocked receiver state"
            );
            ensure!(
                word(memory, queue)? == queue && word(memory, queue + 4)? == queue,
                "DSP receiver ready queue not empty"
            );
        } else {
            ensure!(
                task_state == 1
                    && self.ready & 1 != 0
                    && self.ready & (1 << self.priority) != 0
                    && self.switch == 1,
                "invalid DSP ready receiver state"
            );
            ensure!(
                word(memory, queue)? == TASK
                    && word(memory, queue + 4)? == TASK
                    && word(memory, TASK)? == queue
                    && word(memory, TASK + 4)? == queue,
                "invalid DSP receiver ready queue"
            );
        }
        Ok(())
    }

    fn validate_waiter(memory: &Memory, queue: u32) -> Result<(bool, u32)> {
        let wait_next = word(memory, WAIT)?;
        let wait_prev = word(memory, WAIT + 4)?;
        let task_waiter = word(memory, TASK + 24)?;
        let waiting = wait_next != WAIT;
        let waiter = if waiting {
            ensure!(
                wait_prev == wait_next && task_waiter == wait_next,
                "DSP mailbox wait queue must have one waiter"
            );
            wait_next
        } else {
            ensure!(wait_prev == WAIT, "DSP mailbox wait queue mismatch");
            task_waiter
        };
        ensure!(
            waiter.is_multiple_of(4) && (0x1180_0000..0x1184_0000).contains(&waiter),
            "invalid DSP mailbox waiter"
        );
        ensure!(
            word(memory, add(waiter, 8, "mailbox waiter")?)? == TASK,
            "DSP mailbox waiter task mismatch"
        );
        let waiter_state = word(memory, add(waiter, 16, "mailbox waiter")?)?;
        ensure!(
            word(memory, waiter)? == WAIT
                && word(memory, add(waiter, 4, "mailbox waiter")?)? == WAIT,
            "invalid DSP mailbox waiter links"
        );
        if waiting {
            ensure!(waiter_state == 3, "invalid DSP blocked mailbox waiter");
        } else {
            ensure!(
                waiter_state == 1 && word(memory, queue)? == TASK,
                "invalid DSP ready mailbox waiter"
            );
        }
        Ok((waiting, waiter))
    }

    fn validate_lists(&self, memory: &Memory) -> Result<(u32, u32, u32, u32)> {
        let pool = word(memory, POOL)?;
        let free_next = word(memory, FREE)?;
        let (free_count, _) = walk_list(memory, pool, self.max_slots, FREE)?;
        ensure!(
            free_count == self.slots,
            "DSP mailbox free list count or tail mismatch"
        );
        let (filled_count, filled_tail) = walk_list(memory, pool, self.max_slots, FILLED)?;
        let mut node = word(memory, FILLED)?;
        while node != FILLED {
            ensure!(
                !list_contains(memory, self.max_slots, FREE, node)?,
                "DSP mailbox node in both lists"
            );
            node = word(memory, node)?;
        }
        Ok((free_count, filled_count, filled_tail, free_next))
    }
}

fn add(address: u32, offset: u32, label: &'static str) -> Result<u32> {
    address
        .checked_add(offset)
        .with_context(|| format!("DSP {label} overflow"))
}

fn stack_address(sp: u32, offset: i32) -> Result<u32> {
    let address = sp
        .checked_add_signed(offset)
        .context("DSP recording stack underflow")?;
    ensure!(
        (0x1180_0000..0x1184_0000).contains(&address),
        "DSP recording stack outside L2 at {address:#010x}"
    );
    Ok(address)
}

fn node_in_pool(pool: u32, max_slots: u32, node: u32) -> Result<()> {
    let offset = node
        .checked_sub(pool)
        .context("DSP mailbox node below pool")?;
    ensure!(
        node.is_multiple_of(4)
            && offset.is_multiple_of(NODE_SIZE)
            && offset / NODE_SIZE < max_slots,
        "invalid DSP mailbox node {node:#010x}"
    );
    Ok(())
}

fn walk_list(memory: &Memory, pool: u32, max_slots: u32, sentinel: u32) -> Result<(u32, u32)> {
    let mut count = 0_u32;
    let mut prev = sentinel;
    let mut node = word(memory, sentinel)?;
    while node != sentinel {
        ensure!(count < max_slots, "DSP mailbox list cycle");
        node_in_pool(pool, max_slots, node)?;
        ensure!(
            word(memory, add(node, 4, "mailbox node")?)? == prev,
            "broken DSP mailbox link at {node:#010x}"
        );
        prev = node;
        node = word(memory, node)?;
        count += 1;
    }
    ensure!(
        word(memory, add(sentinel, 4, "mailbox list")?)? == prev,
        "DSP mailbox list tail mismatch"
    );
    Ok((count, prev))
}

fn list_contains(memory: &Memory, max_slots: u32, sentinel: u32, target: u32) -> Result<bool> {
    let mut count = 0_u32;
    let mut node = word(memory, sentinel)?;
    while node != sentinel {
        ensure!(count < max_slots, "DSP mailbox list cycle");
        if node == target {
            return Ok(true);
        }
        node = word(memory, node)?;
        count += 1;
    }
    Ok(false)
}

struct RecordingTrace<'a, I> {
    changes: &'a mut I,
    index: usize,
}

impl<'a, I: Iterator<Item = (u32, u8)>> RecordingTrace<'a, I> {
    const fn new(changes: &'a mut I) -> Self {
        Self { changes, index: 0 }
    }

    fn expect(&mut self, address: u32, width: usize, value: u64) -> Result<()> {
        ensure!(
            matches!(width, 1 | 2 | 4 | 8) && (width == 8 || value < (1_u64 << (8 * width))),
            "invalid DSP recording write {value:#x}/{width}"
        );
        let expected = (address..).zip(value.to_le_bytes().into_iter().take(width));
        ensure!(
            self.changes.by_ref().take(width).eq(expected),
            "unexpected DSP recording write {} at {address:#010x}",
            self.index
        );
        self.index += 1;
        Ok(())
    }

    fn byte(&mut self, address: u32, value: u8) -> Result<()> {
        self.expect(address, 1, u64::from(value))
    }

    fn half(&mut self, address: u32, value: u16) -> Result<()> {
        self.expect(address, 2, u64::from(value))
    }

    fn word(&mut self, address: u32, value: u32) -> Result<()> {
        self.expect(address, 4, u64::from(value))
    }

    fn u64(&mut self, address: u32, value: u64) -> Result<()> {
        self.expect(address, 8, value)
    }

    fn store_halfword(&mut self, address: u32) -> Result<()> {
        let low = self.changes.next().context("missing DSP recording store")?;
        let high = self.changes.next().context("missing DSP recording store")?;
        ensure!(
            low.0 == address && high.0 == address + 1,
            "unexpected DSP recording store at {:#010x}",
            low.0
        );
        self.index += 2;
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        ensure!(self.changes.next().is_none(), "extra DSP recording write");
        Ok(())
    }
}

fn expect_notification(
    trace: &mut RecordingTrace<'_, impl Iterator<Item = (u32, u8)>>,
    sp: u32,
    payload: [u8; 2],
) -> Result<()> {
    let [first, second] = payload;
    trace.word(sp, 0x1180_8dd0)?;
    trace.byte(stack_address(sp, -8)?, first)?;
    trace.byte(stack_address(sp, -7)?, second)?;
    trace.word(stack_address(sp, -0x10)?, 0)?;
    trace.word(stack_address(sp, -0x10)?, 0x1182_8274)?;
    trace.u64(stack_address(sp, -0x20)?, 0)?;
    trace.u64(stack_address(sp, -0x18)?, 0)?;
    trace.word(stack_address(sp, -0x24)?, 0x8000_6360)?;
    trace.byte(stack_address(sp, -0x1f)?, second)?;
    trace.byte(stack_address(sp, -0x20)?, first)?;
    trace.word(stack_address(sp, -0x28)?, 0x8000_5220)?;
    trace.word(stack_address(sp, -0x44)?, 0)?;
    trace.word(stack_address(sp, -0x40)?, 0x8000_6360)?;
    let payload_word = u64::from(first) | (u64::from(second) << 8);
    trace.u64(stack_address(sp, -0x3c)?, payload_word)?;
    trace.u64(stack_address(sp, -0x34)?, 0)?;
    trace.word(stack_address(sp, -0x48)?, 0x1183_35a8)?;
    trace.word(stack_address(sp, -0x50)?, 1)?;
    trace.u64(stack_address(sp, -0x58)?, 0x1182_d3a8_0000_0000)?;
    trace.word(stack_address(sp, -0x60)?, 0x8000_528c)?;
    trace.word(stack_address(sp, -0x68)?, 0x1182_2742)?;
    trace.word(stack_address(sp, -0x98)?, 0)?;
    trace.word(stack_address(sp, -0x94)?, 3)?;
    Ok(())
}

fn expect_mailbox(
    trace: &mut RecordingTrace<'_, impl Iterator<Item = (u32, u8)>>,
    mailbox: &Mailbox,
    plan: &Plan,
    sp: u32,
    payload: [u8; 2],
) -> Result<()> {
    let [first, second] = payload;
    trace.half(COUNT, mailbox.count - 1)?;
    trace.word(FREE, plan.node_next)?;
    trace.word(add(plan.node_next, 4, "mailbox node")?, FREE)?;
    trace.word(SLOTS, mailbox.slots - 1)?;
    trace.u64(add(plan.node, 8, "mailbox node")?, u64::from(BUILDER) << 32)?;
    trace.u64(
        add(plan.node, 16, "mailbox node")?,
        u64::from(first) | (u64::from(second) << 8),
    )?;
    trace.u64(add(plan.node, 24, "mailbox node")?, 0)?;
    trace.word(plan.node, FILLED)?;
    trace.word(add(plan.node, 4, "mailbox node")?, plan.filled_tail)?;
    trace.word(plan.filled_tail, plan.node)?;
    trace.word(FILLED + 4, plan.node)?;
    trace.word(stack_address(sp, -0x68)?, 0x1182_27ce)?;
    Ok(())
}

fn expect_scheduler(
    trace: &mut RecordingTrace<'_, impl Iterator<Item = (u32, u8)>>,
    mailbox: &Mailbox,
    plan: &Plan,
    sp: u32,
) -> Result<()> {
    if plan.waiting {
        trace.half(LOCK, 1)?;
        trace.word(WAIT, WAIT)?;
        trace.word(WAIT + 4, WAIT)?;
        trace.word(add(plan.waiter, 16, "mailbox waiter")?, 1)?;
        trace.word(TASK, plan.queue)?;
        trace.word(TASK + 4, plan.queue)?;
        trace.word(plan.queue, TASK)?;
        trace.word(plan.queue + 4, TASK)?;
        trace.word(READY, mailbox.ready | (1 << mailbox.priority))?;
        trace.word(TASK + 20, 1)?;
        trace.half(SWITCH, 1)?;
        trace.word(stack_address(sp, -0x70)?, plan.node)?;
        trace.word(stack_address(sp, -0x74)?, STACK_RETURN)?;
    } else {
        let pending = if mailbox.mode & 1 == 0 {
            mailbox
                .pending
                .checked_add(1)
                .context("DSP recording pending overflow")?
        } else {
            1
        };
        trace.half(PENDING, pending)?;
    }
    Ok(())
}

fn expect_loop(
    trace: &mut RecordingTrace<'_, impl Iterator<Item = (u32, u8)>>,
    start: u32,
) -> Result<()> {
    for i in 0..8_u32 {
        let pointer = start
            .checked_add(2 * (i + 1))
            .context("DSP recording pointer overflow")?;
        trace.word(DESTINATION, pointer)?;
        let destination = start
            .checked_add(2 * i)
            .context("DSP recording destination overflow")?;
        trace.store_halfword(destination)?;
    }
    Ok(())
}

impl Cpu {
    pub(in crate::dsp::reset::engine::interrupt) fn call_1d120(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1181_d120 && self.regs.read(true, 3)? == 0x1180_8dd0,
            "invalid DSP control call"
        );
        let sp = self.regs.read(true, 15)?;
        let flag = self.memory.load(FLAG, 1)?;
        let active = u8::try_from(self.memory.load(ACTIVE, 1)?)?;
        let recording = if flag != 0 || active != 0 {
            let descriptor = Descriptor::capture(&self.memory)?;
            let posting = (active == 0 && flag != 0)
                || (matches!(active, 1 | 3) && descriptor.remaining == 1);
            let mailbox = if posting {
                let mailbox = Mailbox::capture(&self.memory)?;
                let plan = mailbox.validate(&self.memory)?;
                Some((mailbox, plan))
            } else {
                None
            };
            Some((descriptor, mailbox))
        } else {
            None
        };
        let changes = self.memory.changes.len();
        self.until(0x1180_8dd0)?;
        self.check_loop_entry()?;
        let sp_ok = self.regs.read(true, 15)? == sp;
        match self.regs.read(false, 4)? {
            255 => {
                if flag == 0 && active == 0 {
                    ensure!(
                        sp_ok
                            && self
                                .memory
                                .changes
                                .iter()
                                .skip(changes)
                                .copied()
                                .eq((sp..).zip(0x1180_8dd0u32.to_le_bytes())),
                        "unexpected DSP control message"
                    );
                } else {
                    ensure!(sp_ok, "unexpected DSP recording stack");
                    let (descriptor, _) = recording.context("missing DSP recording state")?;
                    self.check_recording_frame(sp, changes, descriptor, flag != 0, active)?;
                }
            }
            1 => {
                ensure!(sp_ok, "unexpected DSP recording control state");
                let (descriptor, mailbox) = recording.context("missing DSP recording state")?;
                let (mailbox, plan) = mailbox.context("missing DSP recording state")?;
                if flag != 0 {
                    self.check_recording_start(sp, changes, &mailbox, &plan)?;
                } else {
                    self.check_recording_boundary(
                        sp, changes, &mailbox, &plan, descriptor, active,
                    )?;
                }
                self.check_recording_after(&mailbox, &plan)?;
            }
            _ => anyhow::bail!("unexpected DSP control message"),
        }
        Ok(())
    }

    // Menu 301 recording posts a control message and moves one receiver
    // mailbox node from the free list to the filled list. The guest
    // builds nested stack frames around the call, so validate every
    // byte write and the resulting scheduler links.
    fn check_recording_start(
        &self,
        sp: u32,
        changes: usize,
        mailbox: &Mailbox,
        plan: &Plan,
    ) -> Result<()> {
        ensure!(
            sp.is_multiple_of(8) && (0x1180_0000..0x1184_0000).contains(&sp),
            "invalid DSP recording stack pointer"
        );
        let mut actual = self.memory.changes.iter().skip(changes).copied();
        let mut trace = RecordingTrace::new(&mut actual);
        let mut payload = [0_u8; 16];
        *payload.first_mut().context("short DSP recording payload")? = 1;
        check_notification(BUILDER, &payload)?;
        trace.word(sp, 0x1180_8dd0)?;
        trace.half(REMAINING, 0x07d0)?;
        trace.byte(FLAG, 0)?;
        trace.word(DESTINATION, RECORDING_DDR)?;
        trace.byte(ACTIVE, 1)?;
        trace.byte(SELECTOR, 0)?;
        expect_notification(&mut trace, sp, [1, 0])?;
        expect_mailbox(&mut trace, mailbox, plan, sp, [1, 0])?;
        expect_scheduler(&mut trace, mailbox, plan, sp)?;
        trace.finish()?;
        ensure!(
            self.memory.load(ACTIVE, 1)? == 1
                && self.memory.load(FLAG, 1)? == 0
                && word(&self.memory, DESTINATION)? == RECORDING_DDR
                && self.memory.load(REMAINING, 2)? == 0x07d0
                && self.memory.load(SELECTOR, 1)? == 0,
            "unexpected DSP recording control state"
        );
        Ok(())
    }

    fn check_recording_boundary(
        &self,
        sp: u32,
        changes: usize,
        mailbox: &Mailbox,
        plan: &Plan,
        descriptor: Descriptor,
        active: u8,
    ) -> Result<()> {
        ensure!(
            sp.is_multiple_of(8) && (0x1180_0000..0x1184_0000).contains(&sp),
            "invalid DSP recording stack pointer"
        );
        descriptor.validate()?;
        ensure!(
            descriptor.remaining == 1,
            "unexpected DSP recording buffer state"
        );
        let next = 1 - descriptor.selector;
        let mut actual = self.memory.changes.iter().skip(changes).copied();
        let mut trace = RecordingTrace::new(&mut actual);
        trace.word(sp, 0x1180_8dd0)?;
        expect_loop(&mut trace, descriptor.destination)?;
        trace.half(REMAINING, 0x07d0)?;
        trace.byte(SELECTOR, next)?;
        if next == 0 {
            trace.word(DESTINATION, RECORDING_DDR)?;
        }
        let (payload_first, expected_active): (u8, u8) = match active {
            1 => (2, 1),
            3 => {
                trace.byte(ACTIVE, 0)?;
                (0, 0)
            }
            _ => anyhow::bail!("unexpected DSP recording active state {active}"),
        };
        let mut payload = [0_u8; 16];
        *payload.first_mut().context("short DSP recording payload")? = payload_first;
        *payload.get_mut(1).context("short DSP recording payload")? = next;
        check_notification(BUILDER, &payload)?;
        expect_notification(&mut trace, sp, [payload_first, next])?;
        expect_mailbox(&mut trace, mailbox, plan, sp, [payload_first, next])?;
        expect_scheduler(&mut trace, mailbox, plan, sp)?;
        trace.finish()?;
        let expected_destination = RECORDING_DDR
            .checked_add(u32::from(next) * RECORDING_BUFFER_BYTES)
            .context("DSP recording destination overflow")?;
        ensure!(
            self.memory.load(ACTIVE, 1)? == u64::from(expected_active)
                && self.memory.load(FLAG, 1)? == 0
                && word(&self.memory, DESTINATION)? == expected_destination
                && self.memory.load(REMAINING, 2)? == 0x07d0
                && self.memory.load(SELECTOR, 1)? == u64::from(next),
            "unexpected DSP recording control state"
        );
        Ok(())
    }

    fn check_recording_frame(
        &self,
        sp: u32,
        changes: usize,
        descriptor: Descriptor,
        stop: bool,
        active: u8,
    ) -> Result<()> {
        descriptor.validate()?;
        ensure!(
            stop || descriptor.remaining > 1,
            "unexpected DSP recording frame state"
        );
        let mut actual = self.memory.changes.iter().skip(changes).copied();
        let mut trace = RecordingTrace::new(&mut actual);
        trace.word(sp, 0x1180_8dd0)?;
        expect_loop(&mut trace, descriptor.destination)?;
        let remaining = descriptor.remaining - 1;
        trace.half(REMAINING, remaining)?;
        if stop {
            trace.byte(ACTIVE, 3)?;
            trace.byte(FLAG, 0)?;
        }
        trace.finish()?;
        let expected_destination = descriptor
            .destination
            .checked_add(FRAME_BYTES)
            .context("DSP recording destination overflow")?;
        ensure!(
            word(&self.memory, DESTINATION)? == expected_destination
                && self.memory.load(REMAINING, 2)? == u64::from(remaining)
                && self.memory.load(ACTIVE, 1)? == u64::from(if stop { 3 } else { active })
                && self.memory.load(FLAG, 1)? == 0
                && self.memory.load(SELECTOR, 1)? == u64::from(descriptor.selector),
            "unexpected DSP recording frame state"
        );
        Ok(())
    }

    fn check_recording_after(&self, mailbox: &Mailbox, plan: &Plan) -> Result<()> {
        let memory = &self.memory;
        ensure!(
            word(memory, SLOTS)? == mailbox.slots - 1
                && u16::try_from(memory.load(COUNT, 2)?)? == mailbox.count - 1,
            "DSP recording counts not decremented"
        );
        ensure!(
            word(memory, FREE)? == plan.node_next
                && word(memory, add(plan.node_next, 4, "mailbox node")?)? == FREE,
            "DSP recording free head mismatch"
        );
        let pool = word(memory, POOL)?;
        let (free_count, _) = walk_list(memory, pool, mailbox.max_slots, FREE)?;
        ensure!(
            free_count == mailbox.slots - 1,
            "DSP recording free list count mismatch"
        );
        let (filled_count, filled_tail) = walk_list(memory, pool, mailbox.max_slots, FILLED)?;
        ensure!(
            filled_count == mailbox.max_slots - mailbox.slots + 1
                && filled_tail == plan.node
                && word(memory, plan.node)? == FILLED
                && word(memory, add(plan.node, 4, "mailbox node")?)? == plan.filled_tail
                && !list_contains(memory, mailbox.max_slots, FREE, plan.node)?,
            "DSP recording filled list mismatch"
        );
        if plan.waiting {
            ensure!(
                word(memory, WAIT)? == WAIT
                    && word(memory, WAIT + 4)? == WAIT
                    && word(memory, add(plan.waiter, 16, "mailbox waiter")?)? == 1
                    && word(memory, TASK + 20)? == 1
                    && word(memory, TASK)? == plan.queue
                    && word(memory, TASK + 4)? == plan.queue
                    && word(memory, plan.queue)? == TASK
                    && word(memory, plan.queue + 4)? == TASK
                    && word(memory, READY)? == mailbox.ready | (1 << mailbox.priority)
                    && memory.load(LOCK, 2)? == 1
                    && memory.load(SWITCH, 2)? == 1
                    && u16::try_from(memory.load(PENDING, 2)?)? == mailbox.pending,
                "DSP recording scheduler state mismatch"
            );
        } else {
            let pending = if mailbox.mode & 1 == 0 {
                mailbox
                    .pending
                    .checked_add(1)
                    .context("DSP recording pending overflow")?
            } else {
                1
            };
            ensure!(
                u16::try_from(memory.load(PENDING, 2)?)? == pending
                    && word(memory, WAIT)? == WAIT
                    && word(memory, WAIT + 4)? == WAIT
                    && word(memory, TASK + 20)? == 1
                    && word(memory, READY)? == mailbox.ready
                    && u16::try_from(memory.load(SWITCH, 2)?)? == mailbox.switch,
                "DSP recording ready scheduler state mismatch"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
