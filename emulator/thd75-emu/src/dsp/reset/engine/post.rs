// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Check RTOS mailbox delivery for the outgoing ring and the DDR worker.
//! Each has its own record size and interprets the message type locally.

use super::{Cpu, Memory, Registers, fetch, tasks};
use anyhow::{Context as _, Result, ensure};

const RING: u32 = 0x8000_9800;
pub(super) const ROWS: u32 = 8;
const RESUME: u32 = 0x1182_2a48;
const ACTIVE: u32 = 0x1183_a6e4;

// The DSP wraps both cursors after eight 20-byte rows. Only the
// cursor and address wrap. Packet sequence numbers keep increasing.
pub(super) const fn ring_index(sequence: u32) -> u32 {
    sequence % ROWS
}

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Post {
    pub(in crate::dsp) mailbox: u32,
    pub(in crate::dsp) record: u32,
    pub(in crate::dsp) node: u32,
    pub(in crate::dsp) receiver: usize,
    pub(in crate::dsp) ready: u32,
    pub(in crate::dsp) ring: u32,
    pub(in crate::dsp) builder: u32,
    pub(in crate::dsp) payload: [u8; 16],
    pub(in crate::dsp) count: u32,
}

// The ring cursor pair and queue depth are checked against the model's
// publication count before and after an intervening enqueue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RingState {
    written: u32,
    read: u32,
    count: u32,
    depth: usize,
    read_index: u32,
}

pub(super) fn word(memory: &Memory, address: u32) -> Result<u32> {
    Ok(u32::try_from(memory.load(address, 4)?)?)
}

// Both memcpy calls write the complete record. Existing zeros
// at a destination must not hide omitted stores or duplicate writes.
fn check_bytes(memory: &Memory, start: usize, address: u32, bytes: &[u8]) -> Result<()> {
    let writes = memory
        .changes
        .get(start..)
        .context("missing message stores")?;
    ensure!(
        writes
            .iter()
            .copied()
            .eq((address..).zip(bytes.iter().copied())),
        "incomplete DSP message stores at {address:#010x}"
    );
    Ok(())
}

// The receiver scatters the bytes of the four payload words. Check the
// entire row in address order so even missing writes of zeros are visible.
// `written` and `count` are the cursor values after the enqueue.
fn check_ring(
    stores: &[(u32, u8)],
    cursor: u32,
    message: &[u8; 24],
    written: u32,
    count: u32,
) -> Result<()> {
    ensure!(
        written < ROWS && (1..=ROWS).contains(&count),
        "unexpected DSP ring count"
    );
    let mut writes: [(u32, u8); 28] = stores
        .try_into()
        .context("expected 28 DSP ring byte writes")?;
    writes.sort_unstable();
    let counters = [(cursor, written), (cursor + 8, count)]
        .into_iter()
        .flat_map(|(addr, value)| (addr..).zip(value.to_le_bytes()));
    let slot = ring_index(written + ROWS - 1);
    let row = (RING + 20 * slot..).zip(message.iter().copied().skip(4));
    ensure!(
        writes.into_iter().eq(counters.chain(row)),
        "incorrect DSP ring entry or counters"
    );
    Ok(())
}

// Collect every cursor and ring byte write from the journal without
// allocating. More than the exact 28 expected bytes is corruption.
fn check_ring_stores(
    journal: &[(u32, u8)],
    cursor: u32,
    cursor_end: u32,
    ring_end: u32,
) -> Result<([(u32, u8); 28], usize)> {
    let mut stores = [(0_u32, 0_u8); 28];
    let mut len = 0usize;
    for &(address, byte) in journal {
        if (cursor..cursor_end).contains(&address) || (RING..ring_end).contains(&address) {
            let slot = stores.get_mut(len).context("extra DSP ring byte write")?;
            *slot = (address, byte);
            len += 1;
        }
    }
    Ok((stores, len))
}

// Validate the queue alignment before the enqueue and the cursor
// transition after it. Returns the cursor values to check against the
// journal, or `None` when no enqueue occurred.
fn check_enqueue_cursors(
    prior: RingState,
    after: RingState,
    stores: &[(u32, u8)],
) -> Result<Option<(u32, u32)>> {
    ensure!(
        prior.written < ROWS && prior.read < ROWS && prior.count <= ROWS,
        "unexpected DSP ring before enqueue"
    );
    ensure!(
        prior.depth == usize::try_from(prior.count)?,
        "DSP ring depth disagrees with the cursor"
    );
    ensure!(
        prior.read == ring_index(prior.read_index)
            && prior.written
                == ring_index(
                    prior
                        .read_index
                        .checked_add(prior.count)
                        .context("DSP ring sequence overflow")?,
                ),
        "DSP ring cursors disagree with the queue"
    );
    if stores.is_empty() {
        ensure!(
            after.written == prior.written
                && after.read == prior.read
                && after.count == prior.count,
            "missing DSP enqueue writes"
        );
        return Ok(None);
    }
    let count = prior
        .count
        .checked_add(1)
        .context("DSP ring count overflow")?;
    let written = ring_index(prior.written + 1);
    ensure!(
        count <= ROWS
            && after.written == written
            && after.read == prior.read
            && after.count == count,
        "unexpected DSP ring cursors after enqueue"
    );
    ensure!(
        after.written
            == ring_index(
                prior
                    .read_index
                    .checked_add(count)
                    .context("DSP ring sequence overflow")?,
            )
            && after.read == ring_index(prior.read_index),
        "DSP ring cursors disagree with the queue after enqueue"
    );
    Ok(Some((after.written, after.count)))
}

// Find the complete byte copy starting at `start` in the write journal.
// The guest's copy routine writes each byte in order, so a missed,
// duplicated or reordered byte is corruption even when the destination
// already held the same value.
fn copy_at(journal: &[(u32, u8)], start: u32, len: usize) -> Result<[u8; 24]> {
    ensure!(len <= 24, "DSP message copy too long");
    let end = start
        .checked_add(u32::try_from(len)?)
        .context("DSP message copy overflow")?;
    let mut bytes = [0; 24];
    let mut count = 0usize;
    for &(address, byte) in journal {
        if (start..end).contains(&address) {
            let offset = usize::try_from(address - start)?;
            ensure!(offset == count, "out-of-order DSP message copy");
            *bytes.get_mut(offset).context("DSP message copy overflow")? = byte;
            count += 1;
        }
    }
    ensure!(count == len, "missing DSP message copy");
    Ok(bytes)
}

// Find the 24-byte message copy into a receiver mailbox node. The node
// payload starts eight bytes into an aligned pool slot; every payload
// write must belong to one node and cover all 24 bytes in order.
fn pool_copy(journal: &[(u32, u8)], pool: u32, pool_end: u32, node_size: u32) -> Result<[u8; 24]> {
    let payload_len = node_size.checked_sub(8).context("short DSP mailbox node")?;
    ensure!(payload_len == 24, "unexpected DSP mailbox node size");
    let mut start = None;
    let mut bytes = [0; 24];
    let mut count = 0usize;
    for &(address, byte) in journal {
        if address < pool || address >= pool_end {
            continue;
        }
        let offset = address - pool;
        let node = offset / node_size;
        let within = offset % node_size;
        if within < 8 {
            continue;
        }
        let node_start = pool
            .checked_add(
                node.checked_mul(node_size)
                    .context("DSP mailbox pool overflow")?,
            )
            .context("DSP mailbox pool overflow")?;
        let payload_start = node_start
            .checked_add(8)
            .context("DSP mailbox pool overflow")?;
        let payload_end = payload_start
            .checked_add(payload_len)
            .context("DSP mailbox pool overflow")?;
        ensure!(payload_end <= pool_end, "DSP mailbox payload outside pool");
        let expected = *start.get_or_insert(payload_start);
        ensure!(
            payload_start == expected,
            "duplicate DSP mailbox message copy"
        );
        let index = usize::try_from(within - 8)?;
        ensure!(index == count, "out-of-order DSP mailbox message copy");
        *bytes.get_mut(index).context("DSP mailbox copy overflow")? = byte;
        count += 1;
    }
    ensure!(count == 24, "missing DSP mailbox message copy");
    Ok(bytes)
}

