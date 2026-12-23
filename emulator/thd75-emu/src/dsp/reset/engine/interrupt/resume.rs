// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Follow the scheduler on both sides of the interrupt-driven publication.
//! The interrupted task cannot return through IRP until the higher-priority
//! receiver has consumed all three deferred messages and blocked again.

mod concurrent;
pub(super) mod live;

use super::{Cpu, LOCK, Post, SWI_LOCK, SWI_READY, tasks, word};
use crate::dsp::reset::engine::{Registers, dispatch};
use anyhow::{Context as _, Result, ensure};

// Byte offset from LOCK for the active task record and the receive and
// post-wait entry PCs.
const ACTIVE: u32 = LOCK + 16;
const RECEIVE: u32 = 0x1182_1cc0;
const NEXT_WAIT: u32 = 0x1180_f46c;

impl Cpu {
    // The startup post ran with priority 1 ready. At the idle
    // interrupt only priority 0 remains, plus the awakened receiver.
    pub(super) fn receiver_ready(&self, post: &Post) -> Result<u32> {
        let task = self
            .progress
            .tasks
            .get(post.receiver)
            .context("unknown DSP receiver")?;
        let (_, idle) = self.interrupted_task()?;
        ensure!(idle == 1 && task.priority == 4, "wrong DSP wake priorities");
        Ok(idle | (1 << task.priority))
    }

    fn interrupted_task(&self) -> Result<(u32, u32)> {
        let current = self
            .progress
            .handoffs
            .last()
            .context("missing interrupted task")?;
        let task = self
            .progress
            .tasks
            .get(current.index)
            .context("unknown interrupted task")?;
        ensure!(current.wait.is_none(), "interrupted DSP task was blocked");
        Ok((task.record, current.ready))
    }

    fn unlock_receiver(
        &mut self,
        post: &Post,
        prior: &Registers,
        expected: u32,
        before: u32,
    ) -> Result<()> {
        let (sender, ready) = self.interrupted_task()?;
        let rx = self
            .progress
            .tasks
            .get(post.receiver)
            .context("unknown DSP receiver")?;
        ensure!(
            before & ready == ready
                && before & (1 << rx.priority) == 0
                && before | (1 << rx.priority) == expected
                && expected.checked_ilog2() == Some(rx.priority),
            "invalid DSP receiver ready mask"
        );
        let (link, masked) = if self.completion == Some(super::Completion::Command) {
            (0x1182_39c8, 1 << 9)
        } else {
            (0x1182_3b44, 0)
        };
        self.until(link)?;
        ensure!(
            self.regs.read(true, 3)? == link && self.regs.ier == prior.ier & !masked,
            "DSP software interrupt did not return to the dispatcher"
        );
        self.until(0x1182_7d80)?;
        ensure!(
            self.regs.ier == prior.ier
                && self.regs.read(false, 4)? == 0
                && self.memory.load(SWI_LOCK, 2)? == 0
                && word(&self.memory, SWI_READY)? == 0
                && self.memory.load(LOCK, 2)? == 1
                && word(&self.memory, LOCK + 8)? == 1
                && word(&self.memory, ACTIVE)? == sender,
            "missing deferred DSP task switch at interrupt exit"
        );
        self.until(0x1182_29a0)?;
        ensure!(
            self.regs.read(true, 3)? == 0x1182_610c,
            "wrong DSP scheduler caller"
        );
        self.until(0x1182_5d40)?;
        let frame = self
            .progress
            .handoffs
            .iter()
            .find(|handoff| handoff.index == post.receiver)
            .and_then(|handoff| handoff.wait.as_ref())
            .filter(|wait| wait.mailbox == post.mailbox)
            .context("missing suspended DSP receiver")?
            .saved;
        ensure!(
            word(&self.memory, LOCK + 8)? == 0
                && self.resume_post_receiver(sender, post.receiver, before, frame)? == expected,
            "DSP did not schedule the deferred receiver"
        );
        Ok(())
    }

    // A wakeup releases the waiting task directly. Each additional
    // post leaves one semaphore token for a subsequent receive.
    fn receive_deferred(&mut self, post: &Post, node: u32, remaining: &[u32]) -> Result<[u8; 24]> {
        let mut message = [0; 24];
        for (byte, addr) in message.iter_mut().zip(node + 8..) {
            *byte = u8::try_from(self.memory.load(addr, 1)?)?;
        }
        self.receive_message(post.mailbox, post.receiver, node, remaining, &message)?;
        ensure!(
            self.memory.load(LOCK, 2)? == 0
                && self.memory.load(post.mailbox + 0x34, 2)? == u64::try_from(remaining.len())?,
            "incorrect DSP receive semaphore or task lock"
        );
        Ok(message)
    }

