// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The V1.03 channel mode 2 branch. The radio chooses this path in
//! the normal MODE cycle. The DSP consumes real descriptors, runs
//! the receiver and queues its own mailbox notifications.

#[cfg(test)]
mod tests;

use super::Cpu;
use anyhow::{Result, ensure};

impl Cpu {
    pub(super) fn mode_two(&mut self, base: u32) -> Result<()> {
        let sp = self.regs.read(true, 15)?;
        let metric = self.regs.read(false, 12)?;
        self.until(0x1180_99a0)?;
        ensure!(
            self.regs.read(false, 4)? == base + 0x1350
                && self.regs.read(true, 4)? == sp + 104
                && self.regs.read(false, 6)? == 0x1182_d548
                && self.regs.read(true, 3)? == 0x1180_d3c0,
            "unexpected DSP mode 2 call"
        );
        // Ordinary execute packets choose which of these optional loops
        // run. Unrecognized opcodes and schedules fail in the decoder.
        while self.pc != 0x1180_d3c0 {
            self.retire()?;
            match self.pc {
                0x1180_9d0c => self.pipeline(
                    0x1180_9d88,
                    4,
                    12,
                    &[
                        (0x1180_9d1c, 0x0033_0000),
                        (0x1180_9d20, 0x039c_2b28),
                        (0x1180_9d24, 0x025e_c0ea),
                        (0x1180_9d2c, 0x0013_0000),
                        (0x1180_9d30, 0x039e_c0e8),
                        (0x1180_9d34, 0x2c67),
                        (0x1180_9d36, 0xd246),
                        (0x1180_9d38, 0x2ce6),
                        (0x1180_9d3a, 0xb3c7),
                        (0x1180_9d40, 0x2ce6),
                        (0x1180_9d42, 0x9347),
                        (0x1180_9d50, 0x0043_0000),
                        (0x1180_9d54, 0x1400_1afc),
                    ],
                )?,
                0x1180_9d9a => self.pipeline(
                    0x1180_9dcc,
                    2,
                    12,
                    &[
                        (0x1180_9da6, 0x2d66),
                        (0x1180_9da8, 0x0417_af28),
                        (0x1180_9dac, 0x2d66),
                        (0x1180_9db0, 0x0420_7f68),
                    ],
                )?,
                0x1180_9df8 => self.pipeline(
                    0x1180_9e14,
                    2,
                    6,
                    &[(0x1180_9e08, 0x2c67), (0x1180_9e0a, 0x7686)],
                )?,
                0x1182_4200 => self.call_24200()?,
                0x1182_7560 => self.mode_two_fir(base)?,
                0x1182_8360 => self.pcm_samples(4)?,
                0x1182_6640 => self.pcm_samples(24)?,
                0x1181_1ecc => self.dv_ring_loop()?,
                0x1180_a08e => self.pipeline(
                    0x1180_a0b0,
                    2,
                    6,
                    &[(0x1180_a0a6, 0x2c67), (0x1180_a0a8, 0xd586)],
                )?,
                0x1180_a248 => self.mode_two_padding()?,
                0x1180_a29a => self.pipeline(
                    0x1180_a2d8,
                    2,
                    4,
                    &[
                        (0x1180_a2ae, 0x2d66),
                        (0x1180_a2b0, 0x041d_f7a8),
                        (0x1180_a2b4, 0xad66),
                        (0x1180_a2b8, 0x041f_9ae8),
                        (0x1180_a2c0, 0x0480_4eec),
                    ],
                )?,
                0x1182_7520 => self.audio_fir()?,
                0x8000_8c22 => self.dv_shared_loop()?,
                _ => self.mode_two_setup(base)?,
            }
        }
        ensure!(
            self.regs.read(true, 15)? == sp && self.regs.read(false, 12)? == metric,
            "DSP mode 2 failed to restore caller"
        );
        Ok(())
    }

