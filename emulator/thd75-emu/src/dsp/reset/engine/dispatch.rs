// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Validate first entry into each fresh DSP task and the previous task's
//! saved context when it leaves the ready queues to wait.

use super::{
    Cpu,
    tasks::{self, HEADS, READY},
};
use anyhow::{Context as _, Result, ensure};

const ACTIVE_TASK: u32 = 0x1183_a6e4;
const ACTIVE_QUEUE: u32 = 0x1183_a6e8;
const RESUME: u32 = 0x1182_2a48;

fn word(cpu: &Cpu, address: u32) -> Result<u32> {
    Ok(u32::try_from(cpu.memory.load(address, 4)?)?)
}

pub(super) fn restored(cpu: &Cpu) -> Result<usize> {
    // The highest set ready bit selects a queue. Its first link
    // resolves equal priorities independently of task table order.
    let ready = word(cpu, READY)?;
    ensure!(
        ready & !cpu.progress.ready == 0,
        "unexpected DSP ready mask {ready:#x}"
    );
    let priority = ready.checked_ilog2().context("no ready DSP task")?;
    ensure!(priority < 16, "invalid DSP ready priority {priority}");
    let head = HEADS + 8 * priority;
    let record = word(cpu, head)?;
    ensure!(
        word(cpu, ACTIVE_QUEUE)? == head && word(cpu, ACTIVE_TASK)? == record,
        "DSP dispatch disagrees with queue {priority}"
    );
    let (index, task) = cpu
        .progress
        .tasks
        .iter()
        .enumerate()
        .find(|(_, t)| t.record == record && t.priority == priority)
        .with_context(|| format!("unexpected DSP task {record:#010x} on queue {priority}"))?;
    ensure!(
        cpu.pc == task.entry && cpu.regs.read(true, 2)? == task.entry,
        "DSP task {index} entry mismatch"
    );
    ensure!(
        word(cpu, record + 16)? == task.sp
            && task.sp.checked_add(64) == Some(cpu.regs.read(true, 15)?)
            && cpu.regs.read(true, 3)? == 0x1182_3d00,
        "DSP task {index} stack or return address mismatch"
    );
    // check_frame verified the initial values before the trampoline
    // reused the stack. SP+8..+44 held A10:A11, B10:B11, A12:A13,
    // B12:B13 and A14:A15. SP+52 and SP+56 supplied A4 and B4.
    for (bank, pair) in [
        (false, 10),
        (true, 10),
        (false, 12),
        (true, 12),
        (false, 14),
    ] {
        ensure!(
            cpu.regs.read(bank, pair)? == 0 && cpu.regs.read(bank, pair + 1)? == 0,
            "DSP task {index} saved register mismatch at {}{pair}",
            if bank { 'B' } else { 'A' }
        );
    }
    ensure!(
        cpu.regs.read(false, 4)? == 0 && cpu.regs.read(true, 4)? == 0,
        "DSP task {index} argument mismatch"
    );
    ensure!(
        cpu.loads.is_empty() && cpu.branches.is_empty() && cpu.regs.csr & 1 != 0,
        "incomplete DSP task {index} handoff"
    );
    Ok(index)
}

