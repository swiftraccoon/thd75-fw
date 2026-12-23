// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! First receive pass. The input lane is selected through A11 by the
//! guest. Conversion applies the firmware's multiplier to signed words.

use super::Cpu;
use anyhow::{Result, ensure};

mod fm;

impl Cpu {
    // TI SPRUFE8B §7.10.2. [B0] SPLOOPW samples B0 three cycles
    // before each boundary and stops without an epilogue. The masked
    // moves load the initial gain and exponent just once. Later stages
    // halve the gain until CMPLTSP clears the predicate through A0.
    fn normalize_gain(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let mut take = self.loop_schedule();
        let _marker = take(0x2183_e000, false)?;
        let _nop = take(0x0c6e, false)?;
        let _mask = take(0x2c67, true)?;
        let level = take(0xc1c6, false)?;
        let _mask = take(0x2ce6, true)?;
        let half = take(0x0318_ae00, true)?;
        let initial = take(0xb3c7, false)?;
        let increment = take(0x26d1, false)?;
        let count = take(0x2214_0fda, false)?;
        let _nop = take(0, false)?;
        let save = take(0x2198_0fd8, true)?;
        let compare = take(0x0010_cea0, false)?;
        let stop = take(0x086f, false)?;
        let _nop = take(0x2c6e, false)?;
        let _nop = take(0x0c6e, false)?;
        let end = take(0x1c66, false)?;
        self.progress.wide += 1;
        self.check_budget(5)?;
        self.shared_packet([])?;
        self.shared_packet([])?;
        self.shared_packet([level])?;
        self.shared_packet([half, initial])?;
        self.shared_packet([increment])?;
        // At most 128 halvings reduce any positive finite f32 below
        // the stock limit of 1.0. Allow for the predicate delay.
        for _ in 0..130 {
            let last = self.regs.read(true, 0)? == 0;
            self.check_budget(4)?;
            self.shared_packet([count])?;
            self.shared_packet([])?;
            self.shared_packet([half, save, compare])?;
            self.shared_packet([increment, stop])?;
            if last {
                self.pc = end.next;
                return Ok(());
            }
        }
        anyhow::bail!("DSP gain normalization did not converge")
    }

    // At II=3 the three weighted sums are issued in consecutive
    // cycles. Two share B6. Their stores read different results.
    fn mix_inputs(&mut self) -> Result<()> {
        self.pipeline(
            0x1180_8138,
            3,
            8,
            &[
                (0x1180_80aa, 0x2c67),
                (0x1180_80ac, 0x08bd_1058),
                (0x1180_80ba, 0x2d66),
                (0x1180_80c0, 0x01a1_bc28),
                (0x1180_80c4, 0x0013_0000),
                (0x1180_80c8, 0x0188_c1e8),
                (0x1180_80cc, 0x2ce7),
                (0x1180_80ce, 0xe587),
                (0x1180_80d0, 0x04bc_0fd8),
                (0x1180_80d8, 0x2ce7),
                (0x1180_80da, 0xe586),
                (0x1180_80e8, 0x19c7),
                (0x1180_80ea, 0x2c67),
                (0x1180_80ec, 0x0430_0fd8),
                (0x1180_810c, 0x0033_0000),
                (0x1180_8110, 0x0821_cc28),
                (0x1180_8114, 0x08a1_ac2a),
                (0x1180_811c, 0x0033_0000),
                (0x1180_8120, 0x0808_c1e8),
                (0x1180_8124, 0x0888_c1ea),
            ],
        )
    }

    fn input_scale(&mut self) -> Result<()> {
        // The A8 input pointer retires just before the first load.
        self.pipeline(
            0x1180_7708,
            2,
            12,
            &[
                (0x1180_76c6, 0x2d66),
                (0x1180_76c8, 0x048f_9d88),
                (0x1180_76d6, 0x2e66),
                (0x1180_76d8, 0x0288_c1ea),
                (0x1180_76e0, 0x0013_0000),
                (0x1180_76e4, 0x0824_06a0),
                (0x1180_76e8, 0x2d66),
                (0x1180_76ea, 0x36ce),
                (0x1180_76f4, 0x2d66),
                (0x1180_76f6, 0xf6ce),
            ],
        )
    }

