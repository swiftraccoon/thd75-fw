// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Task 0 initializes the audio hardware and exits. Once task 6 sleeps,
//! schedule one synthetic frame at a time. The DSP dispatches through
//! ISTP and runs the audio and mailbox handlers before returning to idle.

mod audio;
mod buffers;
mod filters;
mod helpers;
mod idle;
mod last;
mod link;
pub(crate) use link::Link;
pub(super) use link::Signal;
mod middle;
mod output;
mod pcm;
mod processing;
mod resume;
mod samples;
mod stream;
pub(super) mod tail;
pub(super) mod vector;

use super::{
    Cpu, Registers, ddr, fetch,
    post::{Post, word},
    service::Publication,
    tasks,
};
use anyhow::{Result, ensure};
use idle::IDLE;

// Byte address of the 64-bit DSP completion gate.
const GATE: u32 = 0x1183_4560;
// Byte address of the 16-bit scheduler lock.
const LOCK: u32 = 0x1183_a6d4;
// Byte address of the 32-byte software interrupt record.
const SWI: u32 = 0x1183_a368;
// Byte address of the 16-bit software interrupt lock and its ready mask.
const SWI_LOCK: u32 = 0x1183_a418;
const SWI_READY: u32 = SWI_LOCK + 4;
// Byte address of the software interrupt list head.
const SWI_HEAD: u32 = 0x1183_a3b0;
// PC after the IDLE instruction where interrupt handlers resume.
const WAKING: u32 = IDLE + 4;
// Return PC of the task exit routine.
const RETURN: u32 = 0x1182_3d00;
// Byte address of the 20-byte ARM mailbox.
const ARM_MAILBOX: u32 = 0x8000_0080;

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Trigger {
    pub(in crate::dsp) deferred: Deferred,
    pub(in crate::dsp) publication: Publication,
    pub(in crate::dsp) info: [u8; 16],
    pub(in crate::dsp) notification: [u32; 2],
    pub(in crate::dsp) output: u32,
}

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Deferred {
    pub(in crate::dsp) groups: u32,
    pub(in crate::dsp) vector: u32,
    pub(in crate::dsp) callback: u32,
    pub(in crate::dsp) countdown: Vec<u8>,
    pub(in crate::dsp) links: Vec<u16>,
    pub(in crate::dsp) tx_links: Vec<u16>,
    pub(in crate::dsp) nonzero: usize,
    drained: u32,
    pub(in crate::dsp) source: u32,
    pub(in crate::dsp) nodes: [u32; 2],
    pub(in crate::dsp) builders: [u32; 2],
}

impl Cpu {
    // Follow task 0 through its return, even if INT8 is rerouted.
    pub(super) fn audio_startup(&mut self) -> Result<()> {
        ensure!(
            self.pc == ddr::TABLES_RETURN,
            "DSP startup tables did not return"
        );
        self.check_loop_entry()?;
        self.until(0xc203_5b88)?;
        ensure!(
            self.memory.load(GATE, 8)? == 0x0000_ffff_0000_0000,
            "incorrect initial DSP gate"
        );
        self.channel_setup()?;
        self.init_audio()?;
        self.middle_setup()?;
        self.until(0xc203_5ba8)?;
        self.setup_pins()?;
        self.clear_frames()?;
        self.configure_channels()?;
        let callback = self.start_stream()?;
        ensure!(
            callback == 0x1182_83a0 && self.pc == 0xc203_5e50,
            "unexpected DSP stream return or callback {callback:#010x}"
        );
        self.until(RETURN)?;
        self.check_loop_entry()?;
        ensure!(
            self.memory.load(GATE, 8)? == 0x0000_ffff_0000_0001
                && self.memory.load(LOCK, 2)? == 0
                && self.memory.load(SWI_LOCK, 2)? == 0
                && word(&self.memory, SWI_READY)? == 0
                && self.regs.read(true, 3)? == RETURN,
            "DSP completion gate was not armed"
        );
        self.progress.devices = Some((self.port.pins, self.delay_groups));
        Ok(())
    }

    // All calls run with scheduling locked. Check every byte of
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

    // The task stays locked through the two service posts and the
    // notification generated by the final audio call. Check both links
    // at every node and the exact sequence of message types.
    fn queued<const N: usize>(&self, post: &Post, kinds: [u32; N]) -> Result<([u32; N], [u32; N])> {
        ensure!(
            word(&self.memory, post.ring)? == post.builder
                && word(&self.memory, 0x1183_eb6c)? == post.count,
            "changed DSP ring before startup publication"
        );
        self.check_queue(post, kinds)
    }

    fn check_queue<const N: usize>(
        &self,
        post: &Post,
        kinds: [u32; N],
    ) -> Result<([u32; N], [u32; N])> {
        let mut nodes = [0; N];
        let mut builders = [0; N];
        self.check_nodes(post, &kinds, &mut nodes, &mut builders)?;
        Ok((nodes, builders))
    }