    // History clears and filter initialization run when the guest
    // changes channel mode. clear_runs checks every cleared byte.
    fn mode_two_setup(&mut self, base: u32) -> Result<()> {
        match self.pc {
            0x1182_6a3a => self.clear_runs(
                base,
                &[
                    (0x1182_6a3a, 0x1182_6a4e, 7, 0x1368, 8, 0),
                    (0x1182_6a5a, 0x1182_6a6c, 2, 0x13a0, 2, 0),
                ],
            )?,
            0x1182_75fa => {
                self.clear_runs(base, &[(0x1182_75fa, 0x1182_760c, 78, 0x2978, 2, 0)])?;
            }
            0x1182_75ba => {
                self.clear_runs(base, &[(0x1182_75ba, 0x1182_75cc, 87, 0x2a20, 4, 0)])?;
            }
            0x1182_1a68 => self.clear_runs(
                base,
                &[
                    (0x1182_1a68, 0x1182_1a76, 7, 0x1368, 8, 2),
                    (0x1182_1a86, 0x1182_1a90, 2, 0x13a0, 2, 0),
                ],
            )?,
            0x1181_4f88 => {
                self.clear_runs(base, &[(0x1181_4f88, 0x1181_4f96, 82, 0x1444, 8, 1)])?;
            }
            0x1181_d864 => self.clear_runs(
                base,
                &[
                    (0x1181_d864, 0x1181_d870, 5, 0x20e6, 4, 1),
                    (0x1181_d880, 0x1181_d88a, 6, 0x20fa, 8, 0),
                    (0x1181_d896, 0x1181_d8a0, 2, 0x212a, 1, 0),
                    (0x1181_d8aa, 0x1181_d8b8, 5, 0x212c, 8, 0),
                ],
            )?,
            0x1181_4fd4 => self.pipeline(
                0x1181_5032,
                4,
                21,
                &[
                    (0x1181_4fec, 0x2fe7),
                    (0x1181_4fee, 0x0627),
                    (0x1181_4ff0, 0x0804_882a),
                    (0x1181_4ff4, 0x0183_e428),
                    (0x1181_4ff8, 0x0328_6078),
                    (0x1181_5004, 0x2fe7),
                    (0x1181_5006, 0x05a6),
                    (0x1181_500c, 0x03a8_61e0),
                    (0x1181_5010, 0x03a8_d1e2),
                    (0x1181_5014, 0x0727),
                    (0x1181_5016, 0x2c67),
                    (0x1181_5018, 0x0441_5078),
                ],
            )?,
            0x1181_d8ca => self.pipeline(
                0x1181_d8e2,
                2,
                13,
                &[(0x1181_d8d2, 0x2c67), (0x1181_d8d4, 0x05b0)],
            )?,
            0x1181_d8ee => self.pipeline(0x1181_d90e, 5, 10, &[])?,
            _ => self.mode_two_windows()?,
        }
        Ok(())
    }

    fn mode_two_windows(&mut self) -> Result<()> {
        match self.pc {
            0x1180_938c => self.pipeline(
                0x1180_93a0,
                1,
                32,
                &[(0x1180_938e, 0x2c67), (0x1180_9390, 0x0626)],
            )?,
            0x1180_93b4 => self.pipeline(
                0x1180_93cc,
                1,
                32,
                &[(0x1180_93b8, 0x2c67), (0x1180_93ba, 0x0626)],
            )?,
            0x1180_93e8 => self.pipeline(
                0x1180_93fa,
                1,
                24,
                &[(0x1180_93ec, 0x2c67), (0x1180_93ee, 0x0626)],
            )?,
            0x1180_9408 => self.pipeline(
                0x1180_9444,
                2,
                8,
                &[
                    (0x1180_940e, 0xace6),
                    (0x1180_9410, 0x0727),
                    (0x1180_9412, 0x1bf7),
                    (0x1180_9418, 0x2c67),
                    (0x1180_941a, 0x6406),
                    (0x1180_9428, 0x6c67),
                    (0x1180_942a, 0x0726),
                    (0x1180_942c, 0x1af6),
                ],
            )?,
            0x8000_83ec => self.pipeline(0x8000_83f6, 1, 4, &[])?,
            0x1180_9880 => self.pipeline(
                0x1180_98d8,
                4,
                4,
                &[
                    (0x1180_989a, 0x2c67),
                    (0x1180_98a0, 0xf246),
                    (0x1180_98a2, 0xac66),
                    (0x1180_98a4, 0x0318_0284),
                    (0x1180_98b4, 0x2d66),
                    (0x1180_98b6, 0x0dd2),
                    (0x1180_98c0, 0x2c67),
                    (0x1180_98c2, 0xb2c6),
                ],
            )?,
            _ => self.issue()?,
        }
        Ok(())
    }

