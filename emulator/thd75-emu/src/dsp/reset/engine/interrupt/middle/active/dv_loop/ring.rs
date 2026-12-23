// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Shared receive ring accumulation loop at `0x1181_1ecc`.

use super::Cpu;
use crate::dsp::reset::engine::fetch;
use crate::dsp::reset::engine::interrupt::middle::ScheduledOp;
use anyhow::{Context as _, Result, ensure};

#[cfg(test)]
mod tests;

// SPLOOPD entry PC, end PC after the final store, and iteration interval.
const ENTRY: u32 = 0x1181_1ecc;
const END: u32 = 0x1181_1ef2;
const STEP: u32 = 4;
// Maximum ring length in halfwords and the DSP RAM byte range.
const MAX_RING: u32 = 28;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;

// The SPLOOPD marker, its MVC B5,ILC setup, and the body through the
// parallel SPKERNEL. The two SPMASK markers mask one L1 and one S1 move.
const SCHEDULE: &[ScheduledOp] = &[
    ScheduledOp {
        pc: 0x1181_1ecc,
        bits: 0x0de7,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1ece,
        bits: 0xdaef,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x1181_1ed0,
        bits: 0x0394_9a40,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1ed4,
        bits: 0x2640,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x1181_1ed6,
        bits: 0x2c67,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1ed8,
        bits: 0xc0c6,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1eda,
        bits: 0x9262,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1ee0,
        bits: 0x4bfc,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x1181_1ee2,
        bits: 0x8f48,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x1181_1ee4,
        bits: 0x2d66,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1ee6,
        bits: 0x73ce,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1ee8,
        bits: 0x4a66,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x1181_1eea,
        bits: 0x0c6e,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x1181_1eec,
        bits: 0x0c6e,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x1181_1eee,
        bits: 0x1c66,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x1181_1ef0,
        bits: 0xe1ba,
        short: true,
        parallel: false,
    },
];

// SPMASK markers and the instructions they mask, in schedule order.
const MASKED: &[(u32, u32)] = &[
    (0x1181_1ed6, 0x2c67),
    (0x1181_1ed8, 0xc0c6),
    (0x1181_1ee4, 0x2d66),
    (0x1181_1ee6, 0x73ce),
];

impl Cpu {
    pub(super) fn dv_ring_loop_inner(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP DV ring loop at {:#010x}",
            self.pc
        );
        for (index, entry) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, entry.pc)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |next| next.pc);
            ensure!(
                op.pc == entry.pc
                    && op.bits == entry.bits
                    && op.short == entry.short
                    && op.parallel == entry.parallel
                    && op.next == next,
                "unexpected DSP DV ring op at {:#010x}",
                entry.pc
            );
        }
        let ring = self.regs.read(false, 1)?;
        ensure!(
            (1..=MAX_RING).contains(&ring),
            "unexpected DSP DV ring length {ring}"
        );
        let b5 = self.regs.read(true, 5)?;
        let count = b5.checked_add(1).context("DSP DV ring count overflow")?;
        ensure!(
            count == ring,
            "unexpected DSP DV ring count {b5} for length {ring}"
        );
        let base = self.regs.read(false, 5)?;
        let end = base
            .checked_add(20 + 2 * ring)
            .context("DSP DV ring pointer overflow")?;
        ensure!(
            base.is_multiple_of(2) && base >= RAM_START && end <= RAM_END,
            "unexpected DSP DV ring pointer {base:#010x}"
        );
        let index = self.regs.read(false, 4)?;
        let first = base.wrapping_add(index.wrapping_mul(2)).wrapping_add(20);
        ensure!(
            first >= RAM_START && first.checked_add(2).is_some_and(|end| end <= RAM_END),
            "unexpected DSP DV ring index {index:#010x}"
        );
        self.pipeline(END, STEP, count, MASKED)
    }
}
