// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Symmetric fixed-point filter. Each band uses 33 taps and the FM mixer
//! uses 65. The guest stores one half plus the centre coefficient.

use super::{Cpu, ScheduledOp, word};
use crate::dsp::reset::packet::{Op, fetch};
use anyhow::{Context as _, Result, ensure};

mod short;
#[cfg(test)]
mod tests;

impl Cpu {
    pub(in crate::dsp::reset::engine::interrupt) fn halfwords<const N: usize>(
        &self,
        start: u32,
    ) -> Result<[i16; N]> {
        let mut samples = [0; N];
        for (i, sample) in (0..).zip(&mut samples) {
            *sample = u16::try_from(self.memory.load(start + 2 * i, 2)?)?.cast_signed();
        }
        Ok(samples)
    }

    // The protected LDH starts at the third output and steps by six
    // bytes. The two buffers occupy adjacent regions of the stack.
    pub(in crate::dsp::reset::engine::interrupt) fn decimate_fir(
        &mut self,
        output: u32,
    ) -> Result<[i16; 8]> {
        ensure!(
            self.pc == 0x1180_652c
                && output.checked_add(64).is_some()
                && self.regs.read(true, 0)? == output + 4
                && self.regs.read(true, 1)? == output + 48
                && self.regs.read(true, 2)? == 8,
            "wrong DSP decimator arguments"
        );
        let first = self.memory.changes.len();
        self.issue()?;
        self.pipeline(
            0x1180_6548,
            1,
            8,
            &[(0x1180_6538, 0x2e66), (0x1180_653a, 0xa0cf)],
        )?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(output + 48..output + 64),
            "incomplete DSP decimation"
        );
        self.halfwords(output + 48)
    }

    pub(in crate::dsp::reset::engine::interrupt) fn receive_fir(
        &mut self,
        filter: u32,
        input: u32,
    ) -> Result<u32> {
        ensure!(self.pc == 0x1180_6520, "expected DSP receive FIR call");
        self.symmetric_fir::<16>(
            input,
            filter + 0x2c,
            0x1183_d1d8,
            filter + 0xf50,
            0x1180_652c,
        )
    }

    pub(in crate::dsp::reset::engine::interrupt) fn fm_fir(&mut self, input: u32) -> Result<u32> {
        ensure!(self.pc == 0x1180_85f8, "expected DSP FM FIR call");
        self.symmetric_fir::<32>(input, 0x1183_3744, 0x1183_cca0, 0x1183_3cf8, 0x1180_8608)
    }

    // PAIRS counts the coefficients applied to sample pairs. Each such
    // coefficient adds two halfwords (one word) to the retained history.
    fn symmetric_fir<const PAIRS: usize>(
        &mut self,
        input: u32,
        desc: u32,
        taps: u32,
        history: u32,
        link: u32,
    ) -> Result<u32> {
        let pairs = u32::try_from(PAIRS)?;
        let groups = pairs / 4;
        self.issue()?;
        let output = self.regs.read(true, 4)?;
        ensure!(
            self.pc == 0x1182_4160
                && self.regs.read(true, 3)? == link
                && self.regs.read(false, 4)? == desc
                && word(&self.memory, desc + 8)? == ((pairs + 1) << 16) | 0x18
                && word(&self.memory, desc)? == taps
                && self.regs.read(false, 6)? == input
                && input.checked_add(48) == Some(output)
                && output.checked_add(48).is_some(),
            "unexpected DSP receive FIR arguments"
        );
        ensure!(
            word(&self.memory, desc + 4)? == history,
            "wrong DSP FIR history for descriptor {desc:#010x}"
        );
        let carry = self.bank::<PAIRS>(history + 48)?;
        let block = self.bank::<12>(input)?;
        // Shift the old window left by 24 samples in pairs of doublewords.
        self.until(0x1182_4188)?;
        self.pipeline(
            0x1182_41b4,
            4,
            groups,
            &[
                (0x1182_418e, 0x2ce7),
                (0x1182_4190, 0xa346),
                (0x1182_4192, 0xb1c7),
                (0x1182_4198, 0x2c67),
                (0x1182_419a, 0x1a46),
                (0x1182_41a0, 0x2de7),
                (0x1182_41a2, 0x31c6),
                (0x1182_41a4, 0x01a5_01a0),
                (0x1182_41a8, 0x9487),
            ],
        )?;
        self.until(0x1182_41c4)?;
        self.check_symmetric_fir_loop()?;
        self.pipeline(
            0x1182_41d8,
            2,
            6,
            &[(0x1182_41ce, 0x2c67), (0x1182_41d0, 0xd246)],
        )?;
        self.until(0x1181_bee0)?;
        ensure!(
            self.bank(history)? == carry
                && self.bank(history + 4 * pairs)? == block
                && self.regs.read(false, 4)? == history
                && self.regs.read(true, 4)? == taps
                && self.regs.read(false, 6)? == output
                && self.regs.read(true, 6)? == pairs + 1
                && self.regs.read(false, 8)? == 24
                && self.regs.read(true, 8)? == 15
                && self.regs.read(true, 3)? == 0x1182_41f8,
            "wrong DSP FIR window or call"
        );
        let first = self.memory.changes.len();
        self.until(0x1181_bef4)?;
        let mut take = self.loop_schedule();
        let _base = take(0x01f3_d078, true)?;
        let _reload = take(0x077c_03a2, true)?;
        self.until(0x1181_bf04)?;
        self.fir_kernel(groups)?;
        self.until(0x1182_41f8)?;
        self.until(link)?;
        self.check_loop_entry()?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(output..output + 48),
            "incomplete DSP FIR output"
        );
        Ok(output)
    }

    // The compact decoder also accepts a zero opcode as L3 ADD, so a
    // damaged instruction in this fixed setup loop would otherwise run
    // silently. Check the exact observed forms before replaying it.
    fn check_symmetric_fir_loop(&self) -> Result<()> {
        const OPS: &[ScheduledOp] = &[
            ScheduledOp {
                pc: 0x1182_41c4,
                bits: 0x0ce6,
                short: true,
                parallel: true,
            },
            ScheduledOp {
                pc: 0x1182_41c6,
                bits: 0x62c6,
                short: true,
                parallel: false,
            },
            ScheduledOp {
                pc: 0x1182_41c8,
                bits: 0x028c_3724,
                short: false,
                parallel: false,
            },
            ScheduledOp {
                pc: 0x1182_41cc,
                bits: 0x2c6e,
                short: true,
                parallel: false,
            },
            ScheduledOp {
                pc: 0x1182_41ce,
                bits: 0x2c67,
                short: true,
                parallel: true,
            },
            ScheduledOp {
                pc: 0x1182_41d0,
                bits: 0xd246,
                short: true,
                parallel: false,
            },
            ScheduledOp {
                pc: 0x1182_41d2,
                bits: 0x0c6e,
                short: true,
                parallel: false,
            },
            ScheduledOp {
                pc: 0x1182_41d4,
                bits: 0x1c66,
                short: true,
                parallel: true,
            },
            ScheduledOp {
                pc: 0x1182_41d6,
                bits: 0x0d54,
                short: true,
                parallel: false,
            },
        ];
        for entry in OPS {
            let op = fetch(&self.memory.bytes, entry.pc)?;
            ensure!(
                op.bits == entry.bits
                    && op.short == entry.short
                    && op.parallel == entry.parallel
                    && (op.header >> 16) & 7 == 4,
                "unexpected DSP FIR loop instruction at {:#010x}",
                entry.pc
            );
        }
        Ok(())
    }

    fn fir_kernel(&mut self, groups: u32) -> Result<()> {
        // One iteration consumes four coefficients for each of four
        // neighbouring outputs. SPMASK seeds the pointers and the
        // rounding bias and retains the centre coefficient in B29.
        self.pipeline(
            0x1181_c030,
            7,
            groups,
            &[
                (0x1181_bf0c, 0x000f_0000),
                (0x1181_bf10, 0x0878_0fda),
                (0x1181_bf14, 0x08eb_d078),
                (0x1181_bf20, 0x2ce7),
                (0x1181_bf22, 0x0ca0),
                (0x1181_bf24, 0x02fb_907a),
                (0x1181_bf32, 0x2c67),
                (0x1181_bf34, 0x0384_a358),
                (0x1181_bf40, 0x000b_0000),
                (0x1181_bf44, 0x0223_e05a),
                (0x1181_bf48, 0x0023_0000),
                (0x1181_bf4c, 0x0d9c_9ce2),
                (0x1181_bf50, 0xec66),
                (0x1181_bf52, 0xaf56),
                (0x1181_bf54, 0x0378_da42),
                (0x1181_bf64, 0xac66),
                (0x1181_bf66, 0x111d),
                (0x1181_bf78, 0x6c66),
                (0x1181_bf84, 0x0480_0040),
                (0x1181_bf9c, 0x0017_0000),
                (0x1181_bfa0, 0x0800_a358),
                (0x1181_bfa4, 0x0e20_16a0),
                (0x1181_bfb4, 0x000f_0000),
                (0x1181_bfb8, 0x0380_a358),
                (0x1181_bfd0, 0x036c_0fda),
                (0x1181_bfd4, 0x00b3_0000),
                (0x1181_bfd8, 0x0400_0028),
                (0x1181_bfdc, 0x046c_06a2),
                (0x1181_bfe0, 0x03ec_08f2),
                (0x1181_bff4, 0x00a3_0000),
                (0x1181_bff8, 0x08ec_08f2),
                (0x1181_bffc, 0x0ec6_2ff2),
            ],
        )
    }

    // SPRUFE8B §7.9.6. SPMASKR reloads the unmasked instructions
    // while the outer code resets pointers and sums. Serialize the
    // independent epilogue and reset here. The conditional branch
    // returns to the instruction *after* SPKERNEL on each reload.
    pub(in crate::dsp::reset::engine) fn fir_groups(
        &mut self,
        groups: u32,
        once: &[(u32, Op)],
        body: &[(u32, Op)],
        last: Op,
    ) -> Result<()> {
        let reloads = self
            .regs
            .read(false, 0)?
            .checked_add(1)
            .context("DSP FIR reload count overflow")?;
        // The descriptor shape holds the tap count and output count.
        // Reloads cover four outputs each, independent of the coefficient
        // group count: 65-tap FM runs eight groups for six reloads, while
        // APRS runs eight groups for three reloads (12 outputs).
        let outputs = self.regs.read(false, 8)?;
        let taps = self.regs.read(true, 6)?;
        ensure!(
            matches!((groups, outputs), (4, 24) | (8, 12 | 24))
                && taps == groups * 4 + 1
                && reloads == outputs / 4
                && self.regs.ilc == groups - 1
                && last.next == 0x1181_c030
                && body.last().is_some_and(|&(n, _)| n == 18),
            "wrong DSP FIR schedule"
        );
        for remaining in (0..reloads).rev() {
            ensure!(
                self.regs.read(false, 0)? == remaining && self.regs.read(true, 31)? == groups,
                "wrong DSP FIR reload"
            );
            self.filter_loop(
                7,
                groups,
                if remaining == reloads - 1 { once } else { &[] },
                body,
                last,
            )?;
            self.until(0x1181_c084)?;
            let mut take = self.loop_schedule();
            let _reload = take(0x3c66, true)?;
            let advance = take(0x05b0, true)?;
            let store = take(0x0274_3744, false)?;
            self.check_budget(1)?;
            self.shared_packet([advance, store])?;
            self.pc = store.next;
            self.until(0x1181_c0a8)?;
            // The branch and five delay slots initialize all eight sums.
            for _ in 0..6 {
                self.issue()?;
            }
            ensure!(
                self.pc
                    == if remaining == 0 {
                        0x1181_c0cc
                    } else {
                        last.next
                    },
                "wrong DSP FIR outer branch"
            );
            self.check_loop_entry()?;
        }
        Ok(())
    }
}
