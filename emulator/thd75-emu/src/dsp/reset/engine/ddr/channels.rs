// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Task 0 channel control block and dispatch through the shared table.

use super::{Cpu, word};
use anyhow::{Result, ensure};

impl Cpu {
    fn clear_history(&mut self, first: bool) -> Result<()> {
        let mut take = self.loop_schedule();
        let _marker = take(if first { 0x0c67 } else { 0x0003_a000 }, first)?;
        let mut mask = None;
        let mut args = None;
        if first {
            args = Some([
                take(0x0626, true)?,
                take(0x01a8_c1a0, true)?,
                take(0x01a8_2254, false)?,
            ]);
            let _mask = take(0x2c67, true)?;
            mask = Some((0, take(0x75c6, true)?));
        }
        let store = take(0x028c_3774, false)?;
        let end = take(0x1c66, false)?;
        self.shared_packet(args.into_iter().flatten())?;
        ensure!(self.regs.ilc == 0, "wrong DSP history count");
        let start = self.memory.changes.len();
        self.filter_loop(1, 4, mask.as_slice(), &[(0, store)], end)?;
        let ptr = if first { 0x1183_59de } else { 0x1183_59fe };
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .copied()
                .eq((ptr..ptr + 32).map(|a| (a, 0))),
            "wrong DSP history clear"
        );
        Ok(())
    }

    pub(in crate::dsp::reset::engine) fn channel_setup(&mut self) -> Result<()> {
        let sp = self.regs.read(true, 15)?;
        self.issue()?;
        ensure!(
            self.pc == 0xc203_67a0 && self.regs.read(true, 3)? == 0xc203_5b90,
            "wrong DSP channel setup call"
        );
        self.until(0xc203_67c4)?;
        self.clear_history(true)?;
        self.until(0xc203_67e4)?;
        self.clear_history(false)?;
        self.until(0x1182_48e0)?;
        self.until(0xc203_6820)?;
        self.until(0xc203_65e0)?;
        self.until(0xc203_688c)?;
        self.until(0x8000_8620)?;
        self.until(0x8000_8a40)?;
        self.until(0x8000_8a70)?;
        // The shared table selects a function through A3. Validate the
        // indirect target before executing any code at that address.
        self.retire()?;
        ensure!(
            self.regs.read(false, 3)? == 0x8000_7da0,
            "unknown DSP channel callback"
        );
        self.issue()?;
        self.issue()?;
        ensure!(
            self.pc == 0x8000_7da0 && self.regs.read(true, 3)? == 0x8000_8a78,
            "wrong DSP channel dispatch"
        );
        self.until(0xc203_5b90)?;
        ensure!(
            self.regs.read(true, 15)? == sp && word(&self.memory, 0x1183_59d8)? == 27,
            "wrong DSP channel state"
        );
        self.check_loop_entry()
    }
}
