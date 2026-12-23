// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Follow the remaining priority-1 tasks after device setup. The
//! first idle callback can sleep only after its shared flag becomes 1.

use super::{Cpu, LOCK, RETURN, SWI_LOCK, SWI_READY, fetch, tasks, word};
use crate::dsp::reset::engine::{
    dispatch,
    schedule::{Handoff, Wait},
};
use anyhow::{Context as _, Result, ensure};

// Byte offsets from LOCK for the active task record and live task count.
const ACTIVE: u32 = LOCK + 16;
const LIVE: u32 = LOCK + 12;
// Byte address of task 3's mailbox and the IDLE instruction PC.
const MAILBOX: u32 = 0x1183_a308;
pub(super) const IDLE: u32 = 0x8000_8d10;

// Restrict stores to the four participating stacks, the mailbox
// sentinel, task records, priority-1 head and scheduler globals.
const fn task_store(address: u32) -> bool {
    matches!(address,
        0x1183_6260..0x1183_6660
        | 0x1183_8260..0x1183_8660
        | 0x1183_8a60..0x1183_9260
        | 0x1183_a340..0x1183_a348
        | 0x1183_a438..0x1183_a450
        | 0x1183_a51c..0x1183_a538
        | 0x1183_a5b4..0x1183_a5cc
        | 0x1183_a658..0x1183_a660
        | 0x1183_a6d4..0x1183_a6ec)
}

impl Cpu {
    // The common task return removes the active record and requests
    // a reschedule. A terminated record links to itself (state 3).
    // Unlike a mailbox waiter (state 2), it has no pending wait node.
    fn exit_task(&mut self, index: usize, unavailable: &mut Vec<usize>) -> Result<Handoff> {
        let task = self
            .progress
            .tasks
            .get(index)
            .context("missing exiting DSP task")?;
        let record = task.record;
        let live = word(&self.memory, LIVE)?;
        let dp = self.regs.read(true, 14)?;
        ensure!(
            self.pc == RETURN
                && self.regs.read(true, 3)? == RETURN
                && self.regs.read(true, 15)? == task.sp + 64
                && self.memory.load(LOCK, 2)? == 0
                && word(&self.memory, ACTIVE)? == record
                && word(&self.memory, record + 20)? == 1,
            "invalid DSP task {index} exit"
        );
        while (RETURN..0x1182_3d94).contains(&self.pc) {
            self.issue()?;
        }
        ensure!(
            self.pc == 0x1182_71a0
                && self.regs.read(true, 3)? == 0x1182_3d94
                && self.regs.read(false, 4)? == record
                && self.regs.csr & 1 == 0
                && self.memory.load(LOCK, 2)? == 1
                && word(&self.memory, LOCK + 8)? == 1
                && word(&self.memory, ACTIVE + 4)? == 0,
            "DSP task {index} did not request a switch"
        );
        self.until(0x1182_6140)?;
        ensure!(
            self.regs.read(true, 3)? == 0x1182_3daa
                && self.regs.read(false, 4)? == 0
                && self.regs.csr & 1 != 0
                && word(&self.memory, LIVE)?.checked_add(1) == Some(live)
                && word(&self.memory, record + 20)? == 3
                && word(&self.memory, record + 24)? == 0
                && word(&self.memory, record)? == record
                && word(&self.memory, record + 4)? == record,
            "DSP task {index} did not terminate"
        );
        unavailable.push(index);
        tasks::check_queues(&self.memory, &self.progress.tasks, unavailable)?;
        self.exited.push(index);
        self.switch_task(record + 16, dp)
    }

