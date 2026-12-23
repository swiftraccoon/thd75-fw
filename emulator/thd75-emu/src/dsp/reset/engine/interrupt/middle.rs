// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Run both channel handlers and the following mixer on the startup path.
//! Channel initialization reaches the DDR worker twice before the
//! interrupt calls at 0x11814D18 and 0x11814D20 use the new buffers.

mod active;
mod biquad;
mod coefficients;
mod extra;
mod fir;
mod resets;
#[cfg(test)]
mod tests;
mod voice;
mod worker;

use super::{Cpu, word};
use anyhow::{Context as _, Result, ensure};

// Byte addresses of the two receive channel descriptors.
const CHANNELS: [u32; 2] = [0x1182_d5a8, 0x1183_05a8];
// Byte address of the shared mixer descriptor.
const MIXER: u32 = 0x1183_4580;

// One expected instruction in a fixed guest schedule. The next entry's
// PC is the expected next PC; the opcode bits and compact and parallel
// flags are checked before replay.
#[derive(Clone, Copy)]
pub(super) struct ScheduledOp {
    pub(super) pc: u32,
    pub(super) bits: u32,
    pub(super) short: bool,
    pub(super) parallel: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Impulse {
    pub(super) input: [i16; 24],
    pub(super) filtered: [i16; 24],
    pub(super) decimated: [i16; 8],
    pub(super) second: [i16; 8],
    pub(super) half_rate: [i16; 4],
    pub(super) mix: [u32; 8],
}

impl Cpu {
    // Execute both entries to 0xC2036A60. The second is a tail call.
    // B13 preserves the caller's link across the coefficient builders.
    pub(super) fn middle_setup(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let sp = self.regs.read(true, 15)?;
        ensure!(self.pc == 0xc203_5b94, "DSP channel setup out of sequence");
        self.issue()?;
        ensure!(
            self.pc == 0xc203_7320 && self.regs.read(true, 3)? == 0xc203_5b98,
            "invalid DSP channel initialization"
        );
        for ((channel, base), link) in (0..).zip(CHANNELS).zip([0xc203_7334, 0xc203_5b98]) {
            self.until(0xc203_6a60)?;
            ensure!(
                self.regs.read(false, 4)? == base && self.regs.read(true, 4)? == channel,
                "wrong DSP channel descriptor"
            );
            self.until(0xc203_5e80)?;
            self.check_loop_entry()?;
            ensure!(
                self.regs.read(true, 13)? == link && self.regs.read(true, 3)? == 0xc203_6b38,
                "invalid DSP coefficient call"
            );
            self.coefficients(base, channel)?;
            ensure!(
                self.regs.read(true, 13)? == link,
                "lost DSP channel return link"
            );
            self.until(link)?;
            ensure!(
                self.memory.load(base, 4)? == 0
                    && self.memory.load(base + 4, 1)? == u64::from(channel)
                    && self.memory.load(base + 48, 2)? == 24
                    && word(&self.memory, base + 16)? == 0x1182_d388 + channel * 32
                    && word(&self.memory, base + 20)? == 0x1182_d3c8 + channel * 96
                    && word(&self.memory, base + 24)? == 0x1182_d488 + channel * 96,
                "invalid DSP channel buffers"
            );
        }
        self.issue()?;
        ensure!(
            self.pc == 0xc203_6900 && self.regs.read(true, 3)? == 0xc203_5ba0,
            "invalid DSP mixer initialization"
        );
        self.until(0xc203_6200)?;
        self.check_loop_entry()?;
        let link = self.regs.read(true, 3)?;
        ensure!(
            self.regs.read(false, 4)? == MIXER + 56 && link == 0xc203_69cc,
            "invalid DSP mixer filter call"
        );
        let filter = MIXER + 56;
        let first = self.memory.changes.len();
        self.until(link)?;
        ensure!(
            self.memory.changes.len() - first == 149
                && word(&self.memory, filter + 8)? == 0x1183_c248
                && word(&self.memory, filter + 24)? == 0x3e35_e0d5
                && word(&self.memory, filter + 36)? == 0x1183_d2f8
                && word(&self.memory, filter + 360)? == filter + 696
                && self.memory.load(filter + 368, 1)? == 3,
            "invalid DSP mixer filter coefficients"
        );
        self.until(0xc203_5ba0)?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && self.memory.load(MIXER, 4)? == 0
                && word(&self.memory, MIXER + 40)? == 0x1183_4520
                && word(&self.memory, MIXER + 44)? == 0x1183_4530,
            "invalid DSP mixer buffers"
        );
        Ok(())
    }

