// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Follow the guest scheduler. The interpreter supplies every branch
//! target, including the entry loaded from the selected stack frame.

use super::{Cpu, dispatch, tasks};
use anyhow::{Context as _, Result, ensure};

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Handoff {
    pub(in crate::dsp) index: usize,
    pub(in crate::dsp) ready: u32,
    pub(in crate::dsp) stack: u32,
    pub(in crate::dsp) wait: Option<Wait>,
}

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Wait {
    pub(in crate::dsp) mailbox: u32,
    pub(in crate::dsp) saved: u32,
}

impl Cpu {
    pub(super) fn switch_task(&mut self, save_to: u32, dp: u32) -> Result<Handoff> {
        self.until(0x1182_5d40)?;
        let incoming = self.regs.read(true, 4)?;
        let sp = self.regs.read(true, 15)?;
        ensure!(
            self.regs.read(false, 4)? == save_to && incoming != save_to,
            "invalid DSP switch arguments"
        );
        let ready = u32::try_from(self.memory.load(tasks::READY, 4)?)?;
        self.until(0x1182_5d80)?;
        let restored_sp = self.regs.read(true, 15)?;
        ensure!(
            self.memory.load(save_to, 4)? + 48 == u64::from(sp)
                && self.memory.load(incoming, 4)? == u64::from(restored_sp),
            "DSP switch did not exchange stack pointers"
        );
        self.until(0x1182_7140)?;
        self.until(0x1182_8a80)?;
        self.until(0x1182_8a94)?;
        // Issue the branch through B2 and its five delay slots. Do
        // not run forward looking for an expected task entry address.
        self.issue()?;
        self.issue()?;
        self.retire()?;
        let index = dispatch::restored(self)?;
        let task = self.progress.tasks.get(index).context("missing DSP task")?;
        ensure!(
            incoming == task.record + 16
                && restored_sp == task.sp
                && self.regs.read(true, 14)? == dp
                && self.memory.load(tasks::READY, 4)? == u64::from(ready),
            "wrong DSP frame or ready mask at task {index}"
        );
        Ok(Handoff {
            index,
            ready,
            stack: self.regs.read(true, 15)?,
            wait: None,
        })
    }

    pub(super) fn wait_call(&mut self, index: usize) -> Result<(u32, u32)> {
        self.until(0x1182_1cc0)?;
        let task = self.progress.tasks.get(index).context("missing DSP task")?;
        let result = self.regs.read(true, 4)?;
        let mailbox = self.regs.read(false, 4)?;
        ensure!(
            self.regs.read(false, 6)? == u32::MAX
                && result >= task.base
                && result
                    .checked_add(4)
                    .is_some_and(|end| end <= task.base + task.size),
            "invalid DSP task {index} wait arguments"
        );
        Ok((task.record + 16, mailbox))
    }

    pub(super) fn schedule(&mut self) -> Result<()> {
        let dp = self.regs.read(true, 14)?;
        self.until(0x1182_3dc0)?;
        tasks::check_queues(&self.memory, &self.progress.tasks, &[])?;
        let mut current = self.switch_task(0x1183_e5ac, dp)?;
        let mut blocked = Vec::new();
        while matches!(self.pc, 0x1180_f420 | 0x1182_5540 | 0x1182_5840) {
            let index = current.index;
            let (save_to, mailbox) = self.wait_call(index)?;
            blocked.push(index);
            let next = self.switch_task(save_to, dp)?;
            let head = dispatch::suspended(self, index, &blocked)?;
            ensure!(
                mailbox.checked_add(0x38) == Some(head),
                "DSP task {index} joined the wrong wait queue"
            );
            current.wait = Some(Wait {
                mailbox,
                saved: u32::try_from(self.memory.load(save_to, 4)?)?,
            });
            self.progress.handoffs.push(current);
            current = next;
        }
        self.progress.handoffs.push(current);
        // An overlay may put a different entry first. Preserve the
        // verified dispatch and leave an unfamiliar body unexecuted.
        if self.pc == 0xc203_5ae0 {
            self.until(0xc203_7480)?;
            self.until(0x8000_2000)?;
            self.progress.headers = Some(self.prepare_mailboxes()?);
            self.progress.config_bytes = self.configuration()?;
            self.until(0x8000_23a6)?;
            let post = self.post()?;
            self.return_to_sender(&post)?;
            self.progress.post = Some(post);
            self.progress.resources = Some(self.resources()?);
        }
        Ok(())
    }
}