    pub(super) fn idle_callback(&mut self) -> Result<()> {
        ensure!(
            word(&self.memory, 0x1183_d548)? == 2,
            "unexpected DSP idle callback count"
        );
        self.until(0x1182_5ff4)?;
        ensure!(
            self.regs.read(false, 3)? == 0x8000_8ce0 && self.regs.read(false, 10)? == 0,
            "unknown DSP idle callback"
        );
        self.issue()?;
        self.issue()?;
        ensure!(
            self.pc == 0x8000_8ce0 && self.regs.read(true, 3)? == 0x1182_5ffc,
            "wrong DSP idle callback link"
        );
        self.until(0x1182_2e00)?;
        self.until(0x1182_2e2c)?;
        ensure!(
            self.regs.read(true, 1)? == 0 && self.regs.read(true, 0)? == 1,
            "unsupported DSP idle work"
        );
        self.until(0x8000_8d08)?;
        ensure!(
            self.memory.load(0x8000_a7d0, 1)? == 1
                && self.regs.read(false, 0)? == 1
                && self.regs.read(false, 2)? == 0x1182_5ffc,
            "DSP idle flag or return link mismatch"
        );
        // Both branches must be disabled. A taken branch can leave the
        // PC at IDLE with a delayed transfer still in the pipeline.
        self.issue()?;
        self.issue()?;
        self.check_loop_entry()?;
        self.check_idle()
    }

    pub(super) fn check_idle(&self) -> Result<()> {
        let idle = fetch(&self.memory.bytes, self.pc)?;
        ensure!(
            self.pc == IDLE && idle.bits == 0x0001_e000 && !idle.short && !idle.parallel,
            "missing DSP IDLE"
        );
        Ok(())
    }

