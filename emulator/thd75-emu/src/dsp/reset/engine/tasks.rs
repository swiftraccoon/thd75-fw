// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Cross-check the V1.03 DSP task records after their creation.
//! The list links, register frames and priorities are guest writes.
//! Nothing in this module dispatches or runs a task.

use super::{BASE, Memory};
use anyhow::{Context as _, Result, ensure};

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Task {
    pub(in crate::dsp) record: u32,
    pub(in crate::dsp) priority: u32,
    pub(in crate::dsp) entry: u32,
    pub(in crate::dsp) base: u32,
    pub(in crate::dsp) size: u32,
    pub(in crate::dsp) sp: u32,
}

const COUNT: u32 = 0x1183_d224;
const TABLE: u32 = 0x1183_a438;
const STRIDE: u32 = 76;
pub(super) const HEADS: u32 = 0x1183_a650;
pub(super) const READY: u32 = 0x1183_a6d8;
const FILL: u32 = 0xbebe_bebe;

fn word(memory: &Memory, address: u32) -> Result<u32> {
    Ok(u32::try_from(memory.load(address, 4)?)?)
}

// L2 and DDR both contain task code. Check the fetch packet layout
// without requiring the interpreter to support the entry instruction.
// A halfword boundary is sufficient only for a compact instruction.
fn entry_boundary(memory: &Memory, pc: u32) -> Result<bool> {
    if !pc.is_multiple_of(2)
        || !((BASE..0x1184_0000).contains(&pc) || (0xc200_0000..0xc20a_0000).contains(&pc))
        || (TABLE..READY + 4).contains(&pc)
        || (COUNT..COUNT + 4).contains(&pc)
    {
        return Ok(false);
    }
    let header = word(memory, (pc & !31) + 28)?;
    let slot = (pc & 31) / 4;
    if header >> 28 == 14 {
        Ok(slot < 7 && (pc.is_multiple_of(4) || header & (1 << (21 + slot)) != 0))
    } else {
        Ok(pc.is_multiple_of(4))
    }
}

impl Task {
    fn check_frame(&self, memory: &Memory) -> Result<()> {
        let sp = self.sp;
        // V1.03 fills the entire stack with BE, then overwrites sixteen
        // words in descending order from SP+64 through SP+4. The words
        // at SP and SP+68 are untouched. Check every byte, including
        // interior holes a check of just the two endpoints would miss.
        for address in (self.base..sp).step_by(8) {
            ensure!(
                memory.load(address, 8)? == 0xbebe_bebe_bebe_bebe,
                "missing stack fill at {address:#010x}"
            );
        }
        for offset in (0..72).step_by(4) {
            let expected = match offset {
                0 | 68 => FILL,
                4 => 0x1182_7140,
                48 => 0x1182_8a80,
                60 => self.entry,
                64 => 0x1182_3d00,
                _ => 0,
            };
            ensure!(
                word(memory, sp + offset)? == expected,
                "bad saved frame word at SP+{offset}"
            );
        }
        Ok(())
    }
}

// Each head is a two-link sentinel. Only follow links to a previously
// unvisited record, bounding all sixteen walks together by the task count.
// Checking adjacent pairs alone would also accept a disconnected cycle.
pub(super) fn check_queues(memory: &Memory, tasks: &[Task], blocked: &[usize]) -> Result<()> {
    // The guest can leave old links in a blocked task. Start at the
    // ready heads and require every other task to appear exactly once.
    let mut pending = tasks
        .iter()
        .enumerate()
        .filter_map(|(index, task)| (!blocked.contains(&index)).then_some(task))
        .collect::<Vec<_>>();
    ensure!(
        tasks.len() - pending.len() == blocked.len(),
        "unknown or repeated blocked DSP task"
    );
    let mut ready = 0;
    for priority in 0..16 {
        let head = HEADS + 8 * priority;
        let mut prev = head;
        let mut next = word(memory, head)?;
        if next != head {
            ready |= 1 << priority;
        }
        while next != head {
            let index = pending
                .iter()
                .position(|t| t.record == next)
                .with_context(|| {
                    format!("unknown, blocked or repeated task {next:#010x} on queue {priority}")
                })?;
            let task = pending.swap_remove(index);
            ensure!(
                task.priority == priority && word(memory, task.record + 4)? == prev,
                "invalid task {next:#010x} on queue {priority}"
            );
            prev = task.record;
            next = word(memory, task.record)?;
        }
        ensure!(
            word(memory, head + 4)? == prev,
            "bad tail on queue {priority}"
        );
    }
    ensure!(pending.is_empty(), "unreachable DSP task record");
    ensure!(
        word(memory, READY)? == ready,
        "DSP ready mask disagrees with queue heads"
    );
    Ok(())
}

