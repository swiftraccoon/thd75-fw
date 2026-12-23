// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The open receive path uses different inputs for the four-sample
//! side chain and the eight-sample audio filter.

use super::{Cpu, Impulse};
use crate::dsp::reset::packet::{Op, fetch};
use anyhow::{Result, ensure};

#[cfg(test)]
mod tests;

impl Cpu {
    // The half-rate loop appears in five identical copies. The voice
    // path uses 0x1180_6608; the 9600 APRS path reaches 0x1181_48f4 and
    // 0x1181_4934. The paths that reach 0x1181_2d88 and 0x1181_3b54
    // have not been identified.
    fn half_rate_schedule(&self) -> impl FnMut(u32, bool) -> Result<Op> + Copy + '_ {
        let mut pc = self.pc;
        move |bits, parallel| {
            let op = fetch(&self.memory.bytes, pc)?;
            let expansion = match pc & !31 {
                0x1181_4920 => 0x2_0000,
                _ => 0,
            };
            ensure!(
                op.bits == bits
                    && op.parallel == parallel
                    && op.short
                        == (!matches!(bits, 0 | 0x2000 | 0x4000 | 0x6000 | 0x8000)
                            && u16::try_from(bits).is_ok())
                    && op.header & 0x001f_c000 == expansion,
                "unexpected DSP loop instruction at {pc:#010x}"
            );
            pc = op.next;
            Ok(op)
        }
    }

    // [A0] SPLOOPW with II=2. The first increment is captured in A3.
    // Counting the marker as cycle 0, B0 clears A0 in cycle 4.
    // Cycle 5 samples zero for the boundary at 8. The two trailing
    // stages keep advancing A4 without overwriting A3.
    pub(in crate::dsp::reset::engine) fn skip_even_sample(&mut self) -> Result<()> {
        ensure!(
            matches!(
                self.pc,
                0x1180_6608 | 0x1181_2d88 | 0x1181_3b54 | 0x1181_48f4 | 0x1181_4934
            ),
            "unexpected DSP half-rate loop entry"
        );
        // The APRS copy enters with a pending A5 load that retires
        // during the loop. The loop only reads and writes A0, A3, A4,
        // B0 and B4, so allow a load to another register that matures
        // within the nine cycles.
        ensure!(
            self.branches.is_empty()
                && self.link.is_none()
                && self.loop_start.is_none()
                && self.loads.iter().all(|load| {
                    load.due <= self.clock + 9
                        && !matches!((load.bank, load.reg), (false, 0 | 3 | 4) | (true, 0 | 4))
                }),
            "pending DSP operation at half-rate loop"
        );
        let mut take = self.half_rate_schedule();
        let _marker = take(0xc083_e000, false)?;
        let _mask = take(0x2ce7, true)?;
        let init = take(0x81c6, true)?;
        let reset = take(0x0427, false)?;
        let advance = take(0x4640, true)?;
        let count = take(0x2441, false)?;
        let low = take(0x1263, true)?;
        let save = take(0xc190_0fd8, false)?;
        let stop = take(0x886e, false)?;
        let _nop = take(0x2c6e, false)?;
        let _nop = take(0x0c6e, false)?;
        let end = take(0x1c66, false)?;
        let input = self.regs.read(false, 3)?;
        self.check_budget(9)?;
        self.progress.wide += 1;
        self.shared_packet([])?;
        self.shared_packet([init, reset])?;
        self.shared_packet([advance, count])?;
        for stage in 0..3 {
            ensure!(
                self.regs.read(false, 0)? == u32::from(stage == 0),
                "unexpected DSP half-rate predicate"
            );
            self.shared_packet([low, save])?;
            self.shared_packet([advance, count, stop])?;
        }
        ensure!(
            self.regs.read(false, 3)? == input.wrapping_add(2)
                && self.regs.read(false, 4)? == input.wrapping_add(8)
                && self.regs.read(true, 0)? == 3
                && self.regs.read(true, 4)? == 4,
            "invalid DSP half-rate stride"
        );
        self.pc = end.next;
        Ok(())
    }

    // Each receiver owns a filter descriptor at channel + 56. Its
    // histories are relative to that descriptor, while the two mixer
    // banks are adjacent and the coefficient arrays are shared.
    pub(super) fn open_voice(&mut self, filter: u32, mix: u32) -> Result<Impulse> {
        let dest = self.open_input()?;
        let input = self.halfwords(dest)?;
        let output = self.receive_fir(filter, dest)?;
        let filtered = self.halfwords(output)?;
        let decimated = self.decimate_fir(output)?;
        let second = self.short_fir(filter, output + 48)?;
        let half_rate = self.voice_filters(filter, mix)?;
        let mix = self.bank(mix)?;
        Ok(Impulse {
            input,
            filtered,
            decimated,
            second,
            half_rate,
            mix,
        })
    }

    // The six-tap output replaces the Q15 input at SP+296. Half
    // of it goes through the five-section cascade. The default mode
    // then branches back to the earlier eight samples at SP+392.
    fn voice_filters(&mut self, filter: u32, mix: u32) -> Result<[i16; 4]> {
        let sp = self.regs.read(true, 15)?;
        let mode = self.memory.load(filter + 0x74, 1)?;
        ensure!(
            self.pc == 0x1180_65fc
                && sp.checked_add(408).is_some()
                && self.regs.read(false, 11)? == filter
                && self.regs.read(true, 12)? == mix
                && mode <= 2,
            "unsupported DSP voice call or mode"
        );
        self.until(0x1180_6608)?;
        for pair in 0..4 {
            ensure!(
                self.regs.read(true, 1)? == 4 - pair
                    && self.regs.read(false, 3)? == sp + 296 + pair * 4
                    && self.regs.read(false, 5)? == sp + 344 + pair * 2,
                "wrong DSP half-rate count or pointer"
            );
            self.skip_even_sample()?;
            self.until(if pair == 3 { 0x1182_8360 } else { 0x1180_6608 })?;
        }
        ensure!(
            self.regs.read(true, 3)? == 0x1180_6660
                && self.regs.read(true, 4)? == sp + 344
                && self.regs.read(false, 4)? == sp + 8,
            "wrong half-rate input"
        );
        let half_rate = self.halfwords(sp + 344)?;
        self.pcm_samples(4)?;
        self.issue()?;
        self.receive_biquad(filter)?;
        if mode != 0 {
            self.tone_filters(filter, mode)?;
        }
        self.until(0x1182_8360)?;
        ensure!(
            self.regs.read(true, 3)? == 0x1180_67e8
                && self.regs.read(true, 4)? == sp + 392
                && self.regs.read(false, 4)? == sp + 104,
            "wrong DSP audio input"
        );
        self.eight_samples()?;
        self.voice_gain(sp, filter)?;
        self.voice_mix(sp, filter, mix)?;
        Ok(half_rate)
    }

    // The guest accumulates nine half-rate blocks for CTCSS or twelve
    // for DCS. Both paths decimate to four words before filtering.
    fn tone_decimator(&mut self, input: u32, stride: u32, end: u32) -> Result<()> {
        self.retire()?;
        let output = self.regs.read(true, 15)?.wrapping_add(8);
        ensure!(
            self.regs.read(false, 4)? == input && self.regs.read(true, 5)? == output,
            "wrong DSP tone pointers"
        );
        self.pipeline(end, 1, 4, &[])?;
        for i in 0..4 {
            ensure!(
                self.bank::<1>(input + i * stride)? == self.bank::<1>(output + i * 4)?,
                "wrong DSP tone decimation"
            );
        }
        Ok(())
    }

    // Follow the guest's branches through the channel-specific detector.
    // The DSP itself determines the code and reports acquisition and loss.
    fn tone_filters(&mut self, filter: u32, mode: u64) -> Result<()> {
        while self.pc != 0x1182_8360 {
            match self.pc {
                0x1181_d9b0 if mode == 1 => self.tone_decimator(filter + 0x160, 36, 0x1181_d9c8)?,
                0x1180_dc50 if mode == 2 => self.tone_decimator(filter + 0x884, 48, 0x1180_dc66)?,
                0x1182_21c0 => {
                    self.retire()?;
                    self.receive_biquad(filter)?;
                }
                0x1180_de04 if mode == 2 => {
                    self.retire()?;
                    self.pipeline(
                        0x1180_deb8,
                        7,
                        16,
                        &[
                            (0x1180_de10, 0x2ce6),
                            (0x1180_de12, 0xf1c7),
                            (0x1180_de18, 0x6ce7),
                            (0x1180_de1a, 0x25c6),
                            (0x1180_de20, 0x05d6),
                            (0x1180_de22, 0xd1c7),
                        ],
                    )?;
                }
                // Only candidate DCS words reach the table lookup.
                0x1180_e0f4 if mode == 2 => {
                    self.retire()?;
                    self.pipeline(
                        0x1180_e128,
                        1,
                        16,
                        &[(0x1180_e108, 0x2c67), (0x1180_e10a, 0x81c6)],
                    )?;
                }
                _ => self.issue()?,
            }
        }
        Ok(())
    }

    // Scale the four pairs, then clamp even and odd samples in
    // separate register files. Both stores advance by two floats.
    fn voice_gain(&mut self, sp: u32, filter: u32) -> Result<()> {
        self.until(0x1180_67ea)?;
        self.pipeline(
            0x1180_6824,
            2,
            4,
            &[
                (0x1180_67f8, 0x0043_0000),
                (0x1180_6800, 0x042d_4264),
                (0x1180_6812, 0x2d66),
                (0x1180_6814, 0x083d_11a0),
            ],
        )?;
        self.until(0x1180_6850)?;
        ensure!(
            self.regs.read(false, 3)? == sp + 104 && self.regs.read(true, 6)? == sp + 108,
            "wrong DSP audio clamp pointers"
        );
        self.pipeline(
            0x1180_68ac,
            3,
            4,
            &[
                (0x1180_685a, 0x2d66),
                (0x1180_6860, 0x029e_c0e8),
                (0x1180_6864, 0x2ce6),
                (0x1180_6866, 0xb247),
                (0x1180_6868, 0x2ce6),
                (0x1180_686a, 0x92c7),
            ],
        )?;
        self.until(0x1182_21c0)?;
        self.receive_biquad(filter)
    }

    fn voice_mix(&mut self, sp: u32, filter: u32, mix: u32) -> Result<()> {
        self.issue()?;
        ensure!(
            self.pc == 0x1182_7520
                && self.regs.read(false, 4)? == filter + 0x44
                && self.bank::<2>(filter + 0x44)? == [0x1182_9ae8, filter + 0xff8]
                && self.regs.read(false, 6)? == sp + 8
                && self.regs.read(true, 4)? == sp + 104,
            "wrong DSP audio FIR arguments for filter {filter:#010x}"
        );
        self.audio_fir()?;
        self.until(0x1180_68da)?;
        let start = self.memory.changes.len();
        self.pipeline(
            0x1180_6918,
            2,
            4,
            &[
                (0x1180_68ee, 0x2d66),
                (0x1180_68f0, 0x080c_8128),
                (0x1180_68f4, 0x2d66),
                (0x1180_68f8, 0x0820_d9e8),
                (0x1180_690a, 0x2d66),
                (0x1180_690c, 0x04b0_16a0),
            ],
        )?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .map(|&(a, _)| a)
                .eq(mix..mix + 32),
            "incomplete DSP mix at {mix:#010x}"
        );
        Ok(())
    }
}