// The live receiver posts a status notification before the next service
// publishes it. Each builder has a fixed payload; the damaged PFCS
// status reports one byte with value 2.
pub(super) fn check_notification(builder: u32, payload: &[u8]) -> Result<()> {
    ensure!(
        payload.len() == 16,
        "unexpected DSP notification payload length {}",
        payload.len()
    );
    let expected = match builder {
        // A startup channel status reports receiver channel 0 or 1 and
        // its transition in the first two bytes. The live path also
        // receives the channel 2 reset notification, parsed separately
        // by interrupt::resume::live::Batch::notification.
        0x8000_5b60 => match payload.get(..2).and_then(|bytes| bytes.first_chunk::<2>()) {
            Some(&[channel @ (0 | 1), value @ 0..=3]) => {
                u128::from(channel) | (u128::from(value) << 8)
            }
            _ => anyhow::bail!("incorrect DSP channel status"),
        },
        // The two one-byte FM wrappers report both edges
        // of the tone and receive intervals (81 90 and 81 92).
        0x8000_5560 | 0x8000_6860 => match payload.first() {
            Some(&level @ (0 | 1)) => u128::from(level),
            _ => anyhow::bail!("incorrect DSP FM level"),
        },
        // A and B report tone transitions as 84 90 and 85 90.
        0x8000_6560 | 0x8000_66a0 => match payload.first() {
            Some(&level @ 0..=2) => u128::from(level),
            _ => anyhow::bail!("incorrect DSP tone level"),
        },
        0x8000_5be0 | 0x8000_5c20 => 3000,
        // The power edge, mode-specific posts (84/85 ad), DV frame sync
        // (84/85 ac) and valid PFCS status carry a zero payload. Keep the
        // exact builders so adjacent code cannot pass.
        0x8000_5b20 | 0x8000_5c60 | 0x8000_5ca0 | 0x8000_6020 | 0x8000_6060 | 0x8000_3d40
        | 0x8000_3dc0 => 0,
        // The DV mode 2 builders report a one-byte flag with zero padding.
        0x8000_60a0 | 0x8000_60e0 => match payload.first() {
            Some(&flag @ (0 | 1)) => u128::from(flag),
            _ => anyhow::bail!("incorrect DSP mode two flag"),
        },
        // The DV receive path reports a one-byte flag. Builder
        // 0x80003e40 selects group 4 (A) and 0x80003ec0 group 5 (B)
        // with command 0xaa.
        0x8000_3e40 | 0x8000_3ec0 => match payload.first() {
            Some(&flag @ (0 | 1)) => u128::from(flag),
            _ => anyhow::bail!("incorrect DSP DV flag"),
        },
        // The damaged PFCS status reports group 4 (A) or 5 (B)
        // command 0xaf with one byte set to 2.
        0x8000_5d60 | 0x8000_5da0 => match payload.first() {
            Some(&status @ 2) => u128::from(status),
            _ => anyhow::bail!("incorrect DSP PFCS status"),
        },
        // Menu 300 playback control reports the active flag and buffer
        // selector in the first two payload bytes. The guest emits
        // [1, 0] on start, [2, 0] or [2, 1] at a buffer boundary, and
        // [0, 0], [0, 1], [3, 0] or [3, 1] on stop.
        0x8000_6320 => match payload {
            [1, 0, rest @ ..] if rest.iter().all(|&byte| byte == 0) => 1,
            [first @ (0 | 2 | 3), next @ (0 | 1), rest @ ..]
                if rest.iter().all(|&byte| byte == 0) =>
            {
                u128::from(*first) | (u128::from(*next) << 8)
            }
            _ => anyhow::bail!("incorrect DSP playback control"),
        },
        // Menu 301 recording control reports the active flag in the
        // first byte of a two-byte payload. A full buffer reports the
        // next buffer selector in the second byte.
        0x8000_6360 => match payload {
            [1, 0, rest @ ..] if rest.iter().all(|&byte| byte == 0) => 1,
            [first @ (0 | 2), next @ (0 | 1), rest @ ..] if rest.iter().all(|&byte| byte == 0) => {
                u128::from(*first) | (u128::from(*next) << 8)
            }
            _ => anyhow::bail!("incorrect DSP recording control"),
        },
        // The native APRS receive report carries the 16-bit ring offset
        // and frame length in bytes 0..4 and zeros elsewhere.
        0x8000_6760 => match payload {
            [
                offset_lo,
                offset_hi,
                length_lo,
                length_hi,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            ] => {
                let offset = u16::from_le_bytes([*offset_lo, *offset_hi]);
                let length = u16::from_le_bytes([*length_lo, *length_hi]);
                ensure!(
                    length > 0 && u32::from(length) <= 0x1000 && u32::from(offset) < 0x1000,
                    "incorrect DSP APRS report length"
                );
                u128::from(offset) | (u128::from(length) << 16)
            }
            _ => anyhow::bail!("incorrect DSP APRS report"),
        },
        _ => anyhow::bail!("unexpected live DSP builder {builder:#010x} {payload:02x?}"),
    };
    ensure!(
        payload == expected.to_le_bytes(),
        "incorrect payload for DSP builder {builder:#010x} {payload:02x?}"
    );
    Ok(())
}

// Only the callee-saved registers and B3 belong to a suspended task's
// context. The saved PC and link must both point back into the scheduler.
fn check_frame(memory: &Memory, sp: u32, regs: &Registers) -> Result<()> {
    ensure!(
        word(memory, sp + 4)? == RESUME && word(memory, sp + 48)? == RESUME,
        "incorrect DSP resumption address"
    );
    for (offset, bank, first) in [
        (8, false, 10),
        (16, true, 10),
        (24, false, 12),
        (32, true, 12),
        (40, false, 14),
    ] {
        for i in 0..2 {
            ensure!(
                word(memory, sp + offset + i * 4)? == regs.read(bank, first + i)?,
                "DSP frame mismatch at SP {sp:#010x} offset {offset}"
            );
        }
    }
    Ok(())
}

struct Receiver {
    index: usize,
    task: u32,
    saved: u32,
    waiter: u32,
    priority: u32,
}

fn receiver(cpu: &Cpu, mailbox: u32) -> Result<Receiver> {
    let mut waiting = cpu.progress.handoffs.iter().filter_map(|handoff| {
        let wait = handoff.wait.as_ref()?;
        (wait.mailbox == mailbox).then_some((handoff.index, wait.saved))
    });
    let (index, saved) = waiting.next().context("no task waiting for DSP message")?;
    let task = cpu
        .progress
        .tasks
        .get(index)
        .context("unknown DSP receiver")?;
    let memory = &cpu.memory;
    let head = mailbox
        .checked_add(0x38)
        .context("DSP wait queue overflow")?;
    let waiter = word(memory, task.record + 24)?;
    ensure!(
        waiting.next().is_none()
            && word(memory, task.record + 16)? == saved
            && word(memory, task.record + 20)? == 2
            && waiter >= task.base
            && waiter
                .checked_add(20)
                .is_some_and(|end| end <= task.base + task.size)
            && word(memory, head)? == waiter
            && word(memory, head + 4)? == waiter
            && word(memory, waiter)? == head
            && word(memory, waiter + 4)? == head
            && word(memory, waiter + 8)? == task.record,
        "invalid DSP mailbox waiter"
    );
    Ok(Receiver {
        index,
        task: task.record,
        saved,
        waiter,
        priority: task.priority,
    })
}

impl Cpu {
    pub(super) fn copy_message(
        &mut self,
        from: u32,
        to: u32,
        message: &[u8],
        link: u32,
    ) -> Result<()> {
        self.until(0x1182_4ac0)?;
        ensure!(
            self.regs.read(true, 4)? == from
                && self.regs.read(false, 4)? == to
                && self.regs.read(false, 6)? == u32::try_from(message.len())?
                && self.regs.read(true, 3)? == link,
            "incorrect DSP message copy arguments"
        );
        let start = self.memory.changes.len();
        self.until(link)?;
        check_bytes(&self.memory, start, to, message)
    }

    // A mailbox wakeup restores a previously suspended task directly
    // into the scheduler. It does not execute the first-entry trampoline.
    fn resume_waiter(&mut self, sender: u32, mailbox: u32, rx: &Receiver) -> Result<u32> {
        let prior = word(&self.memory, tasks::READY)?;
        self.until(0x1182_7200)?;
        let head = mailbox + 0x38;
        ensure!(
            self.regs.read(false, 4)? == rx.task
                && word(&self.memory, rx.waiter + 16)? == 1
                && word(&self.memory, head)? == head
                && word(&self.memory, head + 4)? == head,
            "DSP waiter was not released"
        );
        self.until(0x1182_5d40)?;
        self.resume_post_receiver(sender, rx.index, prior, rx.saved)
    }

    // A task that exited is also absent from the ready queues. Keep
    // it separate from the saved, resumable mailbox wait records.
    pub(super) fn unavailable_except(&self, receiver: usize) -> Vec<usize> {
        self.progress
            .handoffs
            .iter()
            .filter_map(|h| (h.wait.is_some() && h.index != receiver).then_some(h.index))
            .chain(self.exited.iter().copied())
            .collect()
    }

    // The guest task state is authoritative once a concurrent post can
    // return a waiter to the ready queue before the receiver switches.
    // Exited tasks remain absent from the ready queues.
    pub(super) fn blocked_tasks(&self, receiver: Option<usize>) -> Result<Vec<usize>> {
        let mut blocked = Vec::new();
        for (index, task) in self.progress.tasks.iter().enumerate() {
            let state = word(&self.memory, task.record + 20)?;
            match state {
                1 => {}
                2 if receiver == Some(index) => {}
                2 => blocked.push(index),
                3 => ensure!(
                    self.exited.contains(&index),
                    "terminated DSP task {index} not recorded"
                ),
                _ => anyhow::bail!("invalid DSP task {index} state {state}"),
            }
        }
        for &index in &self.exited {
            let task = self
                .progress
                .tasks
                .get(index)
                .context("unknown exited DSP task")?;
            ensure!(
                word(&self.memory, task.record + 20)? == 3,
                "exited DSP task {index} not terminated"
            );
            ensure!(
                !blocked.contains(&index),
                "duplicate exited DSP task {index}"
            );
            blocked.push(index);
        }
        Ok(blocked)
    }

