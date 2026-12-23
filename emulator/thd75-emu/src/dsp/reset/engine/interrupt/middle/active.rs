// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Receive channels after the guest state machine reaches state 3.

mod aprs;
mod dv_loop;
mod lookup;
mod mode_two;
mod oscillator;
mod paired;
mod product;
mod short_filter;

use super::{CHANNELS, Cpu, Impulse, word};
use anyhow::{Context as _, Result, ensure};

impl Cpu {
    pub(super) fn active_channel(
        &mut self,
        base: u32,
        channel: u32,
        voice: &mut Option<Impulse>,
    ) -> Result<u16> {
        let band = if channel == 0 { 'A' } else { 'B' };
        if matches!(self.memory.load(base + 5, 1)?, 4..=7) {
            self.paired_filters(base)
                .with_context(|| format!("processing DSP band {band} filters"))?;
            ensure!(
                self.regs.read(false, 12)? == 6000,
                "DSP default metric clobbered"
            );
            return Ok(6000);
        }
        let metric = self
            .process_channel(base, channel)
            .with_context(|| format!("processing DSP band {band}"))?;
        if self.regs.read(false, 0)? != 0 {
            // Both channels feed the guest mixer. Only band A supplies
            // the intermediate samples shown by the receive probe.
            let impulse = self
                .open_voice(base + 56, 0x1182_d388 + 32 * channel)
                .with_context(|| format!("filtering open DSP band {band}"))?;
            if channel == 0 {
                *voice = Some(impulse);
            }
        }
        self.until(0x1180_6918)?;
        // The shared filter FIR is called from the channel tail. Route it
        // through the same modeled guest function as the other FIR calls.
        while self.pc != 0x1180_d38c {
            match self.pc {
                0x1182_7520 => {
                    let sp = self.regs.read(true, 15)?;
                    ensure!(
                        self.regs.read(false, 4)? == 0x1183_5b50
                            && self.regs.read(true, 3)? == 0x1181_c2d2
                            && self.regs.read(true, 4)? == sp.wrapping_add(8)
                            && self.regs.read(false, 6)? == sp.wrapping_add(0x1e0),
                        "unexpected DSP shared FIR call"
                    );
                    self.audio_fir()?;
                    self.until(0x1181_c2d4)?;
                    self.aprs_abs()?;
                }
                0x1181_c3a0 => self.aprs_loop()?,
                0x1181_c448 => self.aprs_tail_loop()?,
                0x1180_e290 => self.aprs_demod_loop()?,
                0x8000_8102 => self.aprs_shift_loop()?,
                0x1180_e700 => self.aprs_deinterleave_loop()?,
                0x1180_e6ba => self.aprs_interleave_loop()?,
                0x1180_e674 => self.aprs_load_loop()?,
                0x1180_e53c => self.aprs_byte_scan_loop()?,
                0x1181_1ecc => self.aprs_offset_loop()?,
                0x1180_e308 => self.aprs_loop_two()?,
                0x1182_6646 => self.aprs_pcm_loop()?,
                0x1181_cf84 => self.aprs_q15_reload()?,
                0x1181_cfa8 => self.aprs_q15_fir_loop()?,
                0x1182_66ec => self.aprs_copy_loop()?,
                0x1182_6706 => self.aprs_fir_window_loop()?,
                0x1180_e74c => self.aprs_voice_loop()?,
                0x1180_e776 => self.aprs_voice_loop_two()?,
                0x1180_e7c4 => self.aprs_voice_loop_three()?,
                0x1181_bf04 => self.aprs_fir_loop()?,
                0x1182_4188 => self.aprs_pre_loop()?,
                0x1182_41c4 => self.aprs_post_loop()?,
                0x1182_4224 => self.aprs_detect_loop()?,
                _ => self.issue()?,
            }
        }
        self.retire()?;
        ensure!(
            self.regs.read(false, 12)? == u32::from(metric),
            "DSP band {band} metric clobbered"
        );
        if self.memory.load(base + 5, 1)? == 2 {
            self.mode_two(base)?;
        }
        Ok(metric)
    }

    // The shared filter tail copies twelve doublewords while clearing
    // each single-precision sign bit. The SPLOOPD count is B4 plus two.
    pub(in crate::dsp::reset::engine) fn aprs_abs(&mut self) -> Result<()> {
        ensure!(self.pc == 0x1181_c2d4, "unexpected DSP APRS kernel entry");
        let count = self
            .regs
            .read(true, 4)?
            .checked_add(2)
            .context("DSP APRS block count overflow")?;
        ensure!(count == 12, "unexpected DSP APRS block count");
        self.pipeline(
            0x1181_c2fa,
            2,
            count,
            &[
                (0x1181_c2e2, 0x2ce6),
                (0x1181_c2e4, 0x047c_1fda),
                (0x1181_c2f0, 0xac66),
                (0x1181_c2f2, 0x5f37),
            ],
        )
    }