    // Each channel always produces 24 samples. In state 3 the guest
    // reads the per-channel enable flag, converts signed input pairs,
    // subtracts the descriptor offset and applies the gain. Otherwise
    // the guest's short pipeline clears the same destination.
    fn channel_inputs(&mut self) -> Result<()> {
        while !matches!(self.pc, 0x1180_7d84 | 0x1180_7e28) {
            self.issue()?;
        }
        if self.pc == 0x1180_7d84 {
            ensure!(
                self.memory.load(0x1183_4570, 1)? == 3 && self.memory.load(0x1182_d1f6, 1)? == 1,
                "unexpected DSP channel A input state"
            );
            self.pipeline(
                0x1180_7dc0,
                2,
                12,
                &[
                    (0x1180_7d94, 0x2c67),
                    (0x1180_7d96, 0x3646),
                    (0x1180_7da2, 0x2d66),
                    (0x1180_7da4, 0x0830_06a0),
                ],
            )?;
            self.until(0x1180_7de2)?;
            self.pipeline(
                0x1180_7e18,
                2,
                12,
                &[
                    (0x1180_7dee, 0x2d67),
                    (0x1180_7df0, 0x06c6),
                    (0x1180_7df2, 0x264e),
                ],
            )?;
            self.until(0x1180_7e40)?;
        } else {
            self.pipeline(0x1180_7e40, 1, 12, &[])?;
        }
        while !matches!(self.pc, 0x1180_7f40 | 0x1180_7ea0) {
            self.issue()?;
        }
        if self.pc == 0x1180_7f40 {
            return self.pipeline(0x1180_7f54, 1, 12, &[]);
        }
        ensure!(
            self.memory.load(0x1183_4574, 1)? == 3 && self.memory.load(0x1182_d1f7, 1)? == 1,
            "unexpected DSP channel B input state"
        );
        self.pipeline(
            0x1180_7ed4,
            2,
            12,
            &[(0x1180_7eb6, 0x2d66), (0x1180_7eb8, 0x0830_06a0)],
        )?;
        self.until(0x1180_7eee)?;
        self.pipeline(
            0x1180_7f28,
            2,
            12,
            &[
                (0x1180_7efa, 0x2d67),
                (0x1180_7f00, 0x06c6),
                (0x1180_7f02, 0x264e),
            ],
        )?;
        self.until(0x1180_7f54)
    }