    // Immediate and deferred posts both resume the highest-priority
    // ready task. Its frame must still be the one saved when it blocked.
    pub(super) fn resume_post_receiver(
        &mut self,
        sender: u32,
        receiver: usize,
        prior: u32,
        frame: u32,
    ) -> Result<u32> {
        let rx = self
            .progress
            .tasks
            .get(receiver)
            .context("missing DSP receiver")?;
        let ready = word(&self.memory, tasks::READY)?;
        let queue = tasks::HEADS + rx.priority * 8;
        let others = self.blocked_tasks(Some(receiver))?;
        tasks::check_queues(&self.memory, &self.progress.tasks, &others)?;
        ensure!(
            ready == prior | (1 << rx.priority)
                && ready.checked_ilog2() == Some(rx.priority)
                && word(&self.memory, queue)? == rx.record
                && word(&self.memory, ACTIVE)? == rx.record
                && word(&self.memory, ACTIVE + 4)? == queue
                && word(&self.memory, rx.record + 20)? == 1,
            "invalid DSP post preemption"
        );
        self.restore_task(sender, rx.record, frame)?;
        Ok(ready)
    }

    // Both sides of a deferred handoff return into the scheduler through
    // saved frames. Check the outgoing frame before the stack can be reused.
    pub(super) fn restore_task(&mut self, sender: u32, incoming: u32, frame: u32) -> Result<()> {
        ensure!(
            self.regs.read(false, 4)? == sender + 16
                && self.regs.read(true, 4)? == incoming + 16
                && word(&self.memory, incoming + 16)? == frame,
            "invalid DSP context switch arguments"
        );
        let sp = self.regs.read(true, 15)?;
        let outgoing = self.regs;
        self.until(0x1182_5d80)?;
        let saved = word(&self.memory, sender + 16)?;
        ensure!(
            saved.checked_add(48) == Some(sp) && self.regs.read(true, 15)? == frame,
            "DSP post stack exchange failed"
        );
        check_frame(&self.memory, saved, &outgoing)?;
        self.until(0x1182_5da8)?;
        self.issue()?; // B B4
        self.issue()?; // restore A15 and B3
        self.issue()?; // NOP 4
        self.retire()?;
        ensure!(
            self.pc == RESUME
                && self.regs.read(true, 3)? == RESUME
                && frame.checked_add(48) == Some(self.regs.read(true, 15)?)
                && self.loads.is_empty()
                && self.branches.is_empty(),
            "DSP task did not resume"
        );
        check_frame(&self.memory, frame, &self.regs)
    }

    // Capture the guest ring cursors together with the model's queue
    // depth and absolute publication index before an intervening task
    // switch can modify the ring.
    pub(super) fn ring_state(&self) -> Result<RingState> {
        let dp = self.regs.read(true, 14)?;
        let cursor = dp.checked_add(0x44).context("bad DSP data pointer")?;
        Ok(RingState {
            written: word(&self.memory, cursor)?,
            read: word(&self.memory, cursor + 4)?,
            count: word(&self.memory, cursor + 8)?,
            depth: self.unconsumed.len(),
            read_index: self
                .writebacks
                .checked_sub(1)
                .context("missing DSP publication count")?,
        })
    }

    // Startup writes three entries with a single intervening dequeue.
    // The first two statuses each see an empty ring. The retune
    // statuses arrive together, so both have the same read index.
    pub(super) fn enqueue(&mut self, message: &[u8; 24], written: u32) -> Result<(u32, u32)> {
        self.until(0x1180_f920)?;
        let dp = self.regs.read(true, 14)?;
        let cursor = dp.checked_add(0x44).context("bad DSP data pointer")?;
        // The service request consumes the first row before the audio
        // notification is appended. Read and write cursors now differ.
        let pending = word(&self.memory, cursor + 8)?;
        ensure!(
            pending < ROWS
                && written >= pending
                && written < u32::MAX
                && self.unconsumed.len() == usize::try_from(pending)?,
            "unsupported DSP ring depth"
        );
        let consumed = ring_index(written - pending);
        ensure!(
            word(&self.memory, cursor)? == ring_index(written)
                && word(&self.memory, cursor + 4)? == consumed,
            "unexpected DSP ring before enqueue"
        );
        let start = self.memory.changes.len();
        self.until(0x1180_f46c)?;
        let ring = self.regs.read(true, 5)?;
        let writes = self
            .memory
            .changes
            .get(start..)
            .context("missing DSP ring writes")?;
        check_ring(
            writes,
            cursor,
            message,
            ring_index(written + 1),
            pending + 1,
        )?;
        ensure!(
            ring == RING + 20 * ring_index(written)
                && word(&self.memory, cursor)? == ring_index(written + 1)
                && word(&self.memory, cursor + 4)? == consumed
                && word(&self.memory, cursor + 8)? == pending + 1,
            "DSP ring address or cursors changed"
        );
        self.unconsumed
            .push_back(*message.last_chunk().context("short DSP row")?);
        Ok((ring, word(&self.memory, cursor + 8)?))
    }

    fn wrapped_message(&mut self, caller: u32) -> Result<([u8; 24], u32)> {
        ensure!(
            (0x1180_0100..0x1184_0000).contains(&caller),
            "bad DSP post stack"
        );
        let input = self.memory.changes.len();
        self.until(0x8000_4140)?;
        let source = self.regs.read(false, 4)?;
        ensure!(source == caller + 4, "invalid DSP payload source");
        let byte = u8::try_from(self.memory.load(source, 1)?)?;
        check_bytes(&self.memory, input, source, &[byte])?;
        let start = self.memory.changes.len();
        self.until(0x8000_5240)?;
        let builder = word(&self.memory, caller - 20)?;
        let _entry = fetch(&self.memory.bytes, builder).context("invalid queued DSP builder")?;
        ensure!(
            self.regs.read(false, 4)? == caller - 20 && self.regs.read(true, 4)? == caller - 16,
            "invalid DSP wrapper arguments"
        );
        let saved_link = (caller..).zip(0x8000_23b8_u32.to_le_bytes());
        let clears = (caller - 8..caller)
            .chain(caller - 16..caller - 8)
            .map(|address| (address, 0));
        let pointer = (caller - 20..).zip(builder.to_le_bytes());
        let expected = saved_link
            .chain(clears)
            .chain([(caller - 16, byte)])
            .chain(pointer);
        ensure!(
            self.memory.changes.iter().skip(start).copied().eq(expected),
            "incorrect DSP wrapper stack writes"
        );
        let mut message = [0; 24];
        message[4..8].copy_from_slice(&builder.to_le_bytes());
        message[8] = byte;
        Ok((message, builder))
    }

    // A second delivery is valid only once the previous sender has
    // resumed and the receiver has blocked on the same mailbox again.
    fn sender(&self, record: u32, width: u32, rx: &Receiver) -> Result<u32> {
        let current = self
            .progress
            .handoffs
            .last()
            .context("missing DSP sender")?;
        let task = self
            .progress
            .tasks
            .get(current.index)
            .context("unknown DSP sender")?;
        let queue = tasks::HEADS + 8 * task.priority;
        let blocked = self.blocked_tasks(None)?;
        tasks::check_queues(&self.memory, &self.progress.tasks, &blocked)?;
        ensure!(
            current.wait.is_none()
                && task.priority < rx.priority
                && word(&self.memory, ACTIVE)? == task.record
                && word(&self.memory, ACTIVE + 4)? == queue
                && word(&self.memory, queue)? == task.record
                && word(&self.memory, tasks::READY)?.checked_ilog2() == Some(task.priority)
                && self.regs.read(true, 15)?.checked_add(4) == Some(record)
                && record >= task.base
                && record
                    .checked_add(width)
                    .is_some_and(|end| end <= task.base + task.size),
            "inactive DSP sender or invalid message stack"
        );
        Ok(task.record)
    }

    // Start at the mailbox post entry. Stop when the guest's receive
    // function returns, before it dispatches on the first message word.
    pub(super) fn deliver(
        &mut self,
        mailbox: u32,
        record: u32,
        message: &[u8],
    ) -> Result<(u32, usize, u32)> {
        // The two consumers use different mailbox sizes and call sites
        // but share the post, scheduler and receive routines.
        let width = u32::try_from(message.len())?;
        ensure!(
            matches!(width, 24 | 32),
            "unexpected DSP message length {width}"
        );
        ensure!(
            self.pc == 0x1182_2700
                && self.regs.read(false, 4)? == mailbox
                && self.regs.read(true, 4)? == record
                && self.regs.read(false, 6)? == u32::MAX,
            "invalid DSP post arguments"
        );
        let rx = receiver(self, mailbox)?;
        let sender = self.sender(record, width, &rx)?;
        let filled = mailbox + 0x18;
        let free = mailbox + 0x20;
        let node = word(&self.memory, free)?;
        let slots = word(&self.memory, mailbox + 16)?;
        ensure!(
            word(&self.memory, mailbox + 4)? == width
                && slots > 0
                && node != free
                && node.is_multiple_of(4)
                && node.checked_add(8 + width).is_some()
                && word(&self.memory, node + 4)? == free
                && word(&self.memory, filled)? == filled
                && word(&self.memory, filled + 4)? == filled,
            "invalid DSP mailbox before post"
        );
        self.copy_message(record, node + 8, message, 0x1182_27c0)?;
        self.until(0x1182_3a00)?;
        ensure!(
            self.regs.read(false, 4)? == mailbox + 0x28
                && word(&self.memory, mailbox + 16)? == slots - 1
                && word(&self.memory, filled)? == node
                && word(&self.memory, filled + 4)? == node
                && word(&self.memory, node)? == filled
                && word(&self.memory, node + 4)? == filled,
            "failed DSP mailbox enqueue"
        );
        let ready = self.resume_waiter(sender, mailbox, &rx)?;
        self.receive_message(mailbox, rx.index, node, &[], message)?;
        ensure!(
            word(&self.memory, mailbox + 16)? == slots,
            "unexpected DSP slot count after delivery"
        );
        Ok((node, rx.index, ready))
    }