    // The next destination can arrive on the first store. Check
    // every written byte after the pipeline retires that load.
    fn clear_channel(&mut self, next: u32, address: u32, count: u32) -> Result<()> {
        let start = self.memory.changes.len();
        self.pipeline(next, 1, count, &[])?;
        let expected = (address..address + count * 8).map(|a| (a, 0));
        ensure!(
            self.memory.changes.iter().skip(start).copied().eq(expected),
            "invalid DSP channel clear stores"
        );
        Ok(())
    }

    fn enter_channels(&mut self) -> Result<()> {
        self.issue()?;
        ensure!(
            self.pc == 0x1182_79a0 && self.regs.read(true, 3)? == 0x1181_4d20,
            "invalid DSP channel call"
        );
        Ok(())
    }

    fn clear_outputs(&mut self, channel: u32, base: u32) -> Result<()> {
        self.until(0x1180_ce00)?;
        ensure!(
            self.regs.read(false, 4)? == base,
            "unexpected DSP audio channel"
        );
        self.until(0x1180_d134)?;
        self.clear_channel(0x1180_d146, 0x1182_d388 + channel * 32, 4)?;
        self.until(0x1180_d150)?;
        self.clear_channel(0x1180_d15a, 0x1182_d3c8 + channel * 96, 12)?;
        self.until(0x1180_d168)?;
        self.clear_channel(0x1180_d174, 0x1182_d488 + channel * 96, 12)?;
        Ok(())
    }

    pub(super) fn middle_calls(&mut self) -> Result<Option<Impulse>> {
        let sp = self.regs.read(true, 15)?;
        let mut voice = None;
        self.enter_channels()?;
        for ((channel, base), link) in (0..).zip(CHANNELS).zip([0x1182_79b0, 0x1181_4d20]) {
            self.clear_outputs(channel, base)?;
            // Each channel has its own four-byte state record. State 3
            // enters the receiver. Only modes 0 and 2 measure a new
            // metric. Other paths retain the guest default of 6000.
            let metric = if self.memory.load(0x1183_4570 + 4 * channel, 1)? == 3 {
                self.active_channel(base, channel, &mut voice)?
            } else {
                6000
            };
            // The two sideband continuations store the metric before
            // branching to D500 and never reach the common D4D4 path.
            if !matches!(self.pc, 0x1180_d48e | 0x1180_d442) {
                while self.pc != 0x1180_d4d4 {
                    if self.pc == 0x1180_d3cc {
                        self.dv_channel_clear_loop()?;
                    } else {
                        if self.pc == 0x1182_4ac0 {
                            self.progress.copies += 1;
                        }
                        self.issue()
                            .with_context(|| format!("running DSP to {:#010x}", 0x1180_d4d4))?;
                    }
                }
                self.retire()?;
            }
            let first = self.memory.changes.len();
            self.until(link)?;
            let address = if channel == 0 {
                0x1182_a224
            } else {
                0x1182_a39c
            };
            let expected = (address..).zip(metric.to_le_bytes());
            ensure!(
                self.regs.read(true, 3)? == link
                    && self.memory.load(base + 2, 2)? == 0
                    && self.memory.changes.iter().skip(first).copied().eq(expected),
                "DSP channel did not complete"
            );
        }
        self.check_loop_entry()?;
        self.issue()?;
        ensure!(
            self.pc == 0x1182_87c0 && self.regs.read(true, 3)? == 0x1181_4d24,
            "invalid DSP mixer call"
        );
        self.until(0x1181_3d20)?;
        self.until(0x1181_3eb8)?;
        let start = self.memory.changes.len();
        self.until(0x1181_3ed2)?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .copied()
                .eq((0x1183_4520..0x1183_4530).map(|a| (a, 0))),
            "invalid DSP mixer stores"
        );
        self.clear_channel(0x1181_3eda, 0x1183_4530, 6)?;
        self.until(0x1182_5740)?;
        self.until(0x1181_3ee8)?;
        ensure!(
            self.regs.read(false, 4)? == 0,
            "unsupported active DSP mixer path"
        );
        self.until(0x1181_412c)?;
        self.until(0x1181_4d24)?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.read(true, 15)? == sp && self.regs.read(true, 3)? == self.pc,
            "invalid DSP mixer return"
        );
        Ok(voice)
    }
}
