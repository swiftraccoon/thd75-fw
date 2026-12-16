// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A separate experiment starting from task 0's resource return. Execute
//! selected setup blocks, then enter through ISTP and let the DSP choose
//! the handler, software interrupt and mailbox service. We supply EDMA
//! completion events and the link register, never the service PC.

mod buffers;
pub(super) mod vector;

use super::{
    Cpu,
    post::{Post, word},
    tasks,
};
use anyhow::{Result, ensure};

const GATE: u32 = 0x1183_4560;
const LOCK: u32 = 0x1183_a6d4;
const SWI: u32 = 0x1183_a368;
const SWI_LOCK: u32 = 0x1183_a418;
const SWI_READY: u32 = SWI_LOCK + 4;
const SWI_HEAD: u32 = 0x1183_a3b0;
const RETURN: u32 = 0x1182_3d00;
const ARM_MAILBOX: u32 = 0x8000_0080;

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Trigger {
    pub(in crate::dsp) groups: u32,
    pub(in crate::dsp) vector: u32,
    pub(in crate::dsp) callback: u32,
    pub(in crate::dsp) countdown: Vec<u8>,
    pub(in crate::dsp) link: u16,
    pub(in crate::dsp) source: u32,
    pub(in crate::dsp) nodes: [u32; 2],
    pub(in crate::dsp) builders: [u32; 2],
}

impl Cpu {
    // The three blocks initialize counters, build buffer pointers and arm
    // the callback. The intervening hardware and worker setup is omitted.
    // Execute the real task epilogue up to, but excluding, its exit handler.
    fn prepare_completion(&mut self) -> Result<u32> {
        ensure!(self.pc == 0xc203_5af4, "unexpected DSP completion snapshot");
        self.check_loop_entry()?;
        self.pc = 0xc203_5b04;
        self.until(0xc203_5b88)?;
        ensure!(
            self.memory.load(GATE, 8)? == 0x0000_ffff_0000_0000,
            "incorrect initial DSP gate"
        );
        self.pc = 0xc203_5d24;
        self.until(0xc203_7430)?;
        self.check_outputs()?;
        let callback = self.register_completion()?;
        ensure!(
            callback == 0x1182_83a0,
            "unknown DSP completion callback {callback:#010x}"
        );
        self.pc = 0xc203_5e50;
        self.until(RETURN)?;
        ensure!(
            self.memory.load(GATE, 8)? == 0x0000_ffff_0000_0001
                && self.memory.load(LOCK, 2)? == 0
                && self.memory.load(SWI_LOCK, 2)? == 0
                && word(&self.memory, SWI_READY)? == 0
                && self.regs.read(true, 3)? == RETURN,
            "DSP completion gate was not armed"
        );
        Ok(callback)
    }

    // Both calls run with scheduling locked. Check every byte of
    // the copy from the interrupt stack before that stack is reused.
    fn deferred_post(&mut self, post: &Post, kind: u32) -> Result<()> {
        self.until(0x1182_2700)?;
        let record = self.regs.read(true, 4)?;
        let node = word(&self.memory, post.mailbox + 0x20)?;
        let slots = word(&self.memory, post.mailbox + 16)?;
        ensure!(
            self.regs.read(false, 4)? == post.mailbox
                && self.regs.read(false, 6)? == u32::MAX
                && self.regs.read(true, 15)?.checked_add(4) == Some(record)
                && (0x1180_0000..=0x1183_ffe0).contains(&node)
                && word(&self.memory, post.mailbox + 4)? == 24
                && word(&self.memory, record)? == kind
                && self.memory.load(LOCK, 2)? == 1
                && slots > 0,
            "invalid deferred DSP post"
        );
        let mut message = [0; 24];
        for (byte, addr) in message.iter_mut().zip(record..) {
            *byte = u8::try_from(self.memory.load(addr, 1)?)?;
        }
        self.copy_message(record, node + 8, &message, 0x1182_27c0)?;
        self.until(0x1182_3a00)?;
        ensure!(
            word(&self.memory, post.mailbox + 16)? == slots - 1
                && word(&self.memory, post.mailbox + 0x1c)? == node,
            "failed deferred DSP enqueue"
        );
        Ok(())
    }

    // Until the task lock is released, the scheduler can mark a task
    // ready but cannot resume it. Inspect both mailbox nodes in order.
    fn queued(&self, post: &Post) -> Result<([u32; 2], [u32; 2])> {
        let head = post.mailbox + 0x18;
        let first = word(&self.memory, head)?;
        let second = word(&self.memory, head + 4)?;
        let list =
            |node: u32| node.is_multiple_of(4) && (0x1180_0000..=0x1183_ffe0).contains(&node);
        ensure!(
            list(first)
                && list(second)
                && first != second
                && word(&self.memory, first)? == second
                && word(&self.memory, first + 4)? == head
                && word(&self.memory, second)? == head
                && word(&self.memory, second + 4)? == first
                && word(&self.memory, first + 8)? == 0
                && word(&self.memory, second + 8)? == 1,
            "unexpected deferred DSP messages"
        );
        let builders = [
            word(&self.memory, first + 12)?,
            word(&self.memory, second + 12)?,
        ];
        ensure!(
            self.memory.load(LOCK, 2)? == 1
                && word(&self.memory, tasks::READY)? == post.ready
                && word(&self.memory, LOCK + 8)? == 1
                && word(&self.memory, post.ring)? == post.builder
                && word(&self.memory, 0x1183_eb6c)? == post.count,
            "DSP did not defer the ready receiver"
        );
        Ok(([first, second], builders))
    }

