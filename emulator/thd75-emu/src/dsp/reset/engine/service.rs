// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Separate two questions. Does the startup task queue a message and
//! get control back? What happens if the service call at 0x11814c18
//! runs with that queue? The second experiment supplies only the PC.

use super::{Cpu, builders::MAILBOX, post::Post, tasks};
use anyhow::{Context as _, Result, ensure};

const SERVICE_CALL: u32 = 0x1181_4c18;
const SEQUENCE: u32 = 0x8000_98a0;
const READY_FLAG: u32 = 0x8000_0118;
const NEXT_WAIT: u32 = 0x1180_f46c;

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Publication {
    pub(in crate::dsp) packet: [u8; 20],
    pub(in crate::dsp) groups: u32,
    pub(in crate::dsp) ready: u8,
}

impl Cpu {
    pub(super) fn return_to_sender(&mut self, post: &Post) -> Result<()> {
        let active = self.progress.handoffs.last().context("missing sender")?;
        let task = self
            .progress
            .tasks
            .get(active.index)
            .context("unknown sender")?;
        let sender = task.record;
        let ready = active.ready;
        let stack = active.stack;
        self.until(0x1182_1cc0)?;
        ensure!(
            self.regs.read(false, 4)? == post.mailbox && self.regs.read(false, 6)? == u32::MAX,
            "expected another DSP receive"
        );
        self.until(0x1182_5d40)?;
        ensure!(
            self.regs.read(true, 4)? == sender + 16
                && self.memory.load(tasks::READY, 4)? == u64::from(ready),
            "DSP sender did not regain priority"
        );
        self.until(0x1182_2a48)?;
        self.until(0x8000_23b8)?;
        self.until(0xc203_5aec)?;
        ensure!(
            self.regs.read(true, 15)?.checked_add(8) == Some(stack)
                && self.memory.load(0x1183_a6e4, 4)? == u64::from(sender)
                && self.writebacks == 1
                && self.loads.is_empty()
                && self.branches.is_empty()
                && self.link.is_none()
                && self.loop_start.is_none(),
            "incomplete DSP return to DDR"
        );
        Ok(())
    }

    // Read the whole stack record, including the unused tail which
    // the type-one producer deliberately leaves in place.
    fn request_service(&mut self, post: &Post) -> Result<()> {
        self.pc = SERVICE_CALL;
        self.issue()?;
        ensure!(
            self.pc == 0x1182_9940 && self.regs.read(true, 3)? == SERVICE_CALL + 4,
            "wrong DSP service call"
        );
        self.until(0x8000_4640)?;
        let sp = self.regs.read(true, 15)?;
        let record = sp.checked_sub(28).context("DSP service stack underflow")?;
        let mut message = [0; 24];
        for (byte, address) in message.iter_mut().zip(record..) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        message[..4].copy_from_slice(&1_u32.to_le_bytes());
        message[4..8].copy_from_slice(&0x8000_69c0_u32.to_le_bytes());
        self.until(0x1182_2700)?;
        let (_, rx, ready) = self.deliver(post.mailbox, record, &message)?;
        ensure!(
            rx == post.receiver && ready == post.ready,
            "different DSP receiver on service"
        );
        self.until(0x1180_f748)?;
        self.until(0x1180_f7a4)?;
        ensure!(
            self.regs.read(false, 5)? == post.builder,
            "incorrect DSP ring callback"
        );
        // The indirect B through A5 has five delay slots.
        for _ in 0..6 {
            self.issue()?;
        }
        ensure!(
            self.pc == post.builder && self.regs.read(true, 3)? == 0x1180_f7b8,
            "missed queued DSP builder"
        );
        Ok(())
    }

    pub(super) fn service(&mut self, post: &Post) -> Result<Publication> {
        let groups = self.progress.packets;
        let changes = self.memory.changes.len();
        let ready = u8::try_from(self.memory.load(READY_FLAG, 1)?)?;
        let flags = u8::try_from(self.memory.load(MAILBOX, 1)?)?;
        let sequence = u8::try_from(self.memory.load(SEQUENCE, 1)?)?;
        self.request_service(post)?;
        let before = self.memory.changes.len();
        self.until(0x1180_f7b8)?;
        let &[(MAILBOX, group), (second, command), (fourth, length)] = self
            .memory
            .changes
            .get(before..)
            .context("missing DSP builder stores")?
        else {
            anyhow::bail!("unexpected queued DSP builder stores");
        };
        ensure!(
            group & 0xf0 == flags & 0xf0
                && second == MAILBOX + 1
                && fourth == MAILBOX + 3
                && length <= 16,
            "invalid queued DSP header"
        );
        let start = self.memory.changes.len();
        self.until(0x1182_99e0)?;
        let payload = (MAILBOX + 4..).zip(post.payload);
        let commit = [
            (MAILBOX + 2, sequence),
            (SEQUENCE, sequence.wrapping_add(1)),
            (MAILBOX, group | 0x80),
        ];
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .take(19)
                .copied()
                .eq(payload.chain(commit))
                && self.writebacks == 2,
            "DSP payload or publication order mismatch"
        );
        let mut packet = [0; 20];
        packet[..4].copy_from_slice(&[group | 0x80, command, sequence, length]);
        packet[4..].copy_from_slice(&post.payload);
        self.until(0x1180_f8a4)?;
        self.signals = Some(0);
        self.until(NEXT_WAIT)?;
        let dp = self.regs.read(true, 14)?;
        let cursor = dp.checked_add(0x44).context("bad DSP data pointer")?;
        ensure!(
            self.signals == Some(2)
                && self.memory.load(cursor, 8)? == 0x0000_0001_0000_0001
                && self.memory.load(cursor + 8, 8)? == 0
                && !self
                    .memory
                    .changes
                    .iter()
                    .skip(changes)
                    .any(|&(addr, _)| addr == READY_FLAG),
            "incomplete DSP service or changed ARM ready flag"
        );
        for (addr, byte) in (MAILBOX..).zip(packet) {
            ensure!(
                self.memory.load(addr, 1)? == u64::from(byte),
                "DSP packet changed after publication"
            );
        }
        Ok(Publication {
            packet,
            groups: self.progress.packets - groups,
            ready,
        })
    }
}