    // Up to two nodes can remain in the filled list when three messages
    // arrive with scheduling locked. Each receive returns one free slot.
    pub(super) fn receive_message(
        &mut self,
        mailbox: u32,
        receiver: usize,
        node: u32,
        remaining: &[u32],
        message: &[u8],
    ) -> Result<()> {
        let width = u32::try_from(message.len())?;
        let resume = match width {
            24 => 0x1180_f494,
            32 => 0x1182_5874,
            _ => anyhow::bail!("unexpected DSP message length {width}"),
        };
        let slots = word(&self.memory, mailbox + 16)?;
        let filled = mailbox + 0x18;
        let free = mailbox + 0x20;
        let next = remaining.first().copied().unwrap_or(filled);
        let tail = remaining.last().copied().unwrap_or(filled);
        ensure!(
            word(&self.memory, filled)? == node && word(&self.memory, node)? == next,
            "unexpected DSP message order"
        );
        self.until(0x1182_1d30)?;
        let destination = self.regs.read(false, 5)?;
        let task = self
            .progress
            .tasks
            .get(receiver)
            .context("missing DSP receiver")?;
        ensure!(
            destination >= task.base
                && destination
                    .checked_add(width)
                    .is_some_and(|end| end <= task.base + task.size),
            "DSP message exceeds receiver stack"
        );
        self.copy_message(node + 8, destination, message, 0x1182_1d44)?;
        self.until(0x1182_1db8)?;
        self.issue()?; // Return through B3 with the branch delay in BNOP.
        self.retire()?;
        ensure!(
            self.pc == resume
                && self.regs.read(true, 3)? == resume
                && Some(destination) == self.regs.read(true, 15)?.checked_add(4)
                && slots.checked_add(1) == Some(word(&self.memory, mailbox + 16)?)
                && word(&self.memory, filled)? == next
                && word(&self.memory, filled + 4)? == tail
                && word(&self.memory, tail)? == filled
                && word(&self.memory, next + 4)? == filled
                && word(&self.memory, free + 4)? == node
                && word(&self.memory, node)? == free,
            "DSP receiver did not return the mailbox slot"
        );
        for pair in remaining.windows(2) {
            let &[a, b] = pair else {
                anyhow::bail!("missing DSP mailbox link")
            };
            ensure!(
                word(&self.memory, a)? == b && word(&self.memory, b + 4)? == a,
                "broken DSP mailbox chain after receive"
            );
        }
        Ok(())
    }

    // Validate the complete 24-byte receiver copy, the mailbox copy and
    // the notification payload before the row is appended to the queue.
    fn check_enqueue_message(&self, journal: &[(u32, u8)], post: &Post) -> Result<[u8; 24]> {
        let receiver = self
            .progress
            .tasks
            .get(post.receiver)
            .context("missing DSP receiver")?;
        let destination = receiver
            .sp
            .checked_add(4)
            .context("DSP receiver stack overflow")?;
        let stack_end = receiver
            .base
            .checked_add(receiver.size)
            .context("DSP receiver stack overflow")?;
        ensure!(
            destination >= receiver.base
                && destination
                    .checked_add(24)
                    .is_some_and(|end| end <= stack_end),
            "DSP receiver message outside its stack"
        );
        let message = copy_at(journal, destination, 24)?;
        let mailbox = post.mailbox;
        let width = word(&self.memory, mailbox + 4)?;
        let max_slots = word(&self.memory, mailbox + 8)?;
        let pool = word(&self.memory, mailbox + 0x14)?;
        let node_size = width.checked_add(8).context("DSP mailbox node overflow")?;
        let pool_end = pool
            .checked_add(
                max_slots
                    .checked_mul(node_size)
                    .context("DSP mailbox pool overflow")?,
            )
            .context("DSP mailbox pool overflow")?;
        ensure!(
            width == 24 && max_slots > 1 && pool_end <= 0x1184_0000,
            "unexpected DSP receiver mailbox"
        );
        let posted = pool_copy(journal, pool, pool_end, node_size)?;
        ensure!(
            posted == message,
            "DSP mailbox and receiver messages differ"
        );
        ensure!(
            message
                .get(..4)
                .is_some_and(|kind| kind.iter().all(|&byte| byte == 0)),
            "unexpected DSP enqueue message kind"
        );
        let builder = message
            .get(4..8)
            .and_then(|bytes| bytes.first_chunk::<4>())
            .copied()
            .map(u32::from_le_bytes)
            .context("short DSP enqueue builder")?;
        check_notification(
            builder,
            message.get(8..).context("short DSP enqueue payload")?,
        )?;
        Ok(message)
    }

    // An intervening receiver can enqueue a ring row during the pending
    // task switch. Validate the complete ring write journal, the queue
    // alignment against the known publication count and the message copy
    // from the receiver mailbox before appending the row.
    pub(super) fn track_enqueue(&mut self, changes: usize, prior: RingState) -> Result<()> {
        let dp = self.regs.read(true, 14)?;
        let cursor = dp.checked_add(0x44).context("bad DSP data pointer")?;
        let cursor_end = cursor.checked_add(12).context("bad DSP data pointer")?;
        let ring_end = RING.checked_add(20 * ROWS).context("DSP ring overflow")?;
        let journal = self
            .memory
            .changes
            .get(changes..)
            .context("missing DSP enqueue journal")?;
        let after = self.ring_state()?;
        ensure!(
            self.unconsumed.len() == prior.depth
                && self.writebacks.checked_sub(1) == Some(prior.read_index),
            "DSP ring model changed during pending task"
        );
        let (stores, len) = check_ring_stores(journal, cursor, cursor_end, ring_end)?;
        let stores = stores.get(..len).context("short DSP ring writes")?;
        let Some((written, count)) = check_enqueue_cursors(prior, after, stores)? else {
            return Ok(());
        };
        let post = self.progress.post.as_ref().context("missing DSP post")?;
        ensure!(post.ring == RING, "unexpected DSP ring base");
        let message = self.check_enqueue_message(journal, post)?;
        check_ring(stores, cursor, &message, written, count)?;
        self.unconsumed
            .push_back(*message.last_chunk().context("short DSP row")?);
        Ok(())
    }

