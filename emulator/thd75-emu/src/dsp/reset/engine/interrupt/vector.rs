// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! INT8 and INT9 entry and return at a quiescent task boundary. No pipeline
//! interruption, nesting or hardware timing is modeled.

use super::{Cpu, LOCK, SWI_LOCK, SWI_READY, WAKING, tasks, word};
use crate::dsp::reset::engine::Registers;
use anyhow::{Result, ensure};

// EDMA interrupt pending register byte address.
pub(in crate::dsp::reset::engine) const IPR: u32 = 0x01c0_2268;
// EDMA interrupt clear register byte address.
pub(in crate::dsp::reset::engine) const ICR: u32 = 0x01c0_2270;
// EDMA link register byte address.
pub(in crate::dsp::reset::engine) const LINK: u32 = 0x01c0_4014;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::dsp::reset::engine) enum Completion {
    Pending(u32, u16),
    Read(u32, u16),
    Cleared(u16),
    Consumed,
    Command,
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

    // Both vectors can wake the idle task. Only INT8 uses the EDMA
    // pending/acknowledge registers. INT9 is the ARM command signal.
    fn wake(&mut self, event: Completion) -> Result<u32> {
        self.check_loop_entry()?;
        self.check_idle()?;
        let (line, route, shift, index, handler) = if event == Completion::Command {
            (9, 67, 8, 5, 0x1182_78e0)
        } else {
            (8, 8, 0, 4, 0x1182_7860)
        };
        let mask = 2 | (1 << line);
        ensure!(
            self.regs.ier & mask == mask
                && self.regs.csr & 1 != 0
                && self.regs.istp == 0x1183_e800
                && self.progress.routes.get(index) == Some(&route)
                && self
                    .progress
                    .mux
                    .get(1)
                    .is_some_and(|mux| mux >> shift & 0x7f == u32::from(route))
                && self.completion.is_none(),
            "DSP INT{line} disabled, busy or rerouted"
        );
        self.completion = Some(event);
        // SPRUFE8B §5.5. Once IDLE is waiting, IRP points at the
        // following execute packet. No elapsed peripheral time is inferred.
        self.issue()?;
        self.check_loop_entry()?;
        ensure!(self.pc == WAKING, "DSP did not wake from IDLE");
        self.regs.irp = self.pc;
        self.regs.itsr = self.regs.tsr;
        self.regs.csr = (self.regs.csr & !3) | 2;
        self.regs.tsr = (self.regs.tsr & !0x4ca) | 0x200;
        let vector = self.regs.istp + line * 32;
        self.pc = vector;
        self.until(0x1182_7d60)?;
        ensure!(
            self.regs.read(false, 4)? == line,
            "incorrect DSP vector number"
        );
        self.until(handler)?;
        ensure!(
            self.regs.ier & (1 << line) == 0
                && self.memory.load(LOCK, 2)? == 1
                && self.memory.load(SWI_LOCK, 2)? == 1
                && word(&self.memory, 0x1183_a108)? == WAKING,
            "incorrect DSP interrupt frame or mask"
        );
        Ok(vector)
    }

    pub(super) fn enter_command(&mut self) -> Result<()> {
        let _vector = self.wake(Completion::Command)?;
        ensure!(
            self.regs.read(true, 3)? == 0x1182_39c8,
            "incorrect DSP command link"
        );
        Ok(())
    }

    pub(super) fn enter_completion(&mut self, bits: u32, link: u16) -> Result<u32> {
        let vector = self.wake(Completion::Pending(bits, link))?;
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

    // Complete the callback that issued IDLE and run the second
    // idle function. Only a fresh pass through the sleep gate can
    // accept the next block, even after the publication interrupt.
    pub(super) fn resume_idle(&mut self) -> Result<()> {
        ensure!(
            self.pc == WAKING && self.completion.is_none(),
            "DSP is not resuming idle"
        );
        let sp = self.regs.read(true, 15)?;
        self.until(0x1182_5ffc)?;
        self.until(0x1182_5ff4)?;
        ensure!(
            self.regs.read(false, 3)? == 0x1182_5ec0 && self.regs.read(false, 10)? == 1,
            "wrong second DSP idle callback"
        );
        self.until(0x1182_5ec0)?;
        self.until(0x1182_8ce4)?;
        self.idle_callback()?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && self.regs.csr & 1 == 1
                && word(&self.memory, tasks::READY)? == 1
                && word(&self.memory, LOCK + 16)? == word(&self.memory, tasks::HEADS)?,
            "DSP did not restore idle task"
        );
        Ok(())
    }

    pub(super) fn finish_interrupt(&mut self, prior: &Registers) -> Result<()> {
        self.until(0x1182_7d80)?;
        if word(&self.memory, LOCK + 8)? != 0 {
            let changes = self.memory.changes.len();
            let prior = self.ring_state()?;
            self.finish_pending_task()?;
            self.track_enqueue(changes, prior)?;
        }
        ensure!(
            word(&self.memory, LOCK + 8)? == 0,
            "pending DSP task switch"
        );
        self.return_via_irp(prior)
    }

    // A pending switch can run the receiver between the unlock call and
    // this return. Both paths must restore the same interrupted frame.
    pub(super) fn return_via_irp(&mut self, prior: &Registers) -> Result<()> {
        self.until(0x1181_bcb8)?;
        ensure!(
            self.regs.irp == WAKING,
            "wrong DSP interrupt return address"
        );
        self.issue()?; // B IRP and the parallel loads
        self.issue()?;
        self.issue()?;
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(
            self.pc == WAKING
                && self.regs.a == prior.a
                && self.regs.b == prior.b
                && self.regs.csr & !2 == prior.csr & !2
                && self.regs.tsr == prior.tsr
                && self.regs.ilc == prior.ilc
                && self.regs.fadcr == prior.fadcr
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
