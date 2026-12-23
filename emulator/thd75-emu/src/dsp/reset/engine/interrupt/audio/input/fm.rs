// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The delayed broadcast FM command supplies 33 packed words. The
//! receive callback splits up to 32 pairs into two halfword tables.

use super::Cpu;
use anyhow::{Result, ensure};

// Byte address of the 33-word packed FM table source.
const SRC: u32 = 0x1182_9dac;
// Byte addresses of the two 32-halfword split tables.
const HIGH: u32 = 0x1183_3766;
const LOW: u32 = 0x1183_37a8;

mod oscillator;
#[cfg(test)]
mod tests;

impl Cpu {
    pub(super) fn fm_pairs(&mut self) -> Result<()> {
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(
            self.pc == 0x1181_1c60
                && self.regs.read(false, 3)? == 32
                && self.regs.read(false, 4)? == 0
                && self.regs.read(false, 5)? == SRC - 4
                && self.regs.read(false, 6)? == LOW
                && self.regs.read(false, 7)? == 0xffff
                && self.regs.read(false, 8)? == HIGH
                && self.regs.read(false, 10)? == HIGH - 2
                && self.regs.read(true, 0)? == 0
                && self.regs.read(true, 2)? == 1
                && self.regs.read(true, 4)? == 2000,
            "wrong DSP FM table arguments"
        );
        let first = self.memory.changes.len();
        self.split_fm_pairs()?;
        self.check_loop_entry()?;
        self.check_fm_pairs(first)
    }

    // [B2] SPLOOPW 13, SPRUFE8B §7.10.2. SPMASK sets the two
    // destinations, limit, count and leading byte once. The protected
    // LDW at 0x11811C78 occupies five cycles in the initial stage.
    fn split_fm_pairs(&mut self) -> Result<()> {
        let mut take = self.loop_schedule();
        let _marker = take(0x6603_e000, false)?;
        let _nop = take(0x0c6e, false)?;
        let _mask = take(0x6c67, true)?;
        let clear = take(0x0228_2234, true)?;
        let zero = take(0x9046, false)?;
        let _mask = take(0x2ce6, true)?;
        let inc = take(0x0410_2058, true)?;
        let base = take(0xb407, false)?;
        let _nop = take(0x2c6e, false)?;
        let mut load = take(0x0494_3264, false)?;
        load.header &= !0x10_0000;
        let halves = [take(0x03a6_19a2, true)?, take(0x0026_1008, false)?];
        let _mask = take(0x2ce6, true)?;
        let init = take(0xd1c7, true)?;
        let low = take(0x049c_0a78, false)?;
        let _mask = take(0x2c67, true)?;
        let bound = take(0x7246, true)?;
        let high = take(0x041c_fa7a, false)?;
        let either = take(0x00a5_1ffa, false)?;
        let compare = [
            take(0x0004_07b2, true)?,
            take(0x5222_1008, true)?,
            take(0x4000_0042, true)?,
            take(0x5010_e8fa, true)?,
            take(0x4080_0040, true)?,
            take(0x508c_08f8, false)?,
        ];
        let high_limit = take(0x2392_100a, true)?;
        let low_limit = take(0x800e_1008, false)?;
        let upper = [take(0x3394_36d6, true)?, take(0x2000_a358, false)?];
        let lower = [take(0x3018_3654, true)?, take(0xc31b_e05a, false)?];
        let remaining = take(0x3398_0fda, true)?;
        let positive = take(0xa866, false)?;
        let stop_empty = take(0x4be7, false)?;
        let stop_end = take(0x4380_a35a, false)?;
        let again = take(0x43c7, false)?;
        let _nop = take(0x2c6e, false)?;
        let _nop = take(0x0c6e, false)?;
        let end = take(0x1c66, false)?;
        self.check_budget(14)?;
        self.progress.wide += 1;
        self.shared_packet([])?;
        self.shared_packet([])?;
        self.shared_packet([clear, zero])?;
        self.shared_packet([inc, base])?;
        self.shared_packet([])?;
        self.shared_packet([])?;
        self.shared_packet([load])?;
        for _ in 0..4 {
            self.shared_packet([])?;
        }
        self.shared_packet(halves)?;
        self.shared_packet([init, low])?;
        self.shared_packet([bound, high])?;
        // Overlap the next LDW and comparisons with the current stores.
        // The sample of B2 three cycles before the stage boundary decides
        // whether to consume the prefetched word. The 33rd is never stored.
        for _ in 0..32 {
            self.check_budget(13)?;
            self.shared_packet([either])?;
            self.shared_packet(compare)?;
            self.shared_packet([inc, high_limit, low_limit])?;
            self.shared_packet(upper)?;
            self.shared_packet(lower)?;
            self.shared_packet([load, remaining, positive])?;
            self.shared_packet([stop_empty])?;
            self.shared_packet([stop_end])?;
            self.shared_packet([again])?;
            let done = self.regs.read(true, 2)? == 0;
            self.shared_packet([])?;
            self.shared_packet(halves)?;
            self.shared_packet([low])?;
            self.shared_packet([high])?;
            if done {
                self.pc = end.next;
                return Ok(());
            }
        }
        anyhow::bail!("FM table replay exceeded limit")
    }

    // Compare each guest write with the original table, independently
    // of the predicates and register timing in the software pipeline.
    fn check_fm_pairs(&self, first: usize) -> Result<()> {
        let mut stores = self.memory.changes.iter().skip(first).copied();
        ensure!(
            stores.next() == Some((HIGH - 1, 0)),
            "missing DSP FM table reset"
        );
        let mut pairs = 0;
        for i in 0..32 {
            let low = u16::try_from(self.memory.load(SRC + 4 * i, 2)?)?;
            let high = u16::try_from(self.memory.load(SRC + 4 * i + 2, 2)?)?;
            if high == u16::MAX || low == u16::MAX {
                break;
            }
            for (base, value) in [(HIGH, high), (LOW, low)] {
                let at = base + 2 * i;
                ensure!(
                    stores
                        .by_ref()
                        .take(2)
                        .eq((at..).zip(value.min(2000).to_le_bytes())),
                    "wrong DSP FM pair {i} at {at:#010x}"
                );
            }
            pairs += 1;
            if low == 0 {
                break;
            }
        }
        ensure!(
            stores.next().is_none()
                && self.regs.read(true, 5)? == HIGH + 2 * pairs
                && self.regs.read(false, 6)? == LOW + 2 * pairs
                && self.regs.read(true, 2)? == 0
                && self.pc == 0x1181_1ce8,
            "wrong DSP FM table extent"
        );
        Ok(())
    }
}