    pub(super) fn post(&mut self) -> Result<Post> {
        ensure!(self.pc == 0x8000_23a6, "unexpected DSP post entry");
        let caller = self.regs.read(true, 15)?;
        let (message, builder) = self.wrapped_message(caller)?;
        let start = self.memory.changes.len();
        self.until(0x1182_2700)?;
        let mailbox = self.regs.read(false, 4)?;
        let record = self.regs.read(true, 4)?;
        // The saved return link precedes the four ordered record stores.
        ensure!(
            record == caller - 52 && word(&self.memory, caller - 24)? == 0x8000_41b0,
            "invalid DSP post stack or return address"
        );
        check_bytes(&self.memory, start + 4, record, &message)?;
        let (node, receiver, ready) = self.deliver(mailbox, record, &message)?;
        let (ring, count) = self.enqueue(&message, 0)?;
        Ok(Post {
            mailbox,
            record,
            node,
            receiver,
            ready,
            ring,
            builder,
            payload: *message.last_chunk().context("missing DSP payload")?,
            count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::engine::{
        Trace,
        schedule::{Handoff, Wait},
        tasks::Task,
    };

    fn check(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    #[test]
    fn waiter_follows_mailbox_links_and_saved_frame_instead_of_task_number()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(&vec![0; 0x4_0000], &Trace::default())?;
        let mailbox = 0x1183_a200;
        let head = mailbox + 0x38;
        let record = 0x1183_a438;
        let saved = 0x1183_6500;
        let waiter = saved + 96;
        cpu.progress.tasks.push(Task {
            record,
            priority: 4,
            entry: 0x1180_f420,
            base: saved,
            size: 256,
            sp: saved + 128,
        });
        let waiting = || Handoff {
            index: 0,
            ready: 0x1f,
            stack: saved + 192,
            wait: Some(Wait { mailbox, saved }),
        };
        cpu.progress.handoffs.push(waiting());
        for (address, value) in [
            (record + 16, saved),
            (record + 20, 2),
            (record + 24, waiter),
            (head, waiter),
            (head + 4, waiter),
            (waiter, head),
            (waiter + 4, head),
            (waiter + 8, record),
        ] {
            cpu.memory.store(address, 4, u64::from(value))?;
        }
        assert_eq!(receiver(&cpu, mailbox)?.index, 0);
        assert!(receiver(&cpu, mailbox + 88).is_err(), "different mailbox");
        for address in [
            record + 16,
            record + 20,
            record + 24,
            head,
            head + 4,
            waiter,
            waiter + 4,
            waiter + 8,
        ] {
            let old = cpu.memory.load(address, 4)?;
            cpu.memory.store(address, 4, u64::from(u32::MAX))?;
            assert!(
                receiver(&cpu, mailbox).is_err(),
                "ignored damage at {address:#x}"
            );
            cpu.memory.store(address, 4, old)?;
        }
        cpu.progress.handoffs.push(waiting());
        assert!(receiver(&cpu, mailbox).is_err(), "ambiguous waiter");
        Ok(())
    }

    const ENQUEUE_MAILBOX: u32 = 0x1183_a200;
    const ENQUEUE_POOL: u32 = 0x1183_9260;
    const ENQUEUE_RECEIVER: u32 = 0x1183_7e60;
    const ENQUEUE_SP: u32 = 0x1183_8218;
    const ENQUEUE_DP: u32 = 0x1183_eb20;

    fn ring_cursor(read_index: u32, depth: u32) -> Result<(u32, u32, u32)> {
        Ok((
            ring_index(
                read_index
                    .checked_add(depth)
                    .context("DSP ring sequence overflow")?,
            ),
            ring_index(read_index),
            depth,
        ))
    }

    fn set_cursor(cpu: &mut Cpu, cursor: (u32, u32, u32)) -> Result<()> {
        let base = ENQUEUE_DP + 0x44;
        cpu.memory.store(base, 4, u64::from(cursor.0))?;
        cpu.memory.store(base + 4, 4, u64::from(cursor.1))?;
        cpu.memory.store(base + 8, 4, u64::from(cursor.2))?;
        Ok(())
    }

    fn enqueue_cpu(cursor: (u32, u32, u32), read_index: u32, depth: usize) -> Result<Cpu> {
        let mut cpu = Cpu::start(&vec![0; 0x5_0000], &Trace::default())?;
        cpu.progress.post = Some(Post {
            mailbox: ENQUEUE_MAILBOX,
            record: 0,
            node: 0,
            receiver: 0,
            ready: 0,
            ring: RING,
            builder: 0,
            payload: [0; 16],
            count: 0,
        });
        cpu.progress.tasks.push(Task {
            record: 0x1183_a4d0,
            priority: 4,
            entry: 0x1180_f420,
            base: ENQUEUE_RECEIVER,
            size: 0x400,
            sp: ENQUEUE_SP,
        });
        cpu.regs.write(true, 14, ENQUEUE_DP)?;
        cpu.memory.store(ENQUEUE_MAILBOX + 4, 4, 24)?;
        cpu.memory.store(ENQUEUE_MAILBOX + 8, 4, 20)?;
        cpu.memory
            .store(ENQUEUE_MAILBOX + 0x14, 4, u64::from(ENQUEUE_POOL))?;
        set_cursor(&mut cpu, cursor)?;
        cpu.writebacks = read_index
            .checked_add(1)
            .context("DSP publication overflow")?;
        for index in 0..depth {
            cpu.unconsumed.push_back([u8::try_from(index)?; 20]);
        }
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn enqueue_message(builder: u32, payload: [u8; 16]) -> [u8; 24] {
        let mut message = [0; 24];
        message[4..8].copy_from_slice(&builder.to_le_bytes());
        message[8..].copy_from_slice(&payload);
        message
    }

    fn enqueue_journal(message: &[u8; 24], after: (u32, u32, u32)) -> Result<Vec<(u32, u8)>> {
        let mut journal = Vec::new();
        let destination = ENQUEUE_SP + 4;
        for (offset, &byte) in message.iter().enumerate() {
            journal.push((destination + u32::try_from(offset)?, byte));
        }
        for (offset, &byte) in message.iter().enumerate() {
            journal.push((ENQUEUE_POOL + 8 + u32::try_from(offset)?, byte));
        }
        let cursor = ENQUEUE_DP + 0x44;
        for (offset, byte) in after.2.to_le_bytes().into_iter().enumerate() {
            journal.push((cursor + 8 + u32::try_from(offset)?, byte));
        }
        for (offset, byte) in after.0.to_le_bytes().into_iter().enumerate() {
            journal.push((cursor + u32::try_from(offset)?, byte));
        }
        let row = RING + 20 * ring_index(after.0 + ROWS - 1);
        for (offset, &byte) in message.iter().skip(4).enumerate() {
            journal.push((row + u32::try_from(offset)?, byte));
        }
        Ok(journal)
    }

    type EnqueueFixture = (Cpu, RingState, [u8; 24], Vec<(u32, u8)>);

    fn valid_enqueue(read_index: u32, depth: u32) -> Result<EnqueueFixture> {
        let builder = 0x8000_5d60;
        let mut payload = [0; 16];
        payload[0] = 2;
        let message = enqueue_message(builder, payload);
        let prior_cursor = ring_cursor(read_index, depth)?;
        let after_cursor = ring_cursor(
            read_index,
            depth.checked_add(1).context("DSP ring depth overflow")?,
        )?;
        let mut cpu = enqueue_cpu(prior_cursor, read_index, usize::try_from(depth)?)?;
        let prior = cpu.ring_state()?;
        set_cursor(&mut cpu, after_cursor)?;
        cpu.memory.changes.clear();
        let journal = enqueue_journal(&message, after_cursor)?;
        Ok((cpu, prior, message, journal))
    }

    fn rejected_enqueue(
        read_index: u32,
        depth: u32,
        damage: impl FnOnce(&mut Cpu, &mut Vec<(u32, u8)>) -> Result<()>,
    ) -> Result<()> {
        let (mut cpu, prior, _message, mut journal) = valid_enqueue(read_index, depth)?;
        damage(&mut cpu, &mut journal)?;
        cpu.memory.changes = journal;
        let before = cpu.unconsumed.len();
        let result = cpu.track_enqueue(0, prior);
        assert_eq!(
            cpu.unconsumed.len(),
            before,
            "queue changed after rejected enqueue"
        );
        assert!(result.is_err(), "accepted damaged enqueue");
        Ok(())
    }

    #[test]
    fn deferred_ring_entry_uses_the_second_row_and_advances_both_counters()
    -> Result<(), Box<dyn std::error::Error>> {
        let cursor = ENQUEUE_DP + 0x44;
        let mut message = [0; 24];
        for (byte, value) in message.iter_mut().skip(4).zip(1..) {
            *byte = value;
        }
        let counters = [cursor, cursor + 8]
            .into_iter()
            .flat_map(|addr| (addr..).zip(2_u32.to_le_bytes()));
        let row = (RING + 20..RING + 40).zip(1..);
        let mut stores = counters.chain(row).collect::<Vec<_>>();
        check_ring(&stores, cursor, &message, 2, 2)?;
        for count in [0, 1, 3] {
            assert!(
                check_ring(&stores, cursor, &message, count, count).is_err(),
                "bad count {count}"
            );
        }
        assert!(
            check_ring(&stores, cursor, &message, 8, 2).is_err(),
            "accepted out-of-range cursor"
        );
        stores.last_mut().context("last payload byte")?.0 -= 20;
        assert!(
            check_ring(&stores, cursor, &message, 2, 2).is_err(),
            "overwrote first row"
        );
        Ok(())
    }

    #[test]
    fn retune_statuses_wrap_the_cursor_after_slot_seven() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut message = [0; 24];
        message[4..8].copy_from_slice(&0x8000_5b60_u32.to_le_bytes());
        message[9] = 3;
        let cursor = ENQUEUE_DP + 0x44;
        for (index, pending, slot) in [
            (0_u32, 1_u32, 7_u32),
            (1, 2, 0),
            (2, 3, 1),
            (3, 4, 2),
            (0, 8, 7),
        ] {
            message[8] = u8::try_from(pending - 1)?;
            let counters = [(cursor, index), (cursor + 8, pending)]
                .into_iter()
                .flat_map(|(addr, value)| (addr..).zip(value.to_le_bytes()));
            let payload = (RING + slot * 20..).zip(message.iter().copied().skip(4));
            let mut stores = counters.chain(payload).collect::<Vec<_>>();
            check_ring(&stores, cursor, &message, index, pending)?;
            stores.first_mut().context("missing cursor")?.1 += 8;
            assert!(
                check_ring(&stores, cursor, &message, index, pending).is_err(),
                "accepted an unwrapped cursor"
            );
        }
        Ok(())
    }

    #[test]
    fn ring_requires_each_store_even_for_an_all_zero_payload()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut message = [0; 24];
        message[4..8].copy_from_slice(&0x8000_55e0_u32.to_le_bytes());
        let cursor = ENQUEUE_DP + 0x44;
        let mut memory = Memory {
            bytes: vec![0; 0x5_0000],
            changes: Vec::new(),
        };
        memory.store(cursor + 8, 4, 1)?;
        memory.store(RING + 12, 8, 0)?;
        memory.store(RING, 4, 0x8000_55e0)?;
        memory.store(cursor, 4, 1)?;
        memory.store(RING + 4, 8, 0)?;
        let writes = &mut memory.changes;
        check_ring(writes, cursor, &message, 1, 1)?;
        for index in 0..writes.len() {
            let old = writes.remove(index);
            assert!(
                check_ring(writes, cursor, &message, 1, 1).is_err(),
                "missing byte {index}"
            );
            writes.insert(index, (old.0, old.1 ^ 1));
            assert!(
                check_ring(writes, cursor, &message, 1, 1).is_err(),
                "wrong byte {index}"
            );
            *writes.get_mut(index).context("store")? = old;
        }
        writes.push((RING + 19, 0));
        assert!(
            check_ring(writes, cursor, &message, 1, 1).is_err(),
            "extra store"
        );
        assert!(writes.pop().is_some(), "missing extra store");
        let duplicate = *writes.first().context("missing first store")?;
        writes.push(duplicate);
        assert!(
            check_ring(writes, cursor, &message, 1, 1).is_err(),
            "duplicate store"
        );
        Ok(())
    }

    #[test]
    fn intervening_enqueue_tracks_exact_row_and_rejects_cursor_damage()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut cpu, prior, message, journal) = valid_enqueue(14, 0)?;
        cpu.memory.changes = journal;
        cpu.track_enqueue(0, prior)?;
        assert_eq!(cpu.unconsumed.len(), 1, "missing tracked row");
        assert_eq!(
            cpu.unconsumed.front().copied(),
            Some(*message.last_chunk().context("short row")?),
            "tracked row differs from message"
        );
        // Empty journal means no enqueue and must not require a post.
        let mut cpu = enqueue_cpu(ring_cursor(14, 0)?, 14, 0)?;
        let prior = cpu.ring_state()?;
        cpu.progress.post = None;
        cpu.track_enqueue(0, prior)?;
        assert!(cpu.unconsumed.is_empty(), "empty journal appended a row");
        // Cursor changed without any ring or cursor writes.
        let after = ring_cursor(14, 1)?;
        rejected_enqueue(14, 0, |cpu, journal| {
            journal.retain(|&(address, _)| {
                !(ENQUEUE_DP + 0x44..ENQUEUE_DP + 0x50).contains(&address)
                    && !(RING..RING + 20 * ROWS).contains(&address)
            });
            set_cursor(cpu, after)
        })?;
        // Short journal, wrong cursors, and wrong count.
        rejected_enqueue(14, 0, |_cpu, journal| {
            let _ = journal.pop().context("missing ring write")?;
            Ok(())
        })?;
        rejected_enqueue(14, 0, |cpu, _journal| {
            let (written, _, count) = ring_cursor(14, 1)?;
            set_cursor(cpu, (written, 5, count))
        })?;
        rejected_enqueue(14, 0, |cpu, _journal| set_cursor(cpu, (8, 6, 1)))?;
        rejected_enqueue(14, 0, |cpu, _journal| set_cursor(cpu, (7, 6, 2)))?;
        // Missing cursor or ring writes.
        rejected_enqueue(14, 0, |_cpu, journal| {
            journal
                .retain(|&(address, _)| !(ENQUEUE_DP + 0x44..ENQUEUE_DP + 0x50).contains(&address));
            Ok(())
        })?;
        rejected_enqueue(14, 0, |_cpu, journal| {
            journal.retain(|&(address, _)| !(RING..RING + 20 * ROWS).contains(&address));
            Ok(())
        })?;
        // Extra ring and read-cursor writes.
        rejected_enqueue(14, 0, |_cpu, journal| {
            journal.push((RING + 20 * 6, 0));
            Ok(())
        })?;
        rejected_enqueue(14, 0, |_cpu, journal| {
            let (_, read, _) = ring_cursor(14, 1)?;
            let cursor = ENQUEUE_DP + 0x44;
            for (offset, byte) in read.to_le_bytes().into_iter().enumerate() {
                journal.push((cursor + 4 + u32::try_from(offset)?, byte));
            }
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn intervening_enqueue_rejects_copy_and_message_damage()
    -> Result<(), Box<dyn std::error::Error>> {
        let builder = 0x8000_5d60;
        let mut payload = [0; 16];
        payload[0] = 2;
        let after = ring_cursor(14, 1)?;
        // Wrong builder, payload, and message kind.
        rejected_enqueue(14, 0, |_cpu, journal| {
            *journal = enqueue_journal(&enqueue_message(0x8000_5d64, payload), after)?;
            Ok(())
        })?;
        rejected_enqueue(14, 0, |_cpu, journal| {
            let mut wrong = payload;
            wrong[0] = 1;
            *journal = enqueue_journal(&enqueue_message(builder, wrong), after)?;
            Ok(())
        })?;
        rejected_enqueue(14, 0, |_cpu, journal| {
            let mut wrong = enqueue_message(builder, payload);
            wrong[0] = 1;
            *journal = enqueue_journal(&wrong, after)?;
            Ok(())
        })?;
        // Damaged stack byte and missing mailbox copy.
        rejected_enqueue(14, 0, |_cpu, journal| {
            let first = journal.first_mut().context("missing stack copy")?;
            first.1 ^= 1;
            Ok(())
        })?;
        rejected_enqueue(14, 0, |_cpu, journal| {
            journal.retain(|&(address, _)| !(ENQUEUE_POOL..ENQUEUE_POOL + 32).contains(&address));
            Ok(())
        })?;
        // Duplicate stack and mailbox byte writes.
        rejected_enqueue(14, 0, |_cpu, journal| {
            let first = *journal.first().context("missing stack copy")?;
            journal.push(first);
            Ok(())
        })?;
        rejected_enqueue(14, 0, |_cpu, journal| {
            let pool = *journal
                .iter()
                .find(|&&(address, _)| (ENQUEUE_POOL + 8..ENQUEUE_POOL + 32).contains(&address))
                .context("missing mailbox copy")?;
            journal.push(pool);
            Ok(())
        })?;
        // Missing and wrong zero bytes in both 24-byte records.
        for address in [ENQUEUE_SP + 4 + 23, ENQUEUE_POOL + 8 + 23] {
            rejected_enqueue(14, 0, |_cpu, journal| {
                let index = journal
                    .iter()
                    .rposition(|&(entry, _)| entry == address)
                    .context("missing record tail")?;
                let _ = journal.remove(index);
                Ok(())
            })?;
            rejected_enqueue(14, 0, |_cpu, journal| {
                let byte = journal
                    .iter_mut()
                    .find(|(entry, _)| *entry == address)
                    .context("missing record tail")?;
                byte.1 = 1;
                Ok(())
            })?;
        }
        // Out-of-order copies.
        rejected_enqueue(14, 0, |_cpu, journal| {
            let first = journal.first().copied().context("missing stack start")?;
            let second = *journal.get(1).context("missing stack second")?;
            *journal.first_mut().context("missing stack start")? = second;
            *journal.get_mut(1).context("missing stack second")? = first;
            Ok(())
        })?;
        rejected_enqueue(14, 0, |_cpu, journal| {
            let index = journal
                .iter()
                .position(|&(address, _)| address == ENQUEUE_POOL + 8)
                .context("missing mailbox start")?;
            let first = *journal.get(index).context("missing mailbox start")?;
            let second = *journal.get(index + 1).context("missing mailbox second")?;
            *journal.get_mut(index).context("missing mailbox start")? = second;
            *journal
                .get_mut(index + 1)
                .context("missing mailbox second")? = first;
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn intervening_enqueue_wraps_cursor_and_handles_pending_and_overflow()
    -> Result<(), Box<dyn std::error::Error>> {
        // 7 -> 0 -> 1 across two enqueues.
        let (mut cpu, prior, message, journal) = valid_enqueue(15, 0)?;
        assert_eq!(
            prior,
            RingState {
                written: 7,
                read: 7,
                count: 0,
                depth: 0,
                read_index: 15,
            },
            "wrong prior wrap state"
        );
        cpu.memory.changes = journal;
        cpu.track_enqueue(0, prior)?;
        assert_eq!(cpu.unconsumed.len(), 1, "missing wrapped row");
        let prior_cursor = ring_cursor(15, 1)?;
        let after_cursor = ring_cursor(15, 2)?;
        let mut cpu = enqueue_cpu(prior_cursor, 15, 1)?;
        let prior = cpu.ring_state()?;
        assert_eq!(
            prior,
            RingState {
                written: 0,
                read: 7,
                count: 1,
                depth: 1,
                read_index: 15,
            },
            "wrong second wrap state"
        );
        set_cursor(&mut cpu, after_cursor)?;
        cpu.memory.changes.clear();
        cpu.memory.changes = enqueue_journal(&message, after_cursor)?;
        cpu.track_enqueue(0, prior)?;
        assert_eq!(cpu.unconsumed.len(), 2, "missing second wrapped row");
        // Prior pending rows keep their FIFO order and row slot.
        let (mut cpu, prior, message, journal) = valid_enqueue(14, 3)?;
        assert_eq!(
            prior,
            RingState {
                written: 1,
                read: 6,
                count: 3,
                depth: 3,
                read_index: 14,
            },
            "wrong pending prior state"
        );
        cpu.memory.changes = journal;
        cpu.track_enqueue(0, prior)?;
        assert_eq!(cpu.unconsumed.len(), 4, "pending queue length changed");
        assert_eq!(
            cpu.unconsumed.front().copied(),
            Some([0; 20]),
            "pending FIFO front changed"
        );
        assert_eq!(
            cpu.unconsumed.back().copied(),
            Some(*message.last_chunk().context("short row")?),
            "pending FIFO back changed"
        );
        // A full ring accepts the eighth row and rejects overflow.
        let (mut cpu, prior, _message, journal) = valid_enqueue(15, 7)?;
        cpu.memory.changes = journal;
        cpu.track_enqueue(0, prior)?;
        assert_eq!(cpu.unconsumed.len(), 8, "full ring not tracked");
        rejected_enqueue(15, 8, |_cpu, _journal| Ok(()))?;
        // Prior cursor disagreeing with the model is rejected.
        let mut cpu = enqueue_cpu((6, 5, 0), 14, 0)?;
        let prior = cpu.ring_state()?;
        set_cursor(&mut cpu, ring_cursor(14, 1)?)?;
        cpu.memory.changes.clear();
        cpu.memory.changes = enqueue_journal(&message, ring_cursor(14, 1)?)?;
        assert!(
            cpu.track_enqueue(0, prior).is_err(),
            "accepted wrong prior read cursor"
        );
        // Model depth or publication count changing during the switch is rejected.
        let (mut cpu, prior, _message, journal) = valid_enqueue(14, 0)?;
        cpu.unconsumed.push_back([0; 20]);
        cpu.memory.changes = journal;
        assert!(
            cpu.track_enqueue(0, prior).is_err(),
            "accepted changed queue depth"
        );
        let (mut cpu, prior, _message, journal) = valid_enqueue(14, 0)?;
        cpu.writebacks += 1;
        cpu.memory.changes = journal;
        assert!(
            cpu.track_enqueue(0, prior).is_err(),
            "accepted changed publication count"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn recording_control_builder_writes_group_one_command_94_length_two()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::path::PathBuf::from(
            std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
        );
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let pc = 0x8000_6360_u32;
        let start = 0x4_0000 + usize::try_from(pc - 0x8000_0000)?;
        let code = data
            .get(start..start + 64)
            .context("short recording builder")?;
        for seed in [0_u32, 0xc369_3ca5] {
            let mut cpu = Cpu::start(&[], &Trace::default())?;
            cpu.memory.bytes = vec![0; start];
            cpu.memory.bytes.extend_from_slice(code);
            cpu.mailbox_only = true;
            cpu.pc = pc;
            cpu.regs.write(true, 3, 0xffff_fffc)?;
            cpu.memory.store(0x8000_0080, 4, u64::from(seed))?;
            cpu.memory.changes.clear();
            for _ in 0..16 {
                if cpu.pc == 0xffff_fffc {
                    break;
                }
                assert!(
                    (pc..pc + 64).contains(&cpu.pc),
                    "recording builder left its leaf"
                );
                cpu.issue()?;
            }
            cpu.retire()?;
            assert!(
                cpu.pc == 0xffff_fffc
                    && cpu.regs.read(true, 3)? == 0xffff_fffc
                    && cpu.loads.is_empty()
                    && cpu.branches.is_empty(),
                "recording builder did not return cleanly"
            );
            let flags = u8::try_from(seed & 0xf0)? | 1;
            let expected = [(0x8000_0080, flags), (0x8000_0081, 0x94), (0x8000_0083, 2)];
            assert!(
                cpu.memory.changes.as_slice() == expected.as_slice(),
                "unexpected recording builder stores {:?}",
                cpu.memory.changes
            );
            let reserved = u8::try_from((seed >> 16) & 0xff)?;
            assert!(
                cpu.memory.load(0x8000_0080, 4)?
                    == u64::from(u32::from_le_bytes([flags, 0x94, reserved, 2])),
                "unexpected recording builder header"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn playback_control_builder_writes_group_one_command_95_length_two()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::path::PathBuf::from(
            std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
        );
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let pc = 0x8000_6320_u32;
        let start = 0x4_0000 + usize::try_from(pc - 0x8000_0000)?;
        let code = data
            .get(start..start + 64)
            .context("short playback builder")?;
        for seed in [0_u32, 0xc369_3ca5] {
            let mut cpu = Cpu::start(&[], &Trace::default())?;
            cpu.memory.bytes = vec![0; start];
            cpu.memory.bytes.extend_from_slice(code);
            cpu.mailbox_only = true;
            cpu.pc = pc;
            cpu.regs.write(true, 3, 0xffff_fffc)?;
            cpu.memory.store(0x8000_0080, 4, u64::from(seed))?;
            cpu.memory.changes.clear();
            for _ in 0..16 {
                if cpu.pc == 0xffff_fffc {
                    break;
                }
                assert!(
                    (pc..pc + 64).contains(&cpu.pc),
                    "playback builder left its leaf"
                );
                cpu.issue()?;
            }
            cpu.retire()?;
            assert!(
                cpu.pc == 0xffff_fffc
                    && cpu.regs.read(true, 3)? == 0xffff_fffc
                    && cpu.loads.is_empty()
                    && cpu.branches.is_empty(),
                "playback builder did not return cleanly"
            );
            let flags = u8::try_from(seed & 0xf0)? | 1;
            let expected = [(0x8000_0080, flags), (0x8000_0081, 0x95), (0x8000_0083, 2)];
            assert!(
                cpu.memory.changes.as_slice() == expected.as_slice(),
                "unexpected playback builder stores {:?}",
                cpu.memory.changes
            );
            let reserved = u8::try_from((seed >> 16) & 0xff)?;
            assert!(
                cpu.memory.load(0x8000_0080, 4)?
                    == u64::from(u32::from_le_bytes([flags, 0x95, reserved, 2])),
                "unexpected playback builder header"
            );
        }
        Ok(())
    }

    #[test]
    fn notification_parser_accepts_exact_builders() -> Result<(), Box<dyn std::error::Error>> {
        let mut payload = [0; 16];
        for builder in [0x8000_3d40, 0x8000_3dc0] {
            check_notification(builder, &payload)?;
        }
        for builder in [0x8000_5d60, 0x8000_5da0] {
            payload[0] = 2;
            check_notification(builder, &payload)?;
        }
        let mut channel = [0; 16];
        for channel_id in [0, 1] {
            for value in 0..=3 {
                channel[0] = channel_id;
                channel[1] = value;
                check_notification(0x8000_5b60, &channel)?;
            }
        }
        for builder in [0x8000_5560, 0x8000_6860] {
            for level in [0, 1] {
                let mut value = [0; 16];
                value[0] = level;
                check_notification(builder, &value)?;
            }
        }
        for builder in [0x8000_6560, 0x8000_66a0] {
            for level in 0..=2 {
                let mut value = [0; 16];
                value[0] = level;
                check_notification(builder, &value)?;
            }
        }
        let fixed = 3000_u128.to_le_bytes();
        for builder in [0x8000_5be0, 0x8000_5c20] {
            check_notification(builder, &fixed)?;
        }
        for builder in [
            0x8000_5b20,
            0x8000_5c60,
            0x8000_5ca0,
            0x8000_6020,
            0x8000_6060,
        ] {
            check_notification(builder, &[0; 16])?;
        }
        for builder in [0x8000_60a0, 0x8000_60e0] {
            for flag in [0, 1] {
                let mut value = [0; 16];
                value[0] = flag;
                check_notification(builder, &value)?;
            }
        }
        for builder in [0x8000_3e40, 0x8000_3ec0] {
            for flag in [0, 1] {
                let mut value = [0; 16];
                value[0] = flag;
                check_notification(builder, &value)?;
            }
        }
        let mut recording = [0; 16];
        recording[0] = 1;
        check_notification(0x8000_6360, &recording)?;
        recording[0] = 2;
        check_notification(0x8000_6360, &recording)?;
        recording[1] = 1;
        check_notification(0x8000_6360, &recording)?;
        recording[0] = 0;
        check_notification(0x8000_6360, &recording)?;
        recording[1] = 0;
        check_notification(0x8000_6360, &recording)?;
        Ok(())
    }

    #[test]
    fn playback_control_requires_active_flag_and_zero_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        for (first, second) in [(1, 0), (3, 0), (3, 1), (2, 0), (2, 1), (0, 0), (0, 1)] {
            let mut payload = [0; 16];
            *payload.first_mut().context("short payload")? = first;
            *payload.get_mut(1).context("short payload")? = second;
            check_notification(0x8000_6320, &payload)?;
        }
        for (first, second) in [
            (0xff, 0),
            (1, 1),
            (1, 2),
            (1, 0xff),
            (3, 2),
            (0, 2),
            (2, 2),
            (0xff, 0xff),
        ] {
            let mut wrong = [0; 16];
            *wrong.first_mut().context("short payload")? = first;
            *wrong.get_mut(1).context("short payload")? = second;
            assert!(
                check_notification(0x8000_6320, &wrong).is_err(),
                "accepted playback payload {first}/{second}"
            );
        }
        let mut payload = [0; 16];
        payload[0] = 1;
        for index in 2..16 {
            let mut wrong = payload;
            *wrong.get_mut(index).context("short payload")? = 1;
            assert!(
                check_notification(0x8000_6320, &wrong).is_err(),
                "accepted playback payload byte {index}"
            );
        }
        assert!(
            check_notification(0x8000_6320, &payload[..15]).is_err(),
            "accepted short playback payload"
        );
        assert!(
            check_notification(
                0x8000_6320,
                &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            )
            .is_err(),
            "accepted long playback payload"
        );
        for adjacent in [0x8000_6321, 0x8000_6324] {
            assert!(
                check_notification(adjacent, &payload).is_err(),
                "accepted adjacent playback builder {adjacent:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn recording_control_requires_active_flag_and_zero_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut payload = [0; 16];
        payload[0] = 1;
        check_notification(0x8000_6360, &payload)?;
        payload[0] = 2;
        check_notification(0x8000_6360, &payload)?;
        payload[1] = 1;
        check_notification(0x8000_6360, &payload)?;
        payload[0] = 0;
        check_notification(0x8000_6360, &payload)?;
        payload[1] = 0;
        check_notification(0x8000_6360, &payload)?;
        for (first, second) in [
            (3, 0),
            (0xff, 0),
            (0, 2),
            (0, 0xff),
            (2, 2),
            (2, 0xff),
            (1, 1),
        ] {
            let mut wrong = [0; 16];
            *wrong.first_mut().context("short payload")? = first;
            *wrong.get_mut(1).context("short payload")? = second;
            assert!(
                check_notification(0x8000_6360, &wrong).is_err(),
                "accepted recording payload {first}/{second}"
            );
        }
        for index in 2..16 {
            let mut wrong = payload;
            *wrong.get_mut(index).context("short payload")? = 1;
            assert!(
                check_notification(0x8000_6360, &wrong).is_err(),
                "accepted recording payload byte {index}"
            );
        }
        assert!(
            check_notification(0x8000_6360, &payload[..15]).is_err(),
            "accepted short recording payload"
        );
        Ok(())
    }

    #[test]
    fn aprs_report_requires_offset_length_and_zero_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut payload = [0; 16];
        payload[..2].copy_from_slice(&0x0fff_u16.to_le_bytes());
        payload[2..4].copy_from_slice(&0x0002_u16.to_le_bytes());
        check_notification(0x8000_6760, &payload)?;
        payload[..2].copy_from_slice(&0_u16.to_le_bytes());
        payload[2..4].copy_from_slice(&0x1000_u16.to_le_bytes());
        check_notification(0x8000_6760, &payload)?;
        payload[..2].copy_from_slice(&0_u16.to_le_bytes());
        payload[2..4].copy_from_slice(&0x0033_u16.to_le_bytes());
        for (range, value) in [(0..2, 0x1000_u16), (2..4, 0_u16), (2..4, 0x1001_u16)] {
            let mut wrong = payload;
            wrong
                .get_mut(range)
                .context("short payload range")?
                .copy_from_slice(&value.to_le_bytes());
            assert!(
                check_notification(0x8000_6760, &wrong).is_err(),
                "accepted APRS payload {value:#x}"
            );
        }
        for index in 4..16 {
            let mut wrong = payload;
            *wrong.get_mut(index).context("short payload")? = 1;
            assert!(
                check_notification(0x8000_6760, &wrong).is_err(),
                "accepted APRS payload byte {index}"
            );
        }
        Ok(())
    }

    #[test]
    fn notification_parser_rejects_bad_pfcs_and_channel_payloads()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut payload = [0; 16];
        for builder in [0x8000_3d40, 0x8000_3dc0] {
            for index in 0..16 {
                let mut wrong = payload;
                *wrong.get_mut(index).context("short payload")? = 1;
                assert!(
                    check_notification(builder, &wrong).is_err(),
                    "accepted nonzero payload byte {index} for {builder:#010x}"
                );
            }
        }
        for builder in [0x8000_5d60, 0x8000_5da0] {
            payload[0] = 2;
            for value in [0, 1, 3, 0xff] {
                payload[0] = value;
                assert!(
                    check_notification(builder, &payload).is_err(),
                    "accepted PFCS status {value} for {builder:#010x}"
                );
            }
            payload[0] = 2;
            for index in 1..16 {
                let mut wrong = payload;
                *wrong.get_mut(index).context("short payload")? = 1;
                assert!(
                    check_notification(builder, &wrong).is_err(),
                    "accepted PFCS payload byte {index} for {builder:#010x}"
                );
            }
        }
        let mut channel = [0; 16];
        channel[0] = 2;
        assert!(
            check_notification(0x8000_5b60, &channel).is_err(),
            "accepted channel 2 in startup parser"
        );
        channel[0] = 1;
        channel[1] = 4;
        assert!(
            check_notification(0x8000_5b60, &channel).is_err(),
            "accepted wrong transition"
        );
        channel[1] = 3;
        for index in 2..16 {
            let mut wrong = channel;
            *wrong.get_mut(index).context("short payload")? = 1;
            assert!(
                check_notification(0x8000_5b60, &wrong).is_err(),
                "accepted channel tail byte {index}"
            );
        }
        Ok(())
    }

    #[test]
    fn notification_parser_rejects_bad_level_and_fixed_payloads()
    -> Result<(), Box<dyn std::error::Error>> {
        for builder in [0x8000_5560, 0x8000_6860] {
            let mut wrong = [0; 16];
            wrong[0] = 2;
            assert!(
                check_notification(builder, &wrong).is_err(),
                "accepted FM level 2 for {builder:#010x}"
            );
        }
        for builder in [0x8000_6560, 0x8000_66a0] {
            let mut wrong = [0; 16];
            wrong[0] = 3;
            assert!(
                check_notification(builder, &wrong).is_err(),
                "accepted tone level 3 for {builder:#010x}"
            );
        }
        let fixed = 3000_u128.to_le_bytes();
        for builder in [0x8000_5be0, 0x8000_5c20] {
            let mut wrong = fixed;
            *wrong.first_mut().context("short payload")? ^= 1;
            assert!(
                check_notification(builder, &wrong).is_err(),
                "accepted wrong fixed payload for {builder:#010x}"
            );
        }
        for builder in [
            0x8000_5b20,
            0x8000_5c60,
            0x8000_5ca0,
            0x8000_6020,
            0x8000_6060,
        ] {
            let mut wrong = [0; 16];
            wrong[15] = 1;
            assert!(
                check_notification(builder, &wrong).is_err(),
                "accepted nonzero payload for {builder:#010x}"
            );
        }
        for builder in [0x8000_60a0, 0x8000_60e0] {
            let mut wrong = [0; 16];
            wrong[0] = 2;
            assert!(
                check_notification(builder, &wrong).is_err(),
                "accepted mode two flag 2 for {builder:#010x}"
            );
            for index in 1..16 {
                let mut wrong = [0; 16];
                *wrong.get_mut(index).context("short payload")? = 1;
                assert!(
                    check_notification(builder, &wrong).is_err(),
                    "accepted mode two padding byte {index} for {builder:#010x}"
                );
            }
        }
        for builder in [0x8000_3e40, 0x8000_3ec0] {
            let mut wrong = [0; 16];
            wrong[0] = 2;
            assert!(
                check_notification(builder, &wrong).is_err(),
                "accepted DV flag 2 for {builder:#010x}"
            );
        }
        assert!(
            check_notification(0x8000_3d40, &[0; 15]).is_err(),
            "accepted short payload"
        );
        assert!(
            check_notification(0x8000_3d40, &[0; 17]).is_err(),
            "accepted long payload"
        );
        Ok(())
    }

    #[test]
    fn notification_parser_rejects_arbitrary_builders() -> Result<(), Box<dyn std::error::Error>> {
        let mut payload = [0; 16];
        for builder in [0x8000_3d40, 0x8000_3dc0] {
            for adjacent in [builder + 1, builder + 4] {
                assert!(
                    check_notification(adjacent, &payload).is_err(),
                    "accepted adjacent builder {adjacent:#010x}"
                );
            }
        }
        for builder in [0x8000_5d60, 0x8000_5da0] {
            payload[0] = 2;
            for adjacent in [builder + 1, builder + 4] {
                assert!(
                    check_notification(adjacent, &payload).is_err(),
                    "accepted adjacent PFCS builder {adjacent:#010x}"
                );
            }
        }
        for builder in [0x8000_3e40, 0x8000_3ec0] {
            assert!(
                check_notification(builder + 4, &[0; 16]).is_err(),
                "accepted adjacent DV builder for {builder:#010x}"
            );
        }
        for builder in [
            0,
            0x8000_3d41,
            0x8000_5d64,
            0x8000_5b64,
            0x8000_5564,
            0x8000_6864,
            0x8000_6564,
            0x8000_66a4,
            0x8000_5be4,
            0x8000_5c24,
            0x8000_6361,
            0x8000_6364,
        ] {
            check(
                check_notification(builder, &[0; 16]).is_err(),
                "accepted arbitrary builder",
            )?;
        }
        Ok(())
    }
}