    // The same SIMD kernel as the six-tap filter, now sliding a
    // 55-tap window over all 24 input samples.
    fn mode_two_fir(&mut self, base: u32) -> Result<()> {
        let desc = self.regs.read(false, 4)?;
        let history = base + 0x2978;
        let input = self.regs.read(false, 6)?;
        let output = self.regs.read(true, 4)?;
        ensure!(
            desc == base + 0x2940
                && self.bank::<3>(desc)? == [0x1183_c600, history, 0x0037_0018]
                && self.regs.read(true, 3)? == 0x1180_9df6
                && self.regs.read(true, 15)?.checked_add(200) == Some(input)
                && input.checked_add(48) == Some(output)
                && output.checked_add(48).is_some(),
            "unexpected DSP mode 2 FIR call"
        );
        let carry = self.halfwords::<54>(history + 48)?;
        let samples = self.halfwords::<24>(input)?;
        self.until(0x1182_66ec)?;
        self.pipeline(0x1182_66f8, 1, 54, &[])?;
        self.until(0x1182_6706)?;
        self.pipeline(
            0x1182_6718,
            2,
            6,
            &[(0x1182_670c, 0x2c67), (0x1182_670e, 0x72c6)],
        )?;
        self.until(0x1181_cf60)?;
        ensure!(
            self.regs.read(false, 4)? == history
                && self.regs.read(true, 4)? == 0x1183_c600
                && self.regs.read(false, 6)? == output
                && self.regs.read(true, 6)? == 55
                && self.regs.read(false, 8)? == 24
                && self.regs.read(true, 3)? == 0x1182_7588
                && self.halfwords(history)? == carry
                && self.halfwords(history + 108)? == samples,
            "unexpected DSP mode 2 FIR window"
        );
        let first = self.memory.changes.len();
        self.until(0x1181_cfa8)?;
        self.short_fir_kernel(14)?;
        self.until(0x1182_7588)?;
        self.until(0x1180_9df6)?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(output..output + 48),
            "incomplete DSP mode 2 FIR output"
        );
        self.check_loop_entry()
    }

    // The guest interleaves one zero with each of four converted
    // samples before the second FIR. SPLOOPW predicates the store on B0.
    fn mode_two_padding(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let mut take = self.loop_schedule();
        let _ = take(0x2083_e000, false)?;
        let _ = take(0x2c67, true)?;
        let reset = take(0x0426, false)?;
        let _ = take(0x2ee6, true)?;
        let zero = take(0x8607, true)?;
        let pointer = take(0xb1cf, true)?;
        let inc = take(0x2430, false)?;
        let write = take(0x2214_36f6, true)?;
        let low = take(0x11e2, false)?;
        let stop = take(0x0867, false)?;
        let _ = take(0x2c6e, false)?;
        let _ = take(0x0c6e, false)?;
        let last = take(0x1c66, false)?;
        let address = self.regs.read(false, 3)?;
        let first = self.memory.changes.len();
        self.check_budget(9)?;
        self.progress.wide += 1;
        self.shared_packet([])?;
        self.shared_packet([reset])?;
        self.shared_packet([zero, pointer, inc])?;
        for stage in 0..3 {
            ensure!(
                self.regs.read(true, 0)? == u32::from(stage == 0),
                "unexpected DSP mode 2 padding predicate"
            );
            self.shared_packet([write, low])?;
            self.shared_packet([stop, inc])?;
        }
        ensure!(
            self.regs.read(false, 0)? == 3
                && self.regs.read(false, 3)? == 4
                && address.checked_add(4) == Some(self.regs.read(true, 5)?)
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(first)
                    .copied()
                    .eq((address..address + 4).map(|a| (a, 0))),
            "incorrect DSP mode 2 padding"
        );
        self.pc = last.next;
        Ok(())
    }
}
