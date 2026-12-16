// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! INT8 entry and return at a quiescent task boundary. No pipeline
//! interruption, nesting, DMA transfers or timing are modeled.

use super::{Cpu, LOCK, RETURN, SWI_LOCK, SWI_READY, word};
use crate::dsp::reset::engine::Registers;
use anyhow::{Result, ensure};

const LINE: u32 = 1 << 8;
pub(in crate::dsp::reset::engine) const IPR: u32 = 0x01c0_2268;
pub(in crate::dsp::reset::engine) const ICR: u32 = 0x01c0_2270;
pub(in crate::dsp::reset::engine) const LINK: u32 = 0x01c0_4014;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::dsp::reset::engine) enum Completion {
    Pending(u32, u16),
    Read(u32, u16),
    Cleared(u16),
    Consumed,
}

impl Cpu {
    pub(in crate::dsp::reset::engine) fn completion_read(
        &mut self,
        address: u32,
        width: usize,
    ) -> Result<u64> {
        match (address, width, self.completion) {
            (IPR, 4, Some(Completion::Pending(bits, link))) => {
                self.completion = Some(Completion::Read(bits, link));
                Ok(u64::from(bits))
            }
            (LINK, 2, Some(Completion::Cleared(link))) => {
                self.completion = Some(Completion::Consumed);
                Ok(u64::from(link))
            }
            _ => anyhow::bail!("unexpected DSP EDMA read at {address:#010x}"),
        }
    }

    pub(in crate::dsp::reset::engine) fn clear_completion(
        &mut self,
        width: usize,
        value: u64,
    ) -> Result<()> {
        let Some(Completion::Read(bits, link)) = self.completion else {
            anyhow::bail!("unexpected DSP EDMA clear");
        };
        ensure!(
            bits & 1 != 0 && width == 4 && value == 1,
            "invalid DSP EDMA completion clear"
        );
        self.completion = Some(Completion::Cleared(link));
        Ok(())
    }

    // SPRUFE8B Tables 5-3 and 5-4. The control registers used only
    // for context save/restore are idle in this experiment. Fail on
    // writes of unexpected values instead of dropping active state.
    pub(in crate::dsp::reset::engine) fn interrupt_control(&mut self, op: u32) -> Result<()> {
        let dst = op >> 23 & 31;
        let src = op >> 18 & 31;
        match op {
            0x0084_03e2 => self.next.write(true, dst, self.regs.csr)?,
            0x0438_03e2 | 0x0080_03e2 | 0x03d8_03e2 | 0x035c_03e2 | 0x0bd4_03e2 => {
                self.next.write(true, dst, 0)?;
            }
            0x0098_03e2 | 0x0298_03e2 => self.next.write(true, dst, self.regs.irp)?,
            0x0008_03a2 | 0x0b6c_03a2 | 0x0004_03a2 | 0x0be8_03a2 | 0x0af4_03a2 | 0x0778_03a2 => {
                ensure!(
                    self.regs.read(true, src)? == 0,
                    "unexpected active DSP control at interrupt return"
                );
            }
            0x0304_03a2 => self.next.irp = self.regs.read(true, src)?,
            0x0df0_03a2 => {
                let saved = self.regs.read(true, src)?;
                self.next.itsr = saved & !1;
                self.next.csr = (self.regs.csr & !2) | ((saved & 1) << 1);
            }
            0x06fc_03a2 => self.next.ilc = self.regs.read(true, src)?,
            0x0084_03a2 => self.next.csr = self.regs.read(true, src)?,
            0x04b4_03e2 => self.next.write(true, dst, self.regs.ilc)?,
            0x0b6c_03e2 => {
                self.next
                    .write(true, dst, self.regs.itsr | ((self.regs.csr >> 1) & 1))?;
            }
            0x0690_03e2 | 0x0290_03e2 => self.next.write(true, dst, self.regs.ier)?,
            0x0018_00e2 => {
                self.next.csr = (self.regs.csr & !1) | ((self.regs.csr >> 1) & 1);
                self.next.tsr = self.regs.itsr;
                self.branch(self.regs.irp)?;
            }
            _ => self.alu(op)?,
        }
        Ok(())
    }

    pub(super) fn enter_completion(&mut self, bits: u32, link: u16) -> Result<u32> {
        self.check_loop_entry()?;
        ensure!(
            self.pc == RETURN
                && self.regs.ier & 0x102 == 0x102
                && self.regs.csr & 1 != 0
                && self.regs.istp == 0x1183_e800
                && self.progress.routes.get(4) == Some(&8)
                && self.progress.mux.get(1).is_some_and(|mux| mux & 0x7f == 8)
                && self.completion.is_none(),
            "DSP INT8 disabled, busy or rerouted"
        );
        self.completion = Some(Completion::Pending(bits, link));
        self.regs.irp = self.pc;
        self.regs.itsr = self.regs.tsr;
        self.regs.csr = (self.regs.csr & !3) | 2;
        self.regs.tsr = (self.regs.tsr & !0x4ca) | 0x200;
        let vector = self.regs.istp + 8 * 32;
        self.pc = vector;
        self.until(0x1182_7d60)?;
        ensure!(
            self.regs.read(false, 4)? == 8,
            "incorrect DSP vector number"
        );
        self.until(0x1182_7860)?;
        ensure!(
            self.regs.ier & LINE == 0
                && self.memory.load(LOCK, 2)? == 1
                && self.memory.load(SWI_LOCK, 2)? == 1
                && word(&self.memory, 0x1183_a108)? == RETURN,
            "incorrect DSP interrupt frame or mask"
        );
        self.until(0x1182_7884)?;
        self.issue()?; // BNOP and the predicated callback load
        self.issue()?; // predicated ICR store
        if bits & 1 == 0 {
            self.issue()?; // final delay slot skips the callback branch
        }
        self.retire()?;
        let (target, state) = if bits & 1 == 0 {
            (0x1182_7898, Completion::Read(bits, link))
        } else {
            (0x1182_7890, Completion::Cleared(link))
        };
        ensure!(
            self.pc == target && self.completion == Some(state),
            "unexpected DSP completion branch or acknowledgement"
        );
        Ok(vector)
    }

    pub(super) fn finish_interrupt(&mut self, prior: &Registers) -> Result<()> {
        self.until(0x1182_7d80)?;
        self.until(0x1181_bcb8)?;
        self.issue()?; // B IRP and the parallel loads
        self.issue()?;
        self.issue()?;
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(
            self.pc == RETURN
                && self.regs.a == prior.a
                && self.regs.b == prior.b
                && self.regs.csr & !2 == prior.csr & !2
                && self.regs.tsr == prior.tsr
                && self.regs.ilc == prior.ilc
                && self.regs.ier == prior.ier
                && self.memory.load(LOCK, 2)? == 0
                && self.memory.load(SWI_LOCK, 2)? == 0
                && word(&self.memory, SWI_READY)? == 0,
            "DSP interrupt did not restore the task"
        );
        self.completion = None;
        Ok(())
    }
}