    // INT9 posts a type 2 command. An audio block can post a type 1
    // ring service or a type 0 status. Each wakes the same receiver.
    pub(super) fn resume_single(
        &mut self,
        post: &Post,
        prior: &Registers,
        kind: u32,
    ) -> Result<()> {
        let _request = self.resume_request(post, prior, kind, 0x8000_69c0)?;
        Ok(())
    }

    pub(super) fn resume_request(
        &mut self,
        post: &Post,
        prior: &Registers,
        kind: u32,
        expected: u32,
    ) -> Result<[u8; 24]> {
        let ([node], [callback]) = self.check_queue(post, [kind])?;
        ensure!(
            callback == expected && self.memory.load(post.mailbox + 0x34, 2)? == 0,
            "incorrect DSP mailbox wakeup"
        );
        let expected = self.receiver_ready(post)?;
        let (_, before) = self.interrupted_task()?;
        self.unlock_receiver(post, prior, expected, before)?;
        self.receive_deferred(post, node, &[])
    }

    pub(super) fn resume_status(
        &mut self,
        post: &Post,
        prior: &Registers,
        channel: u8,
    ) -> Result<()> {
        self.resume_live_status(post, prior, [channel, 3], if channel == 1 { 3 } else { 4 })
    }

    pub(super) fn resume_live_status(
        &mut self,
        post: &Post,
        prior: &Registers,
        transition: [u8; 2],
        written: u32,
    ) -> Result<()> {
        let message = self.resume_request(post, prior, 0, 0x8000_5b60)?;
        let mut payload = [0; 16];
        payload[..2].copy_from_slice(&transition);
        ensure!(
            message[8..] == payload,
            "incorrect DSP channel notification"
        );
        let (_, count) = self.enqueue(&message, written)?;
        ensure!(count == 1, "incorrect DSP status count");
        self.block_receiver(post, prior)
    }

    // The receiver commands restart both countdowns. The two statuses
    // arrive in one interrupt. Task 2 gets the second immediately,
    // without an intervening switch back to the interrupted task.
    pub(super) fn resume_both_statuses(
        &mut self,
        post: &Post,
        prior: &Registers,
        sequence: u32,
    ) -> Result<()> {
        self.resume_pair(post, prior, sequence, [3, 3])
    }

    pub(super) fn resume_pair(
        &mut self,
        post: &Post,
        prior: &Registers,
        sequence: u32,
        values: [u8; 2],
    ) -> Result<()> {
        let ([a, b], builders) = self.check_queue(post, [0, 0])?;
        ensure!(
            builders == [0x8000_5b60; 2] && self.memory.load(post.mailbox + 0x34, 2)? == 1,
            "expected two DSP channel notifications"
        );
        let expected = self.receiver_ready(post)?;
        let (_, before) = self.interrupted_task()?;
        self.unlock_receiver(post, prior, expected, before)?;
        let first = self.receive_deferred(post, a, &[b])?;
        ensure!(
            first[8..] == (u128::from(values[0]) << 8).to_le_bytes(),
            "wrong DSP retune status A"
        );
        let (_, count) = self.enqueue(&first, sequence)?;
        self.until(RECEIVE)?;
        ensure!(
            count == 1
                && self.regs.read(false, 4)? == post.mailbox
                && self.regs.read(false, 6)? == u32::MAX,
            "DSP missed second status"
        );
        let second = self.receive_deferred(post, b, &[])?;
        ensure!(
            second[8..] == ((u128::from(values[1]) << 8) | 1).to_le_bytes(),
            "wrong DSP retune status B"
        );
        let (_, count) = self.enqueue(&second, sequence + 1)?;
        ensure!(count == 2, "DSP did not queue both channel statuses");
        self.block_receiver(post, prior)
    }

    pub(super) fn resume_service(&mut self, post: &Post, prior: &Registers) -> Result<()> {
        self.resume_single(post, prior, 1)?;
        self.until(0x1180_f748)?;
        self.until(0x1180_f7a4)
    }

