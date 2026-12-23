// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Each channel sends a type 3 message to task 1. Follow the same
//! scheduler, mailbox and callback table as the initial type 0 request.

use super::{Cpu, word};
use crate::dsp::reset::{engine::dispatch, memory::DDR_TABLE_PTR};
use anyhow::{Context as _, Result, ensure};

// Byte address of the worker mailbox and the channel callback PC.
const MAILBOX: u32 = 0x1183_a258;
const CALLBACK: u32 = 0xc203_83c0;

impl Cpu {
    pub(super) fn channel_message(&mut self, channel: u32) -> Result<()> {
        self.until(0x8000_8c22)?;
        let sp = self.regs.read(true, 15)?;
        let source = self.regs.read(false, 4)?;
        ensure!(
            sp.checked_add(4) == Some(source) && self.regs.read(true, 3)? == 0x1181_7600,
            "invalid DSP channel message source"
        );
        // The caller fills selected fields in a reused stack frame.
        // Preserve all 28 bytes, including the unused bytes of that frame.
        let mut message = [0; 32];
        message[..4].copy_from_slice(&3_u32.to_le_bytes());
        for (byte, address) in message.iter_mut().skip(4).zip(source..) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        self.pipeline(
            0x8000_8c44,
            2,
            3,
            &[(0x8000_8c32, 0x2c67), (0x8000_8c34, 0x01bd_1058)],
        )?;
        self.until(0x1182_2700)?;
        let record = self.regs.read(true, 4)?;
        ensure!(
            record.checked_add(36) == Some(sp)
                && word(&self.memory, record + 4)? & 3 == 3
                && self.memory.load(record + 18, 2)? == 4
                && self.memory.load(record + 20, 2)? == u64::from(channel)
                && self.regs.read(true, 3)? == 0x8000_8c64,
            "invalid DSP channel message"
        );
        let (_, receiver, _) = self.deliver(MAILBOX, record, &message)?;
        ensure!(receiver == 1, "unexpected DSP channel worker");
        self.channel_callback(channel)?;
        self.until(0x1182_1cc0)?;
        ensure!(
            self.regs.read(false, 4)? == MAILBOX && self.regs.read(false, 6)? == u32::MAX,
            "DSP channel worker did not wait again"
        );
        self.until(0x1182_5d40)?;
        let sender = self
            .progress
            .tasks
            .first()
            .context("missing DSP channel sender")?
            .record;
        let worker = self
            .progress
            .tasks
            .get(receiver)
            .context("missing DSP channel worker")?
            .record;
        self.restore_task(worker, sender, word(&self.memory, sender + 16)?)?;
        let mut blocked = self.unavailable_except(receiver);
        blocked.push(receiver);
        ensure!(
            dispatch::suspended(self, receiver, &blocked)? == MAILBOX + 0x38,
            "invalid DSP DDR wait queue after channel setup"
        );
        self.until(0x8000_8c64)?;
        self.until(0x1181_7600)?;
        ensure!(
            self.regs.read(true, 15)? == sp && self.regs.read(true, 3)? == self.pc,
            "DSP channel message did not return to task 0"
        );
        self.check_loop_entry()
    }

    fn channel_callback(&mut self, channel: u32) -> Result<()> {
        let sp = self.regs.read(true, 15)?;
        let payload = sp.checked_add(8).context("invalid DSP channel frame")?;
        self.until(0x1182_97a0)?;
        let table = word(&self.memory, DDR_TABLE_PTR)?;
        ensure!(
            self.regs.read(false, 4)? == 3
                && self.regs.read(true, 4)? == payload
                && word(
                    &self.memory,
                    table
                        .checked_add(12)
                        .context("invalid DSP callback table")?
                )? == CALLBACK,
            "invalid DSP channel callback slot"
        );
        self.until(0xc203_84b8)?;
        ensure!(
            self.regs.read(false, 3)? == CALLBACK,
            "wrong DSP channel callback target"
        );
        self.issue()?; // B A3
        self.issue()?; // NOP 5
        self.retire()?;
        ensure!(
            self.pc == CALLBACK
                && self.regs.read(false, 4)? == payload
                && self.regs.read(true, 3)? == 0x1182_58bc,
            "invalid DSP channel callback entry"
        );
        // Only this callback may touch the DDR scratch area. In V1.03
        // the two stub calls return without any additional DDR stores.
        let value = word(&self.memory, payload + 4)?;
        let first = self.memory.changes.len();
        self.ddr_scratch = true;
        let result = self.until(0x1182_58bc);
        self.ddr_scratch = false;
        result?;
        let slot = 0xc203_0008 + channel * 0xfe8;
        let fields = (slot + 4..)
            .zip(4_u16.to_le_bytes())
            .chain((slot..).zip(value.to_le_bytes()));
        ensure!(
            self.regs.read(true, 15)? == sp
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(first)
                    .copied()
                    .filter(|&(address, _)| address >= 0x8000_0000)
                    .eq(fields),
            "incorrect DSP channel callback stores"
        );
        self.check_loop_entry()
    }
}