    fn check_nodes(
        &self,
        post: &Post,
        kinds: &[u32],
        nodes: &mut [u32],
        builders: &mut [u32],
    ) -> Result<()> {
        let ready = self.receiver_ready(post)?;
        self.check_nodes_ready(post, kinds, nodes, builders, ready)
    }

    fn check_nodes_ready(
        &self,
        post: &Post,
        kinds: &[u32],
        nodes: &mut [u32],
        builders: &mut [u32],
        ready: u32,
    ) -> Result<()> {
        let head = post.mailbox + 0x18;
        ensure!(
            kinds.len() == nodes.len() && nodes.len() == builders.len(),
            "wrong DSP queue size"
        );
        let mut previous = head;
        for ((node, builder), kind) in nodes.iter_mut().zip(builders).zip(kinds.iter().copied()) {
            *node = word(&self.memory, previous)?;
            ensure!(
                *node != head
                    && (0x1180_0000..=0x1183_ffe0).contains(node)
                    && (*node).is_multiple_of(4)
                    && word(&self.memory, *node + 4)? == previous
                    && word(&self.memory, *node + 8)? == kind,
                "unexpected deferred DSP message"
            );
            *builder = word(&self.memory, *node + 12)?;
            previous = *node;
        }
        ensure!(
            word(&self.memory, previous)? == head && word(&self.memory, head + 4)? == previous,
            "incomplete DSP message chain"
        );
        ensure!(
            self.memory.load(LOCK, 2)? == 1
                && word(&self.memory, tasks::READY)? == ready
                && word(&self.memory, LOCK + 8)? == 1,
            "DSP did not defer the ready receiver"
        );
        Ok(())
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
        let (deferred, interrupted) = self.completions(post, &[0; 144])?;
        let groups = self.progress.packets;
        let changes = self.memory.changes.len();
        ensure!(
            self.sample_calls()?.is_none(),
            "unexpected open DSP channel during startup"
        );
        let output = self.output_frame()?;
        ensure!(
            output == deferred.drained,
            "DSP overwrote the active TX buffer"
        );
        let notification = self.resume_receiver(post, deferred.nodes, &interrupted)?;
        let publication = self.publish(post, groups, changes, 1)?;
        let mut info = [0; 16];
        for (byte, addr) in info.iter_mut().zip(0x8000_010c..) {
            *byte = u8::try_from(self.memory.load(addr, 1)?)?;
        }
        self.resume_interrupted(&interrupted, notification[0])?;
        self.resume_idle()?;
        ensure!(
            self.signals == Some(2)
                && word(&self.memory, post.ring + 20)? == deferred.builders[0]
                && word(&self.memory, post.ring + 40)? == notification[1],
            "DSP lost the pending builder on interrupt return"
        );
        Ok(Trigger {
            deferred,
            publication,
            info,
            notification,
            output,
        })
    }

    fn enter_service(&mut self) -> Result<()> {
        self.until(0x1181_4c18)?;
        self.issue()?;
        ensure!(
            self.pc == 0x1182_9940 && self.regs.read(true, 3)? == 0x1181_4c1c,
            "incorrect interrupt-driven DSP service call"
        );
        Ok(())
    }

    fn completions(&mut self, post: &Post, frame: &[u32; 144]) -> Result<(Deferred, Registers)> {
        let groups = self.progress.packets;
        let callback = word(&self.memory, 0x1182_c670)?;
        ensure!(
            self.pc == IDLE && callback == 0x1182_83a0,
            "DSP stream not initialized"
        );
        let start = self.memory.changes.len();
        let mut countdown = Vec::new();
        let mut links = Vec::new();
        let mut tx_links = Vec::new();
        let mut nonzero = 0;
        // V1.03 loads a six into the gate. Follow the guest's branch
        // instead of assuming the sixth event always reaches service.
        for _ in 0..16 {
            let interrupted = self.regs;
            let transfer = self.transfer_frame(frame)?;
            let link = transfer.rx_link;
            links.push(link);
            tx_links.push(transfer.tx_link);
            nonzero += transfer.output.iter().filter(|&&value| value != 0).count();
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
                self.resume_idle()?;
                continue;
            }
            ensure!(count == 0 && gate == 0, "unexpected DSP countdown exit");
            let source = self.split_samples(link)?;
            self.until(0x8000_3000)?;
            self.enter_service()?;
            self.until(0x8000_4640)?;
            self.deferred_post(post, 1)?;
            self.until(0x1181_4c1c)?;
            let (nodes, builders) = self.queued(post, [0, 1])?;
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
            return Ok((
                Deferred {
                    groups: self.progress.packets - groups,
                    vector,
                    callback,
                    countdown,
                    links,
                    tx_links,
                    nonzero,
                    drained: transfer.source,
                    source,
                    nodes,
                    builders,
                },
                interrupted,
            ));
        }
        anyhow::bail!("DSP service not reached in 16 completions")
    }
}

pub(super) use vector::Completion;

#[cfg(test)]
mod tests;