    pub(super) fn resume_receiver(
        &mut self,
        post: &Post,
        nodes: [u32; 2],
        prior: &Registers,
    ) -> Result<[u32; 2]> {
        let ([first, second, third], builders) = self.queued(post, [0, 1, 0])?;
        ensure!(
            self.pc == 0x1181_4d4c
                && [first, second] == nodes
                && self.memory.load(post.mailbox + 0x34, 2)? == 2,
            "missing deferred DSP messages at software interrupt exit"
        );
        self.issue()?;
        ensure!(
            self.pc == 0x1182_7ae0
                && self.regs.read(true, 3)? == 0x1181_4d54
                && self.regs.read(false, 4)? == 0,
            "incorrect DSP software interrupt exit call"
        );
        self.until(0x1181_4d54)?;
        let expected = self.receiver_ready(post)?;
        let (_, before) = self.interrupted_task()?;
        self.unlock_receiver(post, prior, expected, before)?;
        let message = self.receive_deferred(post, first, &[second, third])?;
        let (_row, count) = self.enqueue(&message, post.count)?;
        self.until(RECEIVE)?;
        ensure!(
            self.regs.read(false, 4)? == post.mailbox
                && self.regs.read(false, 6)? == u32::MAX
                && count == 2,
            "DSP receiver did not request the second message"
        );
        let _service = self.receive_deferred(post, second, &[third])?;
        self.until(0x1180_f748)?;
        self.until(0x1180_f7a4)?;
        ensure!(
            word(&self.memory, post.ring)? == post.builder
                && self.regs.read(false, 5)? == post.builder,
            "DSP service skipped the original ring entry"
        );
        Ok([third, builders[2]])
    }

    pub(super) fn resume_interrupted(&mut self, prior: &Registers, third: u32) -> Result<()> {
        ensure!(
            self.pc == NEXT_WAIT,
            "missing DSP receive after publication"
        );
        // The third message arrives before unlock, but its ring entry
        // follows publication of the original startup reply.
        let post = self.progress.post.clone().context("missing DSP post")?;
        self.until(RECEIVE)?;
        ensure!(
            self.regs.read(false, 4)? == post.mailbox && self.regs.read(false, 6)? == u32::MAX,
            "DSP receiver did not request the audio notification"
        );
        let notification = self.receive_deferred(&post, third, &[])?;
        let (_, pending) = self.enqueue(&notification, 2)?;
        ensure!(pending == 2, "lost DSP audio notification");
        self.block_receiver(&post, prior)
    }

    pub(super) fn block_receiver(&mut self, post: &Post, prior: &Registers) -> Result<()> {
        self.block_receiver_with(post, prior, None)
    }

    pub(super) fn block_live_receiver(
        &mut self,
        post: &Post,
        prior: &Registers,
        worker: Option<&concurrent::Worker>,
    ) -> Result<()> {
        self.block_receiver_with(post, prior, worker)
    }

    fn block_receiver_with(
        &mut self,
        post: &Post,
        prior: &Registers,
        worker: Option<&concurrent::Worker>,
    ) -> Result<()> {
        let (sender, ready) = self.interrupted_task()?;
        let frame = word(&self.memory, sender + 16)?;
        self.until(RECEIVE)?;
        let mailbox = post.mailbox;
        let receiver = post.receiver;
        let rx = self
            .progress
            .tasks
            .get(receiver)
            .context("missing DSP receiver")?
            .record;
        ensure!(
            self.regs.read(false, 4)? == mailbox
                && self.regs.read(false, 6)? == u32::MAX
                && word(&self.memory, ACTIVE)? == rx,
            "DSP receiver waited on the wrong mailbox"
        );
        self.until(0x1182_5d40)?;
        if let Some(worker) = worker {
            self.finish_worker(post, worker, rx, sender, ready)?;
        } else {
            ensure!(
                word(&self.memory, ACTIVE)? == sender && word(&self.memory, tasks::READY)? == ready,
                "interrupted DSP task did not regain priority"
            );
            self.restore_task(rx, sender, frame)?;
        }
        let mut blocked = self.blocked_tasks(Some(receiver))?;
        blocked.push(receiver);
        ensure!(
            dispatch::suspended(self, receiver, &blocked)? == mailbox + 0x38,
            "DSP receiver did not rejoin the wait queue"
        );
        self.until(0x1182_610c)?;
        self.until(0x1182_7d88)?;
        ensure!(
            self.memory.load(LOCK, 2)? == 0,
            "DSP task lock was not released"
        );
        self.return_via_irp(prior)
    }
}
