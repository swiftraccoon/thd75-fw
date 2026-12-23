// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Run the V1.03 callback on task 1's stack, then follow the scheduler
//! back into task 0. Only the callback can write to the DDR scratch areas.

use super::super::tasks;
use super::{Cpu, word};
use crate::dsp::reset::memory::{RESOURCE_DEST, RESOURCE_STATUS};
use anyhow::{Context as _, Result, ensure};

const RESOURCE_SLOT_BYTES: u32 = 64;

impl Cpu {
    // Each thunk loads its target from the DP-relative table. Follow
    // that load and the delayed branch before entering the return stub.
    fn ddr_stub(&mut self, thunk: u32, arg: u32, link: u32) -> Result<()> {
        self.until(thunk)?;
        ensure!(
            self.regs.read(false, 4)? == arg && self.regs.read(true, 3)? == link,
            "unexpected DSP DDR stub arguments"
        );
        self.issue()?; // LDW *+B14[...],B4
        self.issue()?; // NOP 4
        self.retire()?;
        let target = self.regs.read(true, 4)?;
        let slot = match thunk {
            0xc203_8720 => 2,
            0xc203_8520 => 12,
            0xc203_86e0 => 5,
            _ => anyhow::bail!("unknown DSP DDR stub {thunk:#010x}"),
        };
        let ready = self.memory.load(RESOURCE_STATUS, 1)? & 0x80 != 0;
        let expected = if ready {
            RESOURCE_DEST + RESOURCE_SLOT_BYTES * slot
        } else {
            thunk + 32
        };
        ensure!(
            self.pc == thunk + 8 && target == expected,
            "unexpected DSP DDR stub pointer"
        );
        self.issue()?; // B B4
        self.issue()?; // NOP 5
        ensure!(self.pc == target, "DSP DDR stub branch missed");
        if ready {
            self.until(link)?;
        } else {
            self.issue()?; // BNOP B3,4 or BNOP B3,5
            let zero = target == 0xc203_8540;
            if zero {
                self.issue()?; // MVK 0,A4
            }
            ensure!(
                self.pc == link && self.regs.read(false, 4)? == if zero { 0 } else { arg },
                "DSP DDR stub did not return"
            );
        }
        Ok(())
    }

    fn ddr_worker(&mut self) -> Result<()> {
        let saved = self.regs;
        self.clear_ddr()?;
        let start = self.memory.changes.len();
        for (thunk, arg, link) in [
            (0xc203_8720, 0xc203_1fe0, 0xc203_8058),
            (0xc203_8520, 0xc203_4f98, 0xc203_808c),
            (0xc203_86e0, 0xc203_0038, 0xc203_8092),
            (0xc203_86e0, 0xc203_1020, 0xc203_8098),
            (0xc203_8520, 0xc203_0010, 0xc203_80a2),
            (0xc203_8520, 0xc203_0ff8, 0xc203_80a8),
        ] {
            self.ddr_stub(thunk, arg, link)?;
        }
        self.until(0x1182_58bc)?;
        let fields = (0xc203_000c..)
            .zip(4_u16.to_le_bytes())
            .chain((0xc203_1fd8..).zip(0x30c0_u32.to_le_bytes()))
            .chain((0xc203_0008..).zip(128_u32.to_le_bytes()))
            .chain((0xc203_0ff4..).zip(4_u16.to_le_bytes()))
            .chain((0xc203_0ff0..).zip(128_u32.to_le_bytes()))
            .chain((0xc203_5050..).zip([0; 2]))
            .chain((0xc203_27a4..).zip([0; 2]))
            .chain((0xc203_5050..).zip([0; 2]));
        ensure!(
            self.memory.changes.iter().skip(start).copied().eq(fields),
            "invalid DSP DDR fields"
        );
        for reg in 10..=15 {
            ensure!(
                self.regs.read(false, reg)? == saved.read(false, reg)?
                    && self.regs.read(true, reg)? == saved.read(true, reg)?,
                "DSP DDR callback clobbered register {reg}"
            );
        }
        self.check_loop_entry()
    }

    fn resume_ddr_sender(&mut self, mailbox: u32) -> Result<()> {
        let start = self.memory.changes.len();
        self.until(0x1182_1cc0)?;
        ensure!(
            self.regs.read(false, 4)? == mailbox && self.regs.read(false, 6)? == u32::MAX,
            "expected DSP DDR worker to block again"
        );
        self.until(0x1182_5d40)?;
        self.until(0x1182_2a48)?;
        self.until(0x8000_8bf8)?;
        self.until(0xc203_72c8)?;
        let sender = self.progress.tasks.first().context("missing DSP sender")?;
        let blocked = self
            .progress
            .handoffs
            .iter()
            .filter_map(|h| h.wait.as_ref().map(|_| h.index))
            .collect::<Vec<_>>();
        tasks::check_queues(&self.memory, &self.progress.tasks, &blocked)?;
        ensure!(
            word(&self.memory, 0x1183_a6e4)? == sender.record
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .all(|&(a, _)| a < 0x8000_0000),
            "DSP DDR worker did not return control to task 0"
        );
        Ok(())
    }

    fn ddr_shared_fields(&mut self) -> Result<()> {
        let start = self.memory.changes.len();
        let flags = word(&self.memory, 0x8000_e0b0)?;
        self.until(super::WORKER_RETURN)?;
        let fields = std::iter::once((0x1183_ebb8, 0))
            .chain((0x8000_e0c0..).zip([0; 2]))
            .chain((0x8000_e0ba..).zip(20_u16.to_le_bytes()))
            .chain((0x8000_e0bc..).zip((-10_i16).to_le_bytes()))
            .chain((0x8000_e0b8..).zip((-16_i16).to_le_bytes()))
            .chain((0x8000_e0b4..).zip(0x30c0_u32.to_le_bytes()))
            .chain((0x8000_e0b0..).zip((flags | 3).to_le_bytes()));
        ensure!(
            self.memory.changes.iter().skip(start).copied().eq(fields),
            "unexpected DSP shared fields after DDR setup"
        );
        Ok(())
    }

    pub(super) fn finish_ddr(&mut self, mailbox: u32) -> Result<()> {
        self.ddr_scratch = true;
        let result = self.ddr_worker();
        self.ddr_scratch = false;
        result?;
        self.resume_ddr_sender(mailbox)?;
        self.ddr_shared_fields()?;

        self.check_loop_entry()
    }
}