/// Check the previous task's context at the next task's entry. The
/// observed wait queues contain a single stack-resident node each.
pub(super) fn suspended(cpu: &Cpu, index: usize, blocked: &[usize]) -> Result<u32> {
    ensure!(
        blocked.last() == Some(&index),
        "missing latest suspended DSP task {index}"
    );
    let task = cpu
        .progress
        .tasks
        .get(index)
        .context("unknown suspended DSP task")?;
    let record = task.record;
    ensure!(
        word(cpu, record + 20)? == 2 && word(cpu, ACTIVE_TASK)? != record,
        "DSP task {index} did not block"
    );
    let sp = word(cpu, record + 16)?;
    let node = word(cpu, record + 24)?;
    let end = task
        .base
        .checked_add(task.size)
        .context("DSP stack overflow")?;
    ensure!(
        sp.is_multiple_of(8)
            && sp >= task.base
            && sp.checked_add(52).is_some_and(|limit| limit <= node)
            && node.is_multiple_of(4)
            && node.checked_add(20).is_some_and(|limit| limit <= end),
        "DSP task {index} invalid saved frame or wait node"
    );
    ensure!(
        word(cpu, sp + 4)? == RESUME && word(cpu, sp + 48)? == RESUME,
        "DSP task {index} invalid resume address"
    );
    let head = word(cpu, node)?;
    let links = u64::from(node) | (u64::from(node) << 32);
    ensure!(
        head.is_multiple_of(4)
            && (head >= end || head.checked_add(8).is_some_and(|limit| limit <= task.base))
            && word(cpu, node + 4)? == head
            && word(cpu, node + 8)? == record
            && cpu.memory.load(head, 8)? == links,
        "DSP task {index} invalid wait links"
    );
    for other in &cpu.progress.tasks {
        ensure!(
            other.record == record || word(cpu, other.record + 24)? != node,
            "DSP task {index} wait node has multiple owners"
        );
    }
    tasks::check_queues(&cpu.memory, &cpu.progress.tasks, blocked)?;
    Ok(head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::engine::{Load, Trace, tasks::Task};

    const QUEUE: u32 = HEADS + 8 * 5;
    const RECORD: u32 = 0x1183_a484;
    const ENTRY: u32 = 0xc200_2000;
    const SP: u32 = 0x1183_6fb8;

    fn handoff() -> Result<Cpu> {
        let mut cpu = Cpu::start(&vec![0; 0x4_0000], &Trace::default())?;
        // Two tasks share the highest priority. The second record is
        // first on the queue, and a third task has a lower priority.
        for (record, priority, entry, sp) in [
            (RECORD - 76, 5, ENTRY + 32, SP - 0x400),
            (RECORD, 5, ENTRY, SP),
            (RECORD + 76, 1, ENTRY + 64, SP + 0x400),
        ] {
            cpu.progress.tasks.push(Task {
                record,
                priority,
                entry,
                sp,
                base: sp + 72 - 0x400,
                size: 0x400,
            });
        }
        cpu.progress.ready = 0x22;
        for (addr, value) in [
            (READY, 0x22),
            (QUEUE, RECORD),
            (RECORD + 16, SP),
            (ACTIVE_QUEUE, QUEUE),
            (ACTIVE_TASK, RECORD),
            (SP + 60, ENTRY),
            (SP + 64, 0x1182_3d00),
        ] {
            cpu.memory.store(addr, 4, u64::from(value))?;
        }
        // The restore trampoline has already reused the saved stack.
        for offset in (8..=48).step_by(4) {
            cpu.memory.store(SP + offset, 4, 0xabcd_1234)?;
        }
        cpu.pc = ENTRY;
        cpu.regs.write(true, 2, ENTRY)?;
        cpu.regs.write(true, 3, 0x1182_3d00)?;
        cpu.regs.write(true, 14, 0x1183_eb20)?;
        cpu.regs.write(true, 15, SP + 64)?;
        cpu.regs.csr = 3;
        Ok(cpu)
    }

    const SAVED: u32 = SP - 0xa0;
    const NODE: u32 = SAVED + 0x5c;
    const WAIT: u32 = 0x1183_a238;
    const LOWER: u32 = HEADS + 8;
    const NEXT: u32 = RECORD + 76;

    fn blocked() -> Result<Cpu> {
        let mut cpu = handoff()?;
        // Keep one task at each priority. The task at priority 5 has
        // blocked, and the one at priority 1 has just been restored.
        let _removed = cpu.progress.tasks.remove(0);
        for head in (HEADS..HEADS + 16 * 8).step_by(8) {
            cpu.memory.store(head, 4, u64::from(head))?;
            cpu.memory.store(head + 4, 4, u64::from(head))?;
        }
        for (address, value) in [
            (READY, 2),
            (LOWER, NEXT),
            (LOWER + 4, NEXT),
            (NEXT, LOWER),
            (NEXT + 4, LOWER),
            (NEXT + 16, SP + 0x400),
            (ACTIVE_TASK, NEXT),
            (ACTIVE_QUEUE, LOWER),
            (RECORD, QUEUE),
            (RECORD + 4, QUEUE),
            (RECORD + 16, SAVED),
            (RECORD + 20, 2),
            (RECORD + 24, NODE),
            (SAVED + 4, RESUME),
            (SAVED + 48, RESUME),
            (NODE, WAIT),
            (NODE + 4, WAIT),
            (NODE + 8, RECORD),
            (NODE + 16, 3),
            (WAIT, NODE),
            (WAIT + 4, NODE),
        ] {
            cpu.memory.store(address, 4, u64::from(value))?;
        }
        cpu.pc = ENTRY + 64;
        cpu.regs.write(true, 2, cpu.pc)?;
        cpu.regs.write(true, 15, SP + 0x400 + 64)?;
        Ok(cpu)
    }

    #[test]
    fn handoff_validates_both_the_new_task_and_the_previous_waiter()
    -> Result<(), Box<dyn std::error::Error>> {
        let cpu = blocked()?;
        assert_eq!(restored(&cpu)?, 1);
        assert_eq!(suspended(&cpu, 0, &[0])?, WAIT);
        assert_eq!(cpu.progress.ready, 0x22);
        assert!(suspended(&cpu, 1, &[1]).is_err(), "active task");
        assert!(suspended(&cpu, 2, &[2]).is_err(), "unknown task");
        Ok(())
    }

    #[test]
    fn each_suspension_excludes_exactly_the_accumulated_waiters()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = blocked()?;
        // The first suspended task shared priority 1 with NEXT. Its
        // removal leaves the ready mask and every other head unchanged.
        let earlier = RECORD - 76;
        cpu.progress.tasks.push(Task {
            record: earlier,
            priority: 1,
            entry: ENTRY + 32,
            base: SP + 72 - 0x800,
            size: 0x400,
            sp: SP - 0x400,
        });
        assert_eq!(suspended(&cpu, 0, &[2, 0])?, WAIT);
        for invalid in [&[][..], &[0], &[0, 2], &[2, 2, 0], &[2, 3, 0], &[2, 1, 0]] {
            assert!(
                suspended(&cpu, 0, invalid).is_err(),
                "accepted invalid history {invalid:?}"
            );
        }
        // A well-formed ready list containing an earlier waiter is
        // still wrong, even with the right head and the latest task gone.
        for (address, value) in [
            (NEXT, earlier),
            (earlier, LOWER),
            (earlier + 4, NEXT),
            (LOWER + 4, earlier),
        ] {
            cpu.memory.store(address, 4, u64::from(value))?;
        }
        assert_eq!(suspended(&cpu, 0, &[0])?, WAIT);
        assert!(
            suspended(&cpu, 0, &[2, 0]).is_err(),
            "earlier waiter still runnable"
        );
        Ok(())
    }

    #[test]
    fn suspended_frame_and_wait_node_must_fit_and_link_both_ways()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = blocked()?;
        for (address, invalid) in [
            (RECORD + 16, u32::MAX - 7),
            (RECORD + 16, SP - 0x400),
            (RECORD + 16, SAVED + 4),
            (RECORD + 20, 1),
            (RECORD + 24, SAVED + 48),
            (RECORD + 24, SP + 56),
            (RECORD + 24, u32::MAX - 3),
            (SAVED + 4, RESUME + 4),
            (SAVED + 48, RESUME + 4),
            (NODE, WAIT + 8),
            (NODE + 4, WAIT + 8),
            (NODE + 8, NEXT),
            (NEXT + 24, NODE),
            (WAIT, NEXT),
            (WAIT + 4, NEXT),
            (ACTIVE_TASK, RECORD),
            (QUEUE, RECORD),
            (QUEUE + 4, RECORD),
            (NEXT, NEXT),
            (NEXT + 4, NEXT),
            (READY, 0x22),
        ] {
            let original = cpu.memory.load(address, 4)?;
            cpu.memory.store(address, 4, u64::from(invalid))?;
            assert!(
                suspended(&cpu, 0, &[0]).is_err(),
                "accepted {address:#x}={invalid:#x}"
            );
            cpu.memory.store(address, 4, original)?;
        }
        // A self-linked node would satisfy the two reciprocal links
        // in isolation but has no external queue head.
        cpu.memory.store(NODE, 4, u64::from(NODE))?;
        cpu.memory.store(NODE + 4, 4, u64::from(NODE))?;
        assert!(suspended(&cpu, 0, &[0]).is_err(), "detached wait node");
        Ok(())
    }

    #[test]
    fn fresh_entry_follows_live_priority_and_queue_order() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = handoff()?;
        assert_eq!(restored(&cpu)?, 1);
        for mask in [0, 2, 0x23, 0x62, 0x1_0000] {
            cpu.memory.store(READY, 4, mask)?;
            assert!(restored(&cpu).is_err(), "accepted ready mask {mask:#x}");
        }
        for (addr, value) in [
            (ACTIVE_TASK, RECORD - 76),
            (ACTIVE_QUEUE, QUEUE - 8),
            (QUEUE, RECORD - 76),
            (RECORD + 16, SP + 8),
        ] {
            let mut cpu = handoff()?;
            cpu.memory.store(addr, 4, u64::from(value))?;
            assert!(restored(&cpu).is_err(), "accepted mismatch at {addr:#x}");
        }
        for invalid in [0, RECORD + 76] {
            let mut cpu = handoff()?;
            for addr in [QUEUE, ACTIVE_TASK] {
                cpu.memory.store(addr, 4, u64::from(invalid))?;
            }
            assert!(restored(&cpu).is_err(), "accepted record {invalid:#x}");
        }
        Ok(())
    }

    #[test]
    fn fresh_entry_checks_each_restored_register_and_pipeline_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = handoff()?;
        let saved = cpu.regs;
        for (bank, registers) in [
            (false, &[4, 10, 11, 12, 13, 14, 15][..]),
            (true, &[2, 3, 4, 10, 11, 12, 13, 15][..]),
        ] {
            for &reg in registers {
                cpu.regs.write(bank, reg, saved.read(bank, reg)? ^ 1)?;
                assert!(
                    restored(&cpu).is_err(),
                    "accepted bank {bank} register {reg}"
                );
                cpu.regs = saved;
            }
        }
        cpu.pc += 4;
        assert!(restored(&cpu).is_err(), "wrong entry");
        cpu.pc = ENTRY;
        cpu.regs.csr = 2;
        assert!(restored(&cpu).is_err(), "interrupts disabled");
        cpu.regs = saved;
        cpu.branch(ENTRY)?;
        assert!(restored(&cpu).is_err(), "pending branch");
        cpu.branches.clear();
        cpu.loads.push_back(Load {
            due: 1,
            bank: false,
            reg: 4,
            pair: false,
            value: 0,
        });
        assert!(restored(&cpu).is_err(), "pending load");
        cpu.clock = 1;
        cpu.retire()?;
        assert_eq!(restored(&cpu)?, 1);
        Ok(())
    }
}
