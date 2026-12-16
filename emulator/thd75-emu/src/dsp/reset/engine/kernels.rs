// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Bounded schedules for the stock copy and zero-fill kernels.

use super::{Cpu, fetch};
use anyhow::{Result, ensure};

impl Cpu {
    // Two eight-byte stores per iteration. The SPMASK marks SUB
    // as setup, so it runs just once even if ILC is greater than one.
    pub(super) fn double_loop(&mut self) -> Result<()> {
        let marker = fetch(&self.memory.bytes, self.pc)?;
        let pair = fetch(&self.memory.bytes, marker.next)?;
        let sub = fetch(&self.memory.bytes, pair.next)?;
        let wide = fetch(&self.memory.bytes, sub.next)?;
        let end = fetch(&self.memory.bytes, wide.next)?;
        ensure!(
            marker.parallel
                && pair.parallel
                && sub.parallel
                && !wide.parallel
                && !end.parallel
                && marker.bits == 0x2ce6
                && pair.bits == 0x3d45
                && sub.bits == 0x03cc_f0fa
                && wide.bits == 0x020c_5744
                && end.bits == 0x1c67
                && self.regs.ilc <= 0x1000,
            "unrecognized dual store loop"
        );
        self.check_budget(self.regs.ilc)?;
        for i in 0..self.regs.ilc {
            self.retire()?;
            self.next = self.regs;
            self.operation(pair)?;
            self.progress.paired += 1;
            if i == 0 {
                self.operation(sub)?;
            }
            self.operation(wide)?;
            self.regs = self.next;
            self.clock += 1;
            self.progress.packets += 1;
        }
        self.pc = end.next;
        Ok(())
    }

    pub(super) fn clear_loop(&mut self) -> Result<()> {
        let store = fetch(&self.memory.bytes, self.pc)?;
        let end = fetch(&self.memory.bytes, store.next)?;
        let stack = self.pc == 0x1182_6eb8;
        let expected = if stack || self.pc == 0x1182_838e {
            (0x0e34, 0x1c67)
        } else {
            (0x020c_3674, 0x0803_4000)
        };
        ensure!(
            (store.bits, end.bits) == expected
                && !store.parallel
                && !end.parallel
                && self.regs.ilc <= if stack { 0x8000 } else { 0x1000 },
            "unexpected DSP clearing loop"
        );
        self.check_budget(self.regs.ilc)?;
        for _ in 0..self.regs.ilc {
            self.retire()?;
            self.next = self.regs;
            self.operation(store)?;
            self.regs = self.next;
            self.clock += 1;
            if stack {
                self.progress.task_bytes += 1;
            } else if self.pc == 0x1181_c6a8 {
                self.progress.cleared += 1;
            }
            self.progress.packets += 1;
        }
        self.pc = end.next;
        Ok(())
    }

    // Issue the actual LDNDW and STNDW instructions every two cycles.
    // Five cycles of separation let each store consume its own load.
    pub(super) fn copy_loop(&mut self) -> Result<()> {
        let count = self.regs.ilc;
        ensure!(
            (1..=0x8000).contains(&count),
            "invalid DSP loop count {count}"
        );
        let base = self.pc;
        let load = fetch(&self.memory.bytes, base)?;
        let store = fetch(&self.memory.bytes, base + 16)?;
        ensure!(
            load.bits == 0x0390_37a4
                && !load.parallel
                && !load.short
                && self.memory.load(base + 4, 4)? == 0x4000
                && self.memory.load(base + 8, 4)? == 0
                && self.memory.load(base + 12, 4)? == 0x34001
                && store.bits == 0x0394_3774
                && !store.parallel
                && !store.short,
            "unsupported DSP copy loop at {base:#010x}"
        );
        self.check_budget(2 * count)?;
        self.progress.loops += 1;
        self.progress.iterations += count;
        for cycle in 0..2 * count + 4 {
            self.retire()?;
            let put = cycle >= 5 && cycle % 2 == 1;
            if put || (cycle % 2 == 0 && cycle < 2 * count) {
                self.next = self.regs;
                self.operation(if put { store } else { load })?;
                self.regs = self.next;
                self.progress.packets += 1;
            }
            self.clock += 1;
        }
        self.pc = store.next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Cpu;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Result;

    #[test]
    fn copy_loop_checks_the_markers_in_the_executing_region() -> Result<()> {
        let base = 0x8000_2000;
        let mut dsp = Cpu::start(&vec![0; 0x4_2020], &Trace::default())?;
        // Put the loop in shared memory and the source and destination
        // at unaligned L2 addresses. The same offset in L2 has no markers.
        for (delta, value) in [
            (0, 0x0390_37a4),
            (4, 0x4000),
            (12, 0x34001),
            (16, 0x0394_3774),
        ] {
            dsp.memory.store(base + delta, 4, value)?;
        }
        let source = 0x1180_0001;
        let target = 0x1180_0043;
        let payload = 0x0123_4567_89ab_cdef;
        dsp.memory.store(source, 8, payload)?;
        dsp.regs.write(true, 4, source)?;
        dsp.regs.write(false, 5, target)?;
        dsp.regs.ilc = 1;
        dsp.pc = base;
        dsp.copy_loop()?;
        assert_eq!(dsp.memory.load(target, 8)?, payload);
        assert_eq!(dsp.pc, base + 20);

        dsp.pc = base;
        dsp.memory.store(base + 8, 4, 1)?;
        assert!(dsp.copy_loop().is_err(), "accepted a changed marker");
        assert_eq!(dsp.progress.loops, 1);
        Ok(())
    }
}