    // Both paths reach the second high-pass filter. Its output is
    // converted to Q15 only when the guest opens the receive gate.
    pub(in crate::dsp::reset::engine::interrupt) fn process_channel(
        &mut self,
        base: u32,
        channel: u32,
    ) -> Result<u16> {
        ensure!(
            self.pc == 0x1180_d174
                && CHANNELS.get(usize::try_from(channel)?) == Some(&base)
                && self.memory.load(0x1183_4570 + 4 * channel, 1)? == 3,
            "unexpected active DSP channel"
        );
        // Mode 1 is FM Narrow. The V1.03 guest takes the same receive
        // path as mode 0, so the mode byte is not branched on here.
        ensure!(
            matches!(self.memory.load(base + 5, 1)?, 0..=2),
            "unsupported DSP channel mode {}",
            self.memory.load(base + 5, 1)?
        );
        let input = word(&self.memory, base + 8)?;
        let polarity = self.memory.load(base + 6, 1)?;
        let output = 0x1182_d3c8 + channel * 96;
        ensure!(
            input == 0x1182_d208 + channel * 96 && polarity <= 1,
            "invalid DSP channel input"
        );
        self.channel_polarity(input, polarity == 1)?;
        self.until(0x1180_d350)?;
        let metric = u16::try_from(self.regs.read(false, 4)?)?;
        ensure!(metric <= 12_000, "DSP channel metric outside range");
        self.until(0x1180_5b40)?;
        ensure!(
            self.regs.read(false, 4)? == base + 56
                && self.regs.read(true, 3)? == 0x1180_d38c
                && self.regs.read(false, 6)? == output,
            "incorrect DSP receive filter call"
        );
        self.channel_resets()?;
        self.scale_channel(base, output)?;
        self.until(0x1180_6508)?;
        ensure!(
            self.regs.read(false, 11)? == base + 56
                && u64::from(self.regs.read(false, 0)?) == self.memory.load(base + 61, 1)?,
            "incorrect DSP receive gate"
        );
        Ok(metric)
    }

    fn channel_polarity(&mut self, input: u32, negate: bool) -> Result<()> {
        // SPMASK at 0x1180D322 initializes A8 once. The parallel SET
        // still rebuilds A4 for every pair of sign-bit XORs.
        if negate {
            self.until(0x1180_d304)?;
            self.pipeline(
                0x1180_d340,
                2,
                12,
                &[
                    (0x1180_d312, 0x2ce6),
                    (0x1180_d314, 0x06a7),
                    (0x1180_d316, 0x2c67),
                    (0x1180_d318, 0x0217_ff8a),
                    (0x1180_d322, 0x2c67),
                    (0x1180_d328, 0x0418_1fd8),
                ],
            )?;
        } else {
            self.until(0x1180_d2dc)?;
            self.pipeline(
                0x1180_d2f4,
                2,
                12,
                &[(0x1180_d2e8, 0x2c67), (0x1180_d2ea, 0x7246)],
            )?;
        }
        self.until(0x1181_f860)?;
        let stack = self.regs.read(true, 4)?;
        ensure!(
            self.regs.read(true, 15)?.checked_add(8) == Some(stack)
                && stack.checked_add(96).is_some(),
            "invalid DSP channel workspace"
        );
        let sign = if negate { 1 << 31 } else { 0 };
        for offset in (0..96).step_by(4) {
            ensure!(
                word(&self.memory, stack + offset)? == word(&self.memory, input + offset)? ^ sign,
                "incorrect DSP channel polarity"
            );
        }
        Ok(())
    }

    fn scale_channel(&mut self, base: u32, output: u32) -> Result<()> {
        self.until(0x1180_63e4)?;
        let first = self.memory.changes.len();
        self.pipeline(
            0x1180_6428,
            2,
            12,
            &[
                (0x1180_63fa, 0x2d66),
                (0x1180_6400, 0x0831_6128),
                (0x1180_6404, 0x2d66),
                (0x1180_6408, 0x0820_2568),
                (0x1180_6416, 0x2d66),
                (0x1180_6418, 0x04b4_16a0),
            ],
        )?;
        // The first store retains the high-pass filter state across frames.
        let stores = (base + 72..base + 76).chain(output..output + 96);
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(address, _)| address)
                .eq(stores),
            "incorrect DSP receive filter stores"
        );
        Ok(())
    }

    // A4 and B17 initially point to the 24-halfword destination.
    // A4 advances during conversion. The FIR caller keeps B17 intact.
    pub(in crate::dsp::reset::engine::interrupt) fn open_input(&mut self) -> Result<u32> {
        ensure!(
            self.pc == 0x1180_6508 && self.regs.read(false, 0)? == 1,
            "expected open DSP channel"
        );
        self.until(0x1182_4200)?;
        let output = self.regs.read(false, 4)?;
        ensure!(
            self.regs.read(true, 3)? == 0x1180_6520,
            "wrong DSP receive Q15 link"
        );
        self.call_24200()?;
        ensure!(
            self.regs.read(true, 17)? == output,
            "lost DSP receive Q15 buffer"
        );
        Ok(output)
    }
}