    pub(in crate::dsp::reset::engine::interrupt) fn first_audio(&mut self) -> Result<()> {
        ensure!(self.pc == 0x1181_4d10, "expected DSP capture call");
        let saved = self.regs;
        self.issue()?;
        ensure!(
            self.pc == 0x1180_7640 && self.regs.read(true, 3)? == 0x1181_4d18,
            "wrong DSP capture call"
        );
        // At 0x11806C20 the guest tests bit 7 before rebuilding the
        // receive EQ. The first frame and edits in menu 913 set it.
        let requested = self.memory.load(0x1183_35a8, 1)? & 0x80 != 0;
        let mut initialized = false;
        while self.pc != 0x1181_6440 {
            match self.pc {
                0x1181_f040 => {
                    ensure!(
                        requested
                            && !initialized
                            && self.regs.read(true, 3)? == 0x1180_6ca0
                            && self.regs.read(false, 4)? == 0x1183_3684
                            && self.regs.read(true, 4)? == 0x1183_43e8
                            && self.regs.read(false, 6)? == 0x1182_9d88
                            && self.regs.read(true, 6)? == 3,
                        "unexpected DSP receive equalizer call"
                    );
                    self.equalizer()?;
                    initialized = true;
                }
                0x1180_6fd0 => self.normalize_gain()?,
                _ => self.issue()?,
            }
        }
        ensure!(
            initialized == requested
                && (initialized || self.signals.is_some())
                && self.memory.load(0x1183_35a8, 1)? & 0x80 == 0,
            "unexpected DSP equalizer path"
        );
        self.filter_start()?;
        self.until(0x1180_7684)?;
        self.pipeline(0x1180_7692, 1, 6, &[])?;
        self.until(0x1180_769a)?;
        self.pipeline(0x1180_76aa, 1, 6, &[])?;
        self.until(0x1180_76b8)?;
        self.input_scale()?;
        while self.pc != 0x1182_0228 {
            if self.pc == 0x1180_77c0 {
                self.processing()?;
            } else {
                self.issue()?;
            }
        }
        self.pipeline(0x1182_0234, 1, 12, &[])?;
        self.channel_inputs()?;
        while self.pc != 0x1182_8360 {
            match self.pc {
                0x1181_1c60 => self.fm_pairs()?,
                0x1182_53c0 => self.fm_oscillator()?,
                _ => self.issue()?,
            }
        }
        self.retire()?;
        self.eight_samples()?;
        while !matches!(self.pc, 0x1181_7224 | 0x1181_72c0) {
            self.issue()?;
        }
        self.retire()?;
        if self.pc == 0x1181_7224 {
            self.fm_gain()?;
        } else {
            self.pipeline(0x1181_72d2, 1, 4, &[])?;
        }
        self.until(0x1182_8360)?;
        self.eight_samples()?;
        self.until(0x1180_80a4)?;
        self.mix_inputs()?;
        self.until(0x1181_4d18)?;
        for reg in 10..=15 {
            ensure!(
                self.regs.read(false, reg)? == saved.read(false, reg)?
                    && self.regs.read(true, reg)? == saved.read(true, reg)?,
                "DSP capture clobbered register {reg}"
            );
        }
        self.check_loop_entry()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    fn capture(target: u32) -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        Cpu::start(
            &data,
            &Trace {
                target,
                stack: 0x1183_e390,
                ..Trace::default()
            },
        )
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn active_channels_scale_distinct_signed_samples_and_inactive_channels_clear()
    -> Result<(), Box<dyn std::error::Error>> {
        const STATE: u32 = 0x1183_4570;
        const TABLE: u32 = 0x1182_d1b8;
        const INPUT: u32 = 0x1182_cdf8;
        const OUTPUT: u32 = 0x1182_d208;
        const PARAMETERS: u32 = 0x1183_35a8;
        for states in [[2, 2], [2, 3], [3, 2], [3, 3]] {
            let mut cpu = capture(0x1180_7d24)?;
            cpu.regs.write(false, 18, STATE)?;
            cpu.regs.write(false, 11, TABLE)?;
            cpu.regs.write(false, 10, PARAMETERS)?;
            cpu.regs.write(false, 12, 0x3000_0000)?;
            cpu.memory.store(0x1182_d1f5, 1, 0)?;
            for (channel, state) in (0..).zip(states) {
                cpu.memory.store(STATE + channel * 4, 1, state)?;
                cpu.memory.store(0x1182_d1f6 + channel, 1, 1)?;
                cpu.memory
                    .store(TABLE + channel * 4, 4, u64::from(INPUT + channel * 96))?;
                let params = PARAMETERS + 0xc4 + channel * 8;
                cpu.memory.store(params, 4, u64::from(0.25_f32.to_bits()))?;
                cpu.memory
                    .store(params + 4, 4, u64::from(2.0_f32.to_bits()))?;
            }
            for (i, sample) in (0..).zip(-24_i32..24) {
                let value = (sample << 24).cast_unsigned();
                cpu.memory.store(INPUT + 4 * i, 4, u64::from(value))?;
                cpu.memory.store(OUTPUT + 4 * i, 4, 0xdead_beef)?;
            }
            cpu.channel_inputs()?;
            assert_eq!(cpu.pc, 0x1180_7f54);
            for (i, sample) in (0..).zip(-24_i16..24) {
                let state = if i < 24 { states[0] } else { states[1] };
                let expected = if state == 3 {
                    (f32::from(sample) / 128.0 - 0.25) * 2.0
                } else {
                    0.0
                };
                assert_eq!(
                    cpu.memory.load(OUTPUT + 4 * i, 4)?,
                    u64::from(expected.to_bits()),
                    "states {states:?} sample {i}"
                );
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn signed_capture_preserves_all_twenty_four_samples() -> Result<(), Box<dyn std::error::Error>>
    {
        const TABLE: u32 = 0x1182_d1b8;
        const INPUT: u32 = 0x1182_cdf8;
        const OUTPUT: u32 = 0x1183_42d8;
        let mut cpu = capture(0x1180_76aa)?;
        cpu.regs.write(false, 11, TABLE)?;
        cpu.memory.store(TABLE + 16, 4, u64::from(INPUT))?;
        for (i, sample) in (0..24).zip(-12_i32..12) {
            cpu.memory
                .store(INPUT + 4 * i, 4, u64::from(sample.cast_unsigned()))?;
        }
        cpu.until(0x1180_76b8)?;
        let mut damaged = cpu.clone();
        cpu.input_scale()?;
        assert_eq!(cpu.regs.read(false, 15)?, OUTPUT);
        for (i, sample) in (0..24).zip(-12_i16..12) {
            let expected = f32::from(sample) / 2_147_483_648.0;
            assert_eq!(
                cpu.memory.load(OUTPUT + 4 * i, 4)?,
                u64::from(expected.to_bits())
            );
        }
        damaged.memory.store(0x1180_76c8, 4, 0)?;
        assert!(
            damaged.input_scale().is_err(),
            "modified scale instruction accepted"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn mix_reads_two_buffers_and_writes_three_weighted_sums()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = capture(0x1180_80a4)?;
        cpu.regs.write(true, 4, 6)?;
        for (reg, gain) in [(11, 1_f32), (12, 3.0), (15, 5.0)] {
            cpu.regs.write(false, reg, gain.to_bits())?;
        }
        cpu.regs.write(true, 11, 2_f32.to_bits())?;
        cpu.regs.write(true, 8, 4_f32.to_bits())?;
        cpu.regs.write(true, 9, 6_f32.to_bits())?;
        let stack = cpu.regs.read(true, 15)?;
        for (i, x) in (0..8).zip(1_i16..=8) {
            cpu.memory
                .store(stack + 8 + 4 * i, 4, u64::from(f32::from(x).to_bits()))?;
            cpu.memory.store(
                stack + 104 + 4 * i,
                4,
                u64::from(f32::from(x - 11).to_bits()),
            )?;
        }
        cpu.mix_inputs()?;
        for (i, x) in (0..8).zip(1_i16..=8) {
            for (dest, gain) in [(0x1183_4358, 1), (0x1183_4378, 3), (0x1183_4398, 5)] {
                let expected = f32::from(x * gain + (x - 11) * (gain + 1));
                assert_eq!(
                    cpu.memory.load(dest + 4 * i, 4)?,
                    u64::from(expected.to_bits()),
                    "sample {i}, gain {gain}"
                );
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn gain_loop_counts_halvings_and_keeps_the_last_value() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = capture(0x1180_6fd0)?;
        cpu.regs.write(true, 0, 1)?;
        cpu.regs.write(false, 4, 1_f32.to_bits())?;
        cpu.regs.write(false, 5, 0.5_f32.to_bits())?;
        for (gain, expected, exponent) in [(1_f32, 0.5_f32, 1), (3.0, 0.75, 2), (8.0, 0.5, 4)] {
            let mut sample = cpu.clone();
            sample.regs.write(false, 3, gain.to_bits())?;
            sample.normalize_gain()?;
            assert_eq!(sample.pc, 0x1180_7004);
            assert_eq!(sample.regs.read(true, 0)?, 0);
            assert_eq!(sample.regs.read(true, 4)?, exponent);
            assert_eq!(sample.regs.read(false, 3)?, expected.to_bits());
        }
        cpu.regs.write(false, 3, 1_f32.to_bits())?;
        cpu.regs.write(false, 5, 1_f32.to_bits())?;
        assert!(
            cpu.normalize_gain().is_err(),
            "nondecreasing gain ran without a limit"
        );
        Ok(())
    }
}