    fn dispatch_completion(&mut self, callback: u32) -> Result<()> {
        self.until(callback)?;
        self.until(0x1182_4ca0)?;
        ensure!(
            self.regs.read(false, 4)? == SWI
                && self.memory.load(SWI_LOCK, 2)? == 1
                && self.memory.load(LOCK, 2)? == 1
                && word(&self.memory, SWI_READY)? == 0,
            "DSP completion bypassed the locked enqueue"
        );
        self.until(0x1182_39dc)?;
        ensure!(
            word(&self.memory, SWI_READY)? == 8
                && word(&self.memory, SWI_HEAD)? == SWI
                && word(&self.memory, SWI_HEAD + 4)? == SWI
                && word(&self.memory, SWI)? == SWI_HEAD
                && word(&self.memory, SWI + 4)? == SWI_HEAD
                && self.memory.load(SWI + 28, 2)? == 1,
            "missing priority 3 DSP software interrupt"
        );
        self.until(0x1182_3b3a)?;
        ensure!(
            self.regs.read(true, 5)? == word(&self.memory, SWI + 8)?
                && word(&self.memory, SWI_READY)? == 0
                && self.memory.load(SWI + 28, 2)? == 0
                && word(&self.memory, SWI_HEAD)? == SWI_HEAD
                && word(&self.memory, SWI_HEAD + 4)? == SWI_HEAD,
            "incorrect DSP software interrupt dispatch"
        );
        self.issue()?;
        self.issue()?;
        ensure!(
            self.pc == 0x1181_49a0 && self.regs.read(true, 3)? == 0x1182_3b44,
            "unknown DSP software interrupt callback"
        );
        Ok(())
    }

    pub(super) fn trigger(&mut self, post: &Post) -> Result<Trigger> {
        self.completions(post, 0x4400)
    }

    fn completions(&mut self, post: &Post, link: u16) -> Result<Trigger> {
        let groups = self.progress.packets;
        let callback = self.prepare_completion()?;
        let start = self.memory.changes.len();
        let mut countdown = Vec::new();
        // V1.03 loads a six into the gate. Follow the guest's branch
        // instead of assuming the sixth event always reaches service.
        for _ in 0..16 {
            let interrupted = self.regs;
            let vector = self.enter_completion(1, link)?;
            self.dispatch_completion(callback)?;
            self.until(0x1181_4b78)?;
            self.issue()?;
            self.retire()?;
            if self.pc == 0x1181_4b7c {
                self.deferred_post(post, 0)?;
            }
            self.until(0x1181_4b94)?;
            let count = u8::try_from(self.memory.load(GATE + 7, 1)?)?;
            countdown.push(count);
            let gate = self.memory.load(GATE + 5, 1)?;
            ensure!(
                self.regs.read(false, 12)? == u32::try_from(gate)?,
                "DSP countdown gate load mismatch"
            );
            if gate == 0xff {
                self.until(0x1181_4d54)?;
                self.finish_interrupt(&interrupted)?;
                continue;
            }
            ensure!(count == 0 && gate == 0, "unexpected DSP countdown exit");
            let source = self.split_samples(link)?;
            self.until(0x8000_3000)?;
            self.until(0x1181_4c18)?;
            self.issue()?;
            ensure!(
                self.pc == 0x1182_9940 && self.regs.read(true, 3)? == 0x1181_4c1c,
                "incorrect interrupt-driven DSP service call"
            );
            self.until(0x8000_4640)?;
            self.deferred_post(post, 1)?;
            self.until(0x1181_4c1c)?;
            let (nodes, builders) = self.queued(post)?;
            ensure!(
                self.completion == Some(Completion::Consumed)
                    && !self
                        .memory
                        .changes
                        .iter()
                        .skip(start)
                        .any(|&(a, _)| (ARM_MAILBOX..ARM_MAILBOX + 20).contains(&a)
                            || (post.ring..post.ring + 20).contains(&a)
                            || a == 0x8000_0118),
                "unexpected DSP publication during interrupt"
            );
            return Ok(Trigger {
                groups: self.progress.packets - groups,
                vector,
                callback,
                countdown,
                link,
                source,
                nodes,
                builders,
            });
        }
        anyhow::bail!("DSP service not reached in 16 completions")
    }
}

pub(super) use vector::Completion;

#[cfg(test)]
mod tests;