    pub(in crate::dsp::reset::engine) fn idle_task(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        ensure!(
            self.completion.is_none() && self.signals.is_none() && self.exited.is_empty(),
            "unexpected DSP interrupt or signal before task exit"
        );
        let start = self.memory.changes.len();
        let mut unavailable = self
            .progress
            .handoffs
            .iter()
            .filter_map(|task| task.wait.as_ref().map(|_| task.index))
            .collect::<Vec<_>>();
        tasks::check_queues(&self.memory, &self.progress.tasks, &unavailable)?;
        let mut third = self.exit_task(0, &mut unavailable)?;
        ensure!(
            third.index == 3 && third.ready == 3 && self.pc == 0x1182_6ba0,
            "unexpected DSP task after startup"
        );
        let dp = self.regs.read(true, 14)?;
        let (save, mailbox) = self.wait_call(third.index)?;
        ensure!(mailbox == MAILBOX, "unexpected DSP task 3 mailbox");
        let fifth = self.switch_task(save, dp)?;
        unavailable.push(third.index);
        ensure!(
            dispatch::suspended(self, third.index, &unavailable)? == mailbox + 0x38
                && fifth.index == 5
                && fifth.ready == 3
                && self.pc == 0x1182_8220,
            "unexpected DSP switch after mailbox wait"
        );
        third.wait = Some(Wait {
            mailbox,
            saved: word(&self.memory, save)?,
        });
        self.issue()?; // Task 5 consists of BNOP B3,5.
        let idle = self.exit_task(fifth.index, &mut unavailable)?;
        ensure!(
            idle.index == 6 && idle.ready == 1 && self.pc == 0x1182_8ce0,
            "DSP idle task did not start"
        );
        self.idle_callback()?;
        tasks::check_queues(&self.memory, &self.progress.tasks, &unavailable)?;
        ensure!(
            self.regs.csr & 1 != 0
                && self.regs.ier & 0x102 == 0x102
                && self.memory.load(LOCK, 2)? == 0
                && self.memory.load(SWI_LOCK, 2)? == 0
                && word(&self.memory, SWI_READY)? == 0
                && word(&self.memory, LOCK + 8)? == 0
                && word(&self.memory, ACTIVE)? == word(&self.memory, tasks::HEADS)?
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .all(|&(a, _)| task_store(a)),
            "unexpected DSP state at IDLE"
        );
        self.progress.handoffs.extend([third, fifth, idle]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::before_exit;
    use super::*;
    use crate::dsp::reset::{packet::BASE, prefix::Trace};

    #[test]
    fn exit_masks_the_departing_priority_and_idle_tests_both_flags()
    -> Result<(), Box<dyn std::error::Error>> {
        // ANDN.S1 A7,A6,A4 then compact CMPEQ 1,B5,B1 and CMPEQ 1,B4,B0.
        // Use distinct values to catch a comparison that overwrites B0.
        let packet = [0x0218_edb0_u32, 0x2227_2aa7, 0, 0, 0, 0, 0, 0xe040_0000];
        let code: Vec<_> = packet.into_iter().flat_map(u32::to_le_bytes).collect();
        for (first, second) in [(1, 0), (0, 1), (1, 1), (2, 3)] {
            let mut cpu = Cpu::start(
                &code,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 7, 0b1011)?;
            cpu.regs.write(false, 6, 0b0110)?;
            cpu.regs.write(true, 5, first)?;
            cpu.regs.write(true, 4, second)?;
            cpu.until(BASE + 8)?;
            assert_eq!(cpu.regs.read(false, 4)?, 0b1001);
            assert_eq!(cpu.regs.read(true, 1)?, u32::from(first == 1));
            assert_eq!(cpu.regs.read(true, 0)?, u32::from(second == 1));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn termination_and_wait_leave_only_the_idle_task_ready()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = before_exit()?;
        assert_eq!(cpu.pc, RETURN);
        assert_eq!(word(&cpu.memory, tasks::READY)?, 3);
        assert_eq!(word(&cpu.memory, LIVE)?, 7);
        let start = cpu.progress.packets;
        let stores = cpu.memory.changes.len();
        cpu.idle_task()?;
        assert_eq!(cpu.progress.packets - start, 758);
        assert_eq!(cpu.memory.changes.len() - stores, 604);
        assert_eq!(cpu.pc, IDLE);
        assert_eq!(cpu.regs.read(true, 15)?, 0x1183_9238);
        assert_eq!(word(&cpu.memory, tasks::READY)?, 1);
        assert_eq!(word(&cpu.memory, ACTIVE)?, 0x1183_a600);
        assert_eq!(word(&cpu.memory, LIVE)?, 5);
        assert_eq!(cpu.exited, [0, 5]);
        for (task, state) in cpu.progress.tasks.iter().zip([3, 2, 2, 2, 2, 3, 1]) {
            assert_eq!(word(&cpu.memory, task.record + 20)?, state);
        }
        let handoffs = &cpu.progress.handoffs;
        assert_eq!(
            handoffs.iter().map(|h| h.index).collect::<Vec<_>>(),
            [2, 4, 1, 0, 3, 5, 6]
        );
        let wait = handoffs
            .get(4)
            .and_then(|task| task.wait.as_ref())
            .context("missing task 3 wait")?;
        assert_eq!(wait.mailbox, MAILBOX);
        assert_eq!(wait.saved, 0x1183_8588);
        assert_eq!(word(&cpu.memory, 0x1183_eb6c)?, 1);
        assert_eq!(cpu.signals, None);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn reject_missing_exit_stores_wrong_mailbox_and_false_sleep()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = before_exit()?;
        for (address, width, value) in [
            (0x1182_3d88, 4, 1),           // remove the terminal status store, keep the call
            (0x1182_71c6, 2, 0x0c6e),      // remove the live-count decrement
            (0x1183_ec28, 4, 0x1183_a258), // redirect task 3 to the worker mailbox
            (0x1183_d540, 4, 0x8000_8cf4), // skip the idle callback's setup
            (0x1183_d548, 4, 0),           // empty idle callback table
            (0x8000_a7d0, 1, 0),           // sleep disabled
            (0x8000_8d08, 4, 0x310),       // make the delayed branch unconditional
            (IDLE, 4, 0),
        ] {
            let mut cpu = base.clone();
            cpu.memory.store(address, width, value)?;
            assert!(
                cpu.idle_task().is_err(),
                "accepted damaged DSP exit or idle path at {address:#010x}"
            );
        }
        Ok(())
    }
}
