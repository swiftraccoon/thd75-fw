// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Check RTOS mailbox delivery for the outgoing ring and the DDR worker.
//! Each has its own record size and interprets the message type locally.

use super::{Cpu, Memory, Registers, fetch, tasks};
use anyhow::{Context as _, Result, ensure};

const RING: u32 = 0x8000_9800;
const RESUME: u32 = 0x1182_2a48;
const ACTIVE: u32 = 0x1183_a6e4;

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
fn check_ring(stores: &[(u32, u8)], cursor: u32, message: &[u8; 24]) -> Result<()> {
    let mut writes: [(u32, u8); 28] = stores
        .try_into()
        .context("expected 28 DSP ring byte writes")?;
    writes.sort_unstable();
    let counters = [cursor, cursor + 8]
        .into_iter()
        .flat_map(|addr| (addr..).zip(1_u32.to_le_bytes()));
    let row = (RING..).zip(message.iter().copied().skip(4));
    ensure!(
        writes.into_iter().eq(counters.chain(row)),
        "incorrect DSP ring entry or counters"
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
        let ready = word(&self.memory, tasks::READY)?;
        let queue = tasks::HEADS + rx.priority * 8;
        let others = self
            .progress
            .handoffs
            .iter()
            .filter_map(|h| (h.wait.is_some() && h.index != rx.index).then_some(h.index))
            .collect::<Vec<_>>();
        tasks::check_queues(&self.memory, &self.progress.tasks, &others)?;
        ensure!(
            ready == prior | (1 << rx.priority)
                && ready.checked_ilog2() == Some(rx.priority)
                && word(&self.memory, queue)? == rx.task
                && word(&self.memory, ACTIVE)? == rx.task
                && word(&self.memory, ACTIVE + 4)? == queue
                && word(&self.memory, rx.task + 20)? == 1
                && self.regs.read(false, 4)? == sender + 16
                && self.regs.read(true, 4)? == rx.task + 16,
            "invalid DSP post preemption"
        );
        let sp = self.regs.read(true, 15)?;
        let outgoing = self.regs;
        self.until(0x1182_5d80)?;
        let saved = word(&self.memory, sender + 16)?;
        ensure!(
            saved.checked_add(48) == Some(sp) && self.regs.read(true, 15)? == rx.saved,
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
                && self.regs.read(true, 15)? == rx.saved + 48
                && self.loads.is_empty()
                && self.branches.is_empty(),
            "DSP waiter did not resume"
        );
        check_frame(&self.memory, rx.saved, &self.regs)?;
        Ok(ready)
    }

    fn enqueue(&mut self, message: &[u8; 24]) -> Result<(u32, u32)> {
        self.until(0x1180_f920)?;
        let dp = self.regs.read(true, 14)?;
        let cursor = dp.checked_add(0x44).context("bad DSP data pointer")?;
        ensure!(
            self.memory.load(cursor, 8)? == 0 && word(&self.memory, cursor + 8)? == 0,
            "expected an empty DSP ring"
        );
        let start = self.memory.changes.len();
        self.until(0x1180_f46c)?;
        let ring = self.regs.read(true, 5)?;
        let writes = self
            .memory
            .changes
            .get(start..)
            .context("missing DSP ring writes")?;
        check_ring(writes, cursor, message)?;
        ensure!(
            ring == RING && word(&self.memory, cursor + 4)? == 0,
            "DSP ring address or read index changed"
        );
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
        let blocked = self
            .progress
            .handoffs
            .iter()
            .filter_map(|h| h.wait.as_ref().map(|_| h.index))
            .collect::<Vec<_>>();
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
        let resume = match width {
            24 => 0x1180_f494,
            32 => 0x1182_5874,
            _ => anyhow::bail!("unexpected DSP message length {width}"),
        };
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
        self.until(0x1182_1d30)?;
        let destination = self.regs.read(false, 5)?;
        let task = self
            .progress
            .tasks
            .get(rx.index)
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
                && word(&self.memory, mailbox + 16)? == slots
                && word(&self.memory, filled)? == filled
                && word(&self.memory, filled + 4)? == filled
                && word(&self.memory, free + 4)? == node
                && word(&self.memory, node)? == free,
            "DSP receiver did not return the mailbox slot"
        );
        Ok((node, rx.index, ready))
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
        let (ring, count) = self.enqueue(&message)?;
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

    #[test]
    fn waiter_follows_mailbox_links_and_saved_frame_instead_of_task_number() -> Result<()> {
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

    #[test]
    fn ring_requires_each_store_even_for_an_all_zero_payload() -> Result<()> {
        let mut message = [0; 24];
        message[4..8].copy_from_slice(&0x8000_55e0_u32.to_le_bytes());
        let cursor = 0x1183_eb64;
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
        check_ring(writes, cursor, &message)?;
        for index in 0..writes.len() {
            let old = writes.remove(index);
            assert!(
                check_ring(writes, cursor, &message).is_err(),
                "missing byte {index}"
            );
            writes.insert(index, (old.0, old.1 ^ 1));
            assert!(
                check_ring(writes, cursor, &message).is_err(),
                "wrong byte {index}"
            );
            *writes.get_mut(index).context("store")? = old;
        }
        writes.push((RING + 19, 0));
        assert!(check_ring(writes, cursor, &message).is_err(), "extra store");
        Ok(())
    }
}
