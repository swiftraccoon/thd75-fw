// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Native DV zero-fill loops at `0x1181_1f60` and `0x1181_1faa`.

use super::{Cpu, ZERO_FIRST, ZERO_SECOND};
use crate::dsp::reset::engine::{Access, fetch};
use anyhow::{Context as _, Result, ensure};

#[cfg(test)]
mod tests;

// Bytes advanced by each halfword store.
const STEP: u32 = 2;
// The ring loop at 0x1181_1ecc validates the guest ring length in 1..=28.
// Both zero loops clear that same ring buffer at A5+20, so the SPLOOP
// count is the ring length and each iteration clears one halfword.
const MAX_RING: u32 = 28;
// Inclusive-exclusive DSP RAM byte range checked before the zero fill.
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;

struct ZeroSetup {
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    next: u32,
}

struct ZeroLoop {
    marker: u32,
    first_setup: u32,
    setup: &'static [ZeroSetup],
    store_pc: u32,
    store_bits: u32,
    kernel_pc: u32,
    kernel_bits: u32,
    end: u32,
}

const ZERO_FIRST_LOOP: ZeroLoop = ZeroLoop {
    marker: 0x1181_1f54,
    first_setup: 0x1181_1f56,
    setup: &[
        ZeroSetup {
            pc: 0x1181_1f56,
            bits: 0x05a6,
            short: true,
            parallel: true,
            next: 0x1181_1f58,
        },
        ZeroSetup {
            pc: 0x1181_1f58,
            bits: 0x0216_8940,
            short: false,
            parallel: false,
            next: 0x1181_1f60,
        },
    ],
    store_pc: 0x1181_1f60,
    store_bits: 0x0e34,
    kernel_pc: 0x1181_1f62,
    kernel_bits: 0x1c67,
    end: 0x1181_1f64,
};

const ZERO_SECOND_LOOP: ZeroLoop = ZeroLoop {
    marker: 0x1181_1fa2,
    first_setup: 0x1181_1fa4,
    setup: &[
        ZeroSetup {
            pc: 0x1181_1fa4,
            bits: 0x0216_8940,
            short: false,
            parallel: true,
            next: 0x1181_1fa8,
        },
        ZeroSetup {
            pc: 0x1181_1fa8,
            bits: 0x05a6,
            short: true,
            parallel: false,
            next: 0x1181_1faa,
        },
    ],
    store_pc: 0x1181_1faa,
    store_bits: 0x0e34,
    kernel_pc: 0x1181_1fac,
    kernel_bits: 0x0803_4000,
    end: 0x1181_1fb0,
};

impl Cpu {
    // Both zero-fill loops store one aligned halfword per iteration. The
    // setup packet has already loaded the zero value and destination.
    pub(super) fn dv_zero_loop(&mut self) -> Result<()> {
        let entry = match self.pc {
            ZERO_FIRST => &ZERO_FIRST_LOOP,
            ZERO_SECOND => &ZERO_SECOND_LOOP,
            _ => anyhow::bail!("unexpected DSP DV zero loop at {:#010x}", self.pc),
        };
        self.check_zero_schedule(entry)?;
        let count = self.regs.ilc;
        ensure!(
            (1..=MAX_RING).contains(&count),
            "unexpected DSP DV zero loop count {count}"
        );
        ensure!(
            self.regs.read(false, 1)? == count,
            "unexpected DSP DV zero loop length {}",
            self.regs.read(false, 1)?
        );
        ensure!(
            self.regs.read(false, 3)? == 0
                && self.regs.read(false, 4)? == self.regs.read(false, 5)?.wrapping_add(20),
            "unexpected DSP DV zero loop operands"
        );
        let start = self.regs.read(false, 4)?;
        let end = start
            .checked_add(STEP * count)
            .context("DSP DV zero span overflow")?;
        ensure!(
            start.is_multiple_of(2) && start >= RAM_START && end <= RAM_END,
            "unexpected DSP DV zero span {start:#010x}..{end:#010x}"
        );
        self.check_budget(count)?;
        for _ in 0..count {
            self.retire()?;
            self.begin_writes();
            let ptr = self.regs.read(false, 4)?;
            self.access(ptr, 2, false, 3, false, Access::Aligned)?;
            self.next.write(false, 4, ptr.wrapping_add(STEP))?;
            self.commit()?;
            self.clock += 1;
            self.progress.packets += 1;
        }
        ensure!(
            self.regs.read(false, 4)? == start.wrapping_add(STEP * count),
            "incomplete DSP DV zero fill"
        );
        self.pc = entry.end;
        self.check_loop_entry()
    }

    // Validate the complete schedule before the first store. The two
    // zero loops differ in setup order and kernel width.
    fn check_zero_schedule(&self, entry: &ZeroLoop) -> Result<()> {
        let marker = fetch(&self.memory.bytes, entry.marker)?;
        ensure!(
            marker.bits == 0x0c66
                && marker.short
                && marker.parallel
                && marker.next == entry.first_setup,
            "unexpected DSP DV zero marker at {:#010x}",
            entry.marker
        );
        for setup in entry.setup {
            let op = fetch(&self.memory.bytes, setup.pc)?;
            ensure!(
                op.bits == setup.bits
                    && op.short == setup.short
                    && op.parallel == setup.parallel
                    && op.next == setup.next,
                "unexpected DSP DV zero setup at {:#010x}",
                setup.pc
            );
        }
        let store = fetch(&self.memory.bytes, entry.store_pc)?;
        ensure!(
            store.bits == entry.store_bits
                && store.short
                && !store.parallel
                && (store.header >> 16) & 7 == 3
                && store.next == entry.kernel_pc,
            "unexpected DSP DV loop store at {:#010x}",
            entry.store_pc
        );
        let kernel = fetch(&self.memory.bytes, entry.kernel_pc)?;
        ensure!(
            kernel.bits == entry.kernel_bits
                && kernel.short == (entry.kernel_bits <= 0xffff)
                && !kernel.parallel
                && kernel.next == entry.end,
            "unexpected DSP DV loop kernel at {:#010x}",
            entry.kernel_pc
        );
        Ok(())
    }
}