pub(super) fn inspect(memory: &Memory, bytes: u32) -> Result<Vec<Task>> {
    let count = word(memory, COUNT)?;
    ensure!(
        (1..=7).contains(&count),
        "unexpected DSP task table length {count}"
    );
    let mut tasks = Vec::new();
    let mut total = 0;
    for i in 0..count {
        let record = TABLE + STRIDE * i;
        let priority = word(memory, record + 8)?;
        ensure!(
            priority < 16
                && word(memory, record + 12)? == 1 << priority
                && word(memory, record + 64)? == HEADS + 8 * priority,
            "invalid task {i} priority or queue"
        );
        let sp = word(memory, record + 16)?;
        let size = word(memory, record + 28)?;
        let base = word(memory, record + 32)?;
        let entry = word(memory, record + 40)?;
        ensure!(
            entry_boundary(memory, entry)?,
            "invalid task {i} entry {entry:#010x}"
        );
        let limit = base.checked_add(size).context("DSP stack overflow")?;
        ensure!(
            base >= BASE
                && limit <= 0x1184_0000
                && size >= 72
                && sp == limit - 72
                && base.is_multiple_of(8)
                && sp.is_multiple_of(8),
            "invalid task {i} stack"
        );
        ensure!(
            tasks
                .iter()
                .all(|t: &Task| base >= t.base + t.size || limit <= t.base),
            "overlapping task {i} stack"
        );
        let task = Task {
            record,
            priority,
            entry,
            base,
            size,
            sp,
        };
        task.check_frame(memory)
            .with_context(|| format!("invalid task {i} stack or frame"))?;
        tasks.push(task);
        total += size;
    }
    ensure!(total == bytes, "DSP stack fill length mismatch");
    // A later task can place its filled stack over an earlier entry.
    // Check every entry again once all stack extents are known.
    for task in &tasks {
        ensure!(
            tasks
                .iter()
                .all(|stack| !(stack.base..stack.base + stack.size).contains(&task.entry)),
            "DSP entry {:#010x} inside a task stack",
            task.entry
        );
    }
    check_queues(memory, &tasks, &[])?;
    Ok(tasks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: u32 = TABLE;
    const SECOND: u32 = TABLE + STRIDE;
    const QUEUE: u32 = HEADS + 8 * 3;
    const STACK: u32 = BASE + 0x800;
    const SIZE: u32 = 128;
    const SP: u32 = STACK + SIZE - 72;

    fn put(memory: &mut Memory, addr: u32, value: u32) -> Result<()> {
        memory.store(addr, 4, value.into())
    }

    // Two tasks share a priority. Their links run opposite to table
    // order, and the task entries use different code regions.
    fn fixture() -> Result<Memory> {
        let mut memory = Memory {
            bytes: vec![0; 0x6_0020],
            changes: Vec::new(),
        };
        put(&mut memory, COUNT, 2)?;
        put(&mut memory, READY, 8)?;
        for head in (HEADS..HEADS + 16 * 8).step_by(8) {
            put(&mut memory, head, head)?;
            put(&mut memory, head + 4, head)?;
        }
        put(&mut memory, QUEUE, SECOND)?;
        put(&mut memory, QUEUE + 4, FIRST)?;
        for (record, prev, next, offset, entry) in [
            (FIRST, SECOND, QUEUE, 0, BASE + 4),
            (SECOND, QUEUE, FIRST, SIZE, 0xc200_0000),
        ] {
            let sp = SP + offset;
            let base = STACK + offset;
            for (index, value) in [
                (0, next),
                (4, prev),
                (8, 3),
                (12, 8),
                (16, sp),
                (28, SIZE),
                (32, base),
                (40, entry),
                (64, QUEUE),
            ] {
                put(&mut memory, record + index, value)?;
            }
            for addr in (base..=sp).step_by(4) {
                put(&mut memory, addr, FILL)?;
            }
            put(&mut memory, sp + 4, 0x1182_7140)?;
            put(&mut memory, sp + 48, 0x1182_8a80)?;
            put(&mut memory, sp + 60, entry)?;
            put(&mut memory, sp + 64, 0x1182_3d00)?;
            put(&mut memory, sp + 68, FILL)?;
        }
        Ok(memory)
    }

    #[test]
    fn shared_priority_requires_one_walk_from_the_sentinel()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut memory = fixture()?;
        assert_eq!(inspect(&memory, 2 * SIZE)?.len(), 2);
        // Keep all reciprocal links and the mask valid but remove
        // FIRST from the reachable chain. It now forms a detached ring.
        put(&mut memory, QUEUE + 4, SECOND)?;
        put(&mut memory, SECOND, QUEUE)?;
        put(&mut memory, FIRST, FIRST)?;
        put(&mut memory, FIRST + 4, FIRST)?;
        let error = inspect(&memory, 2 * SIZE)
            .err()
            .context("accepted detached task")?;
        assert!(error.to_string().contains("unreachable"), "{error:#}");
        // A self-consistent priority, bit and head pointer still have
        // to agree with the actual queue containing the task.
        let mut memory = fixture()?;
        put(&mut memory, FIRST + 8, 0)?;
        put(&mut memory, FIRST + 12, 1)?;
        put(&mut memory, FIRST + 64, HEADS)?;
        put(&mut memory, READY, 9)?;
        assert!(inspect(&memory, 2 * SIZE).is_err(), "wrong queue");
        Ok(())
    }

    #[test]
    fn reject_broken_heads_cycles_and_masks() -> Result<(), Box<dyn std::error::Error>> {
        for (address, value) in [
            (HEADS, u32::MAX),
            (HEADS + 4, FIRST),
            (QUEUE, SECOND + 1),
            (QUEUE + 4, SECOND),
            (FIRST, SECOND),
            (SECOND + 4, SECOND),
            (FIRST + 8, u32::MAX),
            (FIRST + 12, 1),
            (FIRST + 16, SP + 4),
            (FIRST + 28, 64),
            (FIRST + 32, u32::MAX),
            (FIRST + 64, HEADS),
            (READY, 0),
            (READY, 9),
            (COUNT, 8),
        ] {
            let mut memory = fixture()?;
            put(&mut memory, address, value)?;
            assert!(
                inspect(&memory, 2 * SIZE).is_err(),
                "accepted {address:#x}={value:#x}"
            );
        }
        Ok(())
    }

    #[test]
    fn reject_any_corrupted_stack_byte_or_invalid_entry() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut memory = fixture()?;
        for addr in STACK..STACK + SIZE {
            let byte = memory.load(addr, 1)?;
            memory.store(addr, 1, byte ^ 1)?;
            assert!(inspect(&memory, 2 * SIZE).is_err(), "damage at {addr:#x}");
            memory.store(addr, 1, byte)?;
        }
        // Matching pointers in the record and frame can still be invalid.
        for entry in [
            0,
            BASE + 1,
            BASE + 2,
            HEADS,
            TABLE,
            STACK + SIZE,
            0x1184_0000,
            0x8000_0000,
            0xc20a_0000,
            u32::MAX,
        ] {
            put(&mut memory, FIRST + 40, entry)?;
            put(&mut memory, SP + 60, entry)?;
            assert!(inspect(&memory, 2 * SIZE).is_err(), "entry {entry:#x}");
        }
        // Enable compact instructions only in the first slot. The high
        // half of that slot is now legal, while the header remains data.
        put(&mut memory, BASE + 28, 0xe020_0000)?;
        put(&mut memory, FIRST + 40, BASE + 2)?;
        put(&mut memory, SP + 60, BASE + 2)?;
        assert_eq!(inspect(&memory, 2 * SIZE)?.len(), 2);
        put(&mut memory, FIRST + 40, BASE + 28)?;
        put(&mut memory, SP + 60, BASE + 28)?;
        assert!(inspect(&memory, 2 * SIZE).is_err(), "header as entry");
        Ok(())
    }
}
