// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Final V1.03 sample call. Execute the two FIR filters, fixed-point
//! conversion and gated outputs on the caller's interrupt stack. For
//! each software pipeline, list the exact one-shot setup instructions
//! beside the SPMASK that selects them.

use super::Cpu;
use anyhow::{Context as _, Result, ensure};

mod fm;

impl Cpu {
    pub(super) fn last_call(&mut self) -> Result<()> {
        ensure!(self.pc == 0x1181_4d24, "wrong final DSP call site");
        let sp = self.regs.read(true, 15)?;
        self.issue()?;
        ensure!(
            self.pc == 0x1180_8220 && self.regs.read(true, 3)? == 0x1181_4d2a,
            "invalid final DSP call"
        );
        self.mix_channels()?;
        self.pack_samples()?;
        self.finish_mix(sp)
    }

    // Source 1 receives the eight filtered channel samples in B4
    // and the separate 24-sample mix in B6. Both are stack buffers.
    fn finish_mix(&mut self, sp: u32) -> Result<()> {
        self.call_17800()?;
        self.limit_samples()?;
        self.convert_outputs()?;
        self.until(0x1182_4200)?;
        self.call_24200()?;
        self.until(0x1182_0a20)?;
        self.call_20a20()?;
        self.until_control()?;
        self.call_1d120()?;
        self.until(0x1181_4d2a)?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.read(true, 15)? == sp,
            "unbalanced DSP audio frame"
        );
        Ok(())
    }

    // The recording path converts eight channel samples after the
    // sample-state notification. Follow the guest to either the
    // conversion call or the control call.
    fn until_control(&mut self) -> Result<()> {
        while self.pc != 0x1181_d120 {
            if self.pc == 0x1182_4200 {
                self.call_24200()?;
            } else {
                if self.pc == 0x1182_4ac0 {
                    self.progress.copies += 1;
                }
                self.issue()
                    .with_context(|| format!("running DSP to {:#010x}", 0x1181_d120))?;
            }
        }
        self.retire()?;
        Ok(())
    }

    // Each channel contributes eight samples. The default path clears
    // each inactive input before mixing the two scaled streams.
    fn mix_channels(&mut self) -> Result<()> {
        // The two branches skip their clear loops independently. The
        // firmware scales both buffers even when only one survives.
        if self.memory.load(0x1182_9da5, 1)? == 0 {
            self.until(0x1180_82e8)?;
            self.pipeline(0x1180_82f2, 1, 4, &[])?;
        }
        self.until(0x1180_8300)?;
        self.pipeline(
            0x1180_8348,
            2,
            4,
            &[
                (0x1180_8306, 0x2ce6),
                (0x1180_8308, 0x0614_407a),
                (0x1180_8310, 0x0083_0000),
                (0x1180_8314, 0x0430_02e4),
                (0x1180_8328, 0x0007_0000),
                (0x1180_832c, 0x0500_a358),
                (0x1180_8330, 0x0053_0000),
                (0x1180_8334, 0x0600_0028),
                (0x1180_8338, 0x083d_1af0),
            ],
        )?;
        if self.memory.load(0x1182_9da6, 1)? == 0 {
            self.until(0x1180_8380)?;
            self.pipeline(0x1180_838e, 1, 4, &[])?;
        }
        self.until(0x1180_8394)?;
        self.pipeline(
            0x1180_83d4,
            2,
            4,
            &[
                (0x1180_83a0, 0x0007_0000),
                (0x1180_83a4, 0x07b0_9058),
                (0x1180_83ac, 0x0043_0000),
                (0x1180_83b0, 0x043c_0264),
                (0x1180_83c6, 0x6c66),
                (0x1180_83c8, 0x1800_1afc),
            ],
        )?;
        self.until(0x1180_83ea)?;
        self.pipeline(0x1180_840c, 2, 4, &[])?;
        self.until(0x1182_7520)?;
        self.audio_fir()?;
        self.until(0x1180_8480)?;
        self.pipeline(0x1180_8492, 1, 12, &[])?;
        self.until(0x1180_84e0)?;
        self.issue()?; // [!B0] BNOP skips the broadcast FM input.
        match self.pc {
            0x1180_8710 => Ok(()),
            0x1180_84ec => self.fm_mix(),
            pc => anyhow::bail!("unexpected DSP FM branch to {pc:#010x}"),
        }
    }

    // The playback path calls the PCM conversion routine and then
    // runs the clear loop before the packer. Follow the guest to the
    // packer entry, dispatching both loops at their exact call sites.
    fn until_pack_samples(&mut self) -> Result<()> {
        while self.pc != 0x1180_88a4 {
            if self.pc == 0x1182_8360 {
                ensure!(
                    self.regs.read(true, 3)? == 0x1180_87bc,
                    "unexpected DSP playback PCM link"
                );
                self.eight_samples()?;
            } else if self.pc == 0x1180_87c2 {
                self.playback_clear_loop()?;
            } else {
                if self.pc == 0x1182_4ac0 {
                    self.progress.copies += 1;
                }
                self.issue()
                    .with_context(|| format!("running DSP to {:#010x}", 0x1180_88a4))?;
            }
        }
        self.retire()?;
        Ok(())
    }

    // 0x118087c2: SPLOOPD II=1. The marker is parallel with the setup
    // packet that saves A10/A12 and sets A3 from B15. The body stores
    // A4:A5 to *A3++ twelve times; TI SPRUFE8B Table 7-4 adds four
    // iterations at II=1.
    fn playback_clear_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1180_87c2,
            "unexpected DSP playback clear loop at {:#010x}",
            self.pc
        );
        ensure!(
            self.regs.ilc == 8,
            "unexpected DSP playback clear loop count {}",
            self.regs.ilc
        );
        self.pipeline(0x1180_87d2, 1, 12, &[])
    }

    // MPY2 and variable arithmetic shifts produce two 16-bit samples
    // per word. The following loop expands four lanes at a time.
    fn pack_samples(&mut self) -> Result<()> {
        self.until_pack_samples()?;
        self.pipeline(
            0x1180_88f8,
            2,
            12,
            &[
                (0x1180_88b6, 0x2d66),
                (0x1180_88b8, 0x1eb2),
                (0x1180_88ba, 0x6c66),
                (0x1180_88c0, 0x02ac_aa06),
                (0x1180_88c4, 0x0007_0000),
                (0x1180_88c8, 0x040c_6018),
                (0x1180_88d2, 0xac66),
                (0x1180_88d4, 0x1200_69fe),
                (0x1180_88d8, 0x2c67),
                (0x1180_88da, 0x72c6),
                (0x1180_88e0, 0x2ce7),
                (0x1180_88e2, 0x8641),
                (0x1180_88e8, 0x0290_d058),
            ],
        )?;
        self.until(0x1180_890a)?;
        self.pipeline(
            0x1180_894c,
            3,
            6,
            &[
                (0x1180_8914, 0x6c66),
                (0x1180_8916, 0xe04c),
                (0x1180_8924, 0x2ce6),
                (0x1180_8926, 0x9247),
                (0x1180_8938, 0x2c67),
                (0x1180_893a, 0x0640),
            ],
        )?;
        self.until(0x1181_7800)
    }

    // The startup path applies a gain and clips signed sample pairs
    // to the guest's computed limits before the second FIR.
    fn limit_samples(&mut self) -> Result<()> {
        self.until(0x1180_89a0)?;
        self.pipeline(
            0x1180_89e0,
            2,
            12,
            &[
                (0x1180_89ac, 0x000b_0000),
                (0x1180_89b0, 0x0230_907a),
                (0x1180_89b8, 0x0083_0000),
                (0x1180_89bc, 0x0410_02e4),
                (0x1180_89ce, 0x6c66),
                (0x1180_89d0, 0x1800_32fc),
            ],
        )?;
        // Group 1 command 7 imports the word from shared 0x8000052c.
        // A nonzero low byte selects a straight copy of 24 samples.
        self.until(0x1180_8a24)?;
        let direct = self.memory.load(0x1182_9e58, 1)?;
        ensure!(
            self.regs.read(false, 12)? == 0x1182_9e58
                && u64::from(self.regs.read(false, 0)?) == direct,
            "wrong DSP limiter selector"
        );
        if direct != 0 {
            return self.direct_samples();
        }
        self.until(0x1180_8a44)?;
        self.pipeline(
            0x1180_8aac,
            3,
            12,
            &[
                (0x1180_8a52, 0x2ce6),
                (0x1180_8a54, 0x0210_edfa),
                (0x1180_8a5a, 0x2c67),
                (0x1180_8a60, 0x0390_1fd8),
                (0x1180_8a74, 0x00c3_0000),
                (0x1180_8a78, 0x0195_1af0),
                (0x1180_8a7c, 0x0295_8942),
            ],
        )?;
        self.until(0x1182_7520)?;
        self.audio_fir()?;
        self.until(0x1180_8ad6)?;
        self.pipeline(
            0x1180_8b20,
            2,
            12,
            &[
                (0x1180_8aea, 0x2e66),
                (0x1180_8aec, 0x0232_d5aa),
                (0x1180_8af0, 0x0023_0000),
                (0x1180_8af4, 0x021f_abea),
                (0x1180_8afa, 0x2d66),
                (0x1180_8b00, 0x1a4e),
                (0x1180_8b0e, 0x6c66),
                (0x1180_8b10, 0x1480_1afc),
            ],
        )?;
        Ok(())
    }

    fn direct_samples(&mut self) -> Result<()> {
        self.until(0x1180_8b26)?;
        let sp = self.regs.read(true, 15)?;
        ensure!(
            self.regs.read(false, 3)? == sp.wrapping_add(200)
                && self.regs.read(true, 7)? == sp.wrapping_add(104),
            "wrong DSP direct sample buffers"
        );
        self.pipeline(
            0x1180_8b40,
            2,
            12,
            &[(0x1180_8b32, 0x2c67), (0x1180_8b34, 0xd3c6)],
        )?;
        Ok(())
    }

    // Convert pairs of f32 samples to signed words. Each gate call
    // selects the next source in the caller's 24-word work buffer.
    fn convert_outputs(&mut self) -> Result<()> {
        self.until(0x1180_8b44)?;
        self.pipeline(
            0x1180_8b90,
            2,
            12,
            &[
                (0x1180_8b4c, 0x0007_0000),
                (0x1180_8b50, 0x0680_a358),
                (0x1180_8b54, 0x0013_0000),
                (0x1180_8b58, 0x06a7_8068),
                (0x1180_8b60, 0xac67),
                (0x1180_8b62, 0xe686),
                (0x1180_8b64, 0x0400_86ec),
                (0x1180_8b76, 0x6c66),
                (0x1180_8b78, 0x02a0_c266),
            ],
        )?;
        self.until(0x1181_7800)?;
        self.call_17800()?;
        self.until(0x1180_8bda)?;
        self.pipeline(
            0x1180_8c20,
            2,
            12,
            &[
                (0x1180_8bee, 0x2c67),
                (0x1180_8bf0, 0xe686),
                (0x1180_8bf4, 0x0043_0000),
                (0x1180_8bf8, 0x028d_0266),
            ],
        )?;
        self.until(0x1181_7800)?;
        self.call_17800()
    }

    // Shift the FIR history by one input block and append that block.
    // The guest then computes the dot products in its BDEC loop. The
    // descriptors use either eight or 24 input samples per block.
    pub(super) fn audio_fir(&mut self) -> Result<()> {
        let link = self.regs.read(true, 3)?;
        let descriptor = self.regs.read(false, 4)?;
        let (taps, samples) = match (descriptor, link) {
            (0x1182_ff08 | 0x1183_2f08, 0x1180_a298)
            // Menu 911 selects the adjustable RX EQ or the flat filter.
            | (0x1183_3684, 0x1180_8478)
            | (0x1183_3694, 0x1180_8464)
            | (0x1182_d624 | 0x1183_0624, 0x1180_68d8) => (80, 8),
            (0x1183_17d4, 0x1181_35d0) => (8, 24),
            (0x1183_17d4, 0x1181_3270) | (0x1183_187c, 0x1181_7f4c) => (56, 24),
            (0x1183_397c, 0x1180_8ad4) => (32, 24),
            (0x1183_5b50, 0x1181_c2d2) => (48, 24),
            _ => anyhow::bail!("unexpected DSP FIR descriptor {descriptor:#010x} at {link:#010x}"),
        };
        ensure!(
            super::word(&self.memory, descriptor + 8)? == (taps << 16) | samples,
            "wrong DSP FIR dimensions"
        );
        if descriptor == 0x1183_5b50 {
            ensure!(
                super::word(&self.memory, descriptor)? == 0x1183_ba78
                    && super::word(&self.memory, descriptor + 4)? == 0x1183_5e70,
                "wrong DSP shared FIR buffers"
            );
        }
        self.fir_history(taps, samples)?;
        self.until(0x1181_4160)?;
        self.until(link)?;
        self.check_loop_entry()
    }

    pub(super) fn fir_history(&mut self, taps: u32, samples: u32) -> Result<()> {
        ensure!(
            matches!((taps, samples), (80 | 24, 8) | (8 | 32 | 48 | 56, 24)),
            "unexpected DSP FIR sizes"
        );
        // Three single-word stores follow the history loop.
        let history = (taps - 4) / 4;
        let input = samples / 4;
        self.until(0x1182_2fac)?;
        self.pipeline(
            0x1182_2fd0,
            4,
            history,
            &[
                (0x1182_2fba, 0x2ce7),
                (0x1182_2fc0, 0x91c7),
                (0x1182_2fc2, 0x05b0),
            ],
        )?;
        self.until(0x1182_3004)?;
        self.pipeline(
            0x1182_302c,
            4,
            input,
            &[
                (0x1182_300a, 0x2ce6),
                (0x1182_300c, 0xb2c7),
                (0x1182_3014, 0x2ce7),
                (0x1182_3016, 0x91c7),
                (0x1182_3018, 0x05b0),
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn each_source_one_input_reaches_the_serial_output() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::tests::source_one;
        use crate::dsp::reset::engine::Pins;

        let mut base = source_one()?;
        let post = base.start_probe(Pins::STOCK)?;
        let published = base.trigger(&post)?;
        let prior = base.regs;
        let frame = base.transfer_frame(&[0x4000_0000; 144])?;
        let _rx = base.begin_frame(&published, frame.rx_link)?;
        base.until(0x1181_4d10)?;
        base.first_audio()?;
        assert!(
            base.middle_calls()?.is_none(),
            "unexpected open DSP channel"
        );
        let sp = base.regs.read(true, 15)?;
        base.issue()?;
        base.mix_channels()?;
        base.pack_samples()?;
        base.retire()?;
        let input = base.regs.read(true, 4)?;
        let mix = base.regs.read(true, 6)?;
        assert_eq!((input, mix), (0x1183_e498, 0x1183_e438));
        assert_eq!(base.regs.read(false, 10)?, 1);
        assert_ne!(base.regs.read(true, 10)?, 0, "closed output gate");
        assert_ne!(base.regs.read(true, 8)?, 0, "zero gain");
        for address in (mix..input + 32).step_by(4) {
            assert_eq!(base.memory.load(address, 4)? & 0x7fff_ffff, 0);
        }

        // Change only one float after the inactive channels have been
        // cleared. The two FIR paths have distinct impulse lengths.
        for (address, counts) in [(input, [0, 19, 24, 24, 24, 0]), (mix, [0, 20, 5, 0, 0, 0])] {
            let mut cpu = base.clone();
            cpu.memory
                .store(address, 4, u64::from(1000_f32.to_bits()))?;
            cpu.finish_mix(sp)?;
            cpu.until(0x1181_8e80)?;
            assert_eq!(cpu.output_frame()?, frame.source);
            cpu.until(0x1181_4d54)?;
            cpu.finish_interrupt(&prior)?;
            cpu.resume_idle()?;
            for count in counts {
                let next = cpu.transfer_frame(&[0; 144])?;
                assert_eq!(next.output.iter().filter(|&&v| v != 0).count(), count);
                for &[_sample, b, c, d] in next.output.as_chunks::<4>().0 {
                    assert_eq!([b, c, d], [0; 3]);
                }
                let _rx = cpu.begin_frame(&published, next.rx_link)?;
                cpu.until(0x1181_4c1c)?;
                cpu.refill(next.source)?;
                cpu.finish_interrupt(&prior)?;
                cpu.resume_idle()?;
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn recording_finish_mix_converts_eight_channel_samples_before_control()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::super::tests::source_one;
        use crate::dsp::reset::engine::Pins;

        let mut base = source_one()?;
        let post = base.start_probe(Pins::STOCK)?;
        let published = base.trigger(&post)?;
        let frame = base.transfer_frame(&[0x4000_0000; 144])?;
        let _rx = base.begin_frame(&published, frame.rx_link)?;
        base.until(0x1181_4d10)?;
        base.first_audio()?;
        assert!(
            base.middle_calls()?.is_none(),
            "unexpected open DSP channel"
        );
        base.issue()?;
        base.mix_channels()?;
        base.pack_samples()?;
        base.retire()?;
        let input = 0x1182_d388;
        let output = 0x1183_e4b8;
        let pairs = [
            (-1.1_f32, i16::MIN),
            (-1.0, i16::MIN),
            (-0.1, -3277),
            (0.1, 3276),
            (1.0, i16::MAX),
            (1.1, i16::MAX),
            (-0.01, -328),
            (0.01, 327),
        ];
        let mut recording = base.clone();
        recording.memory.store(0x1183_eb54, 1, 1)?;
        let mut silent = base.clone();
        silent.memory.store(0x1183_eb54, 1, 0)?;
        for cpu in [&mut silent, &mut recording] {
            cpu.call_17800()?;
            cpu.limit_samples()?;
            cpu.convert_outputs()?;
            cpu.until(0x1182_4200)?;
            cpu.call_24200()?;
            cpu.until(0x1182_0a20)?;
            cpu.call_20a20()?;
        }
        for (i, (value, _)) in (0..8).zip(pairs) {
            recording
                .memory
                .store(input + i * 4, 4, u64::from(value.to_bits()))?;
        }
        // With recording disabled the guest skips the second Q15 call
        // and leaves the stack buffer untouched.
        silent.memory.store(output, 2, 0xdead)?;
        silent.until_control()?;
        assert_eq!(silent.pc, 0x1181_d120);
        for offset in 0..16 {
            assert_eq!(
                silent.memory.load(output + offset, 1)?,
                0,
                "recording-disabled stack byte {offset}"
            );
        }
        // With recording enabled the guest converts the eight channel
        // samples into the stack buffer before the control call.
        recording.memory.store(output, 2, 0xdead)?;
        recording.memory.store(0x1183_3950, 1, 1)?;
        recording.until_control()?;
        assert_eq!(recording.pc, 0x1181_d120);
        for (i, (_, expected)) in (0..8).zip(pairs) {
            assert_eq!(
                recording.memory.load(output + i * 2, 2)?,
                u64::from(expected.cast_unsigned()),
                "recording output {i}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn direct_path_copies_exactly_twenty_four_samples() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let sp = 0x1183_e310;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_8b24,
                stack: sp,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 3, sp + 200)?;
        cpu.regs.write(true, 7, sp + 104)?;
        cpu.regs.write(true, 6, 12)?;
        cpu.memory.store(sp + 100, 4, 0xdead_beef)?;
        for i in 0..24 {
            cpu.memory
                .store(sp + 200 + 4 * i, 4, u64::from(i) + 0x3f80_0000)?;
        }
        cpu.direct_samples()?;
        assert_eq!(cpu.memory.load(sp + 100, 4)?, 0xdead_beef);
        for i in 0..24 {
            let expected = u64::from(i) + 0x3f80_0000;
            assert_eq!(cpu.memory.load(sp + 104 + 4 * i, 4)?, expected);
            assert_eq!(cpu.memory.load(sp + 200 + 4 * i, 4)?, expected);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn fir_matches_sliding_dot_products_and_shifts_history()
    -> Result<(), Box<dyn std::error::Error>> {
        let input = 0x1183_6800;
        let output = 0x1183_6c00;
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        // The products and sums are exact in f32. Distinct sample and
        // coefficient patterns expose lane swaps and stale history.
        let sample = |i: u16| f32::from(i * i % 97) - 42.0;
        let tap = |i: u16| f32::from(i % 7) - 3.0;
        let addr = |base: u32, i: u16| base + 4 * u32::from(i);
        for (table, link, taps, block, coefficients, history) in [
            (
                0x1183_3694,
                0x1180_8464,
                80_u16,
                8_u16,
                0x1183_6000,
                0x1183_6400,
            ),
            (0x1183_3684, 0x1180_8478, 80, 8, 0x1183_6000, 0x1183_6400),
            (0x1182_d624, 0x1180_68d8, 80, 8, 0x1183_6000, 0x1183_6400),
            (0x1183_397c, 0x1180_8ad4, 32, 24, 0x1183_6000, 0x1183_6400),
            (0x1183_5b50, 0x1181_c2d2, 48, 24, 0x1183_ba78, 0x1183_5e70),
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: 0x1182_7520,
                    link,
                    table,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(true, 4, output)?;
            cpu.regs.write(false, 6, input)?;
            cpu.memory.store(table, 4, u64::from(coefficients))?;
            cpu.memory.store(table + 4, 4, u64::from(history))?;
            cpu.memory.store(table + 8, 2, u64::from(block))?;
            cpu.memory.store(table + 10, 2, u64::from(taps))?;
            let span = taps + block - 1;
            for i in 0..span {
                cpu.memory
                    .store(addr(history, i), 4, u64::from(sample(i).to_bits()))?;
            }
            for i in 0..taps {
                cpu.memory
                    .store(addr(coefficients, i), 4, u64::from(tap(i).to_bits()))?;
            }
            for i in 0..block {
                cpu.memory
                    .store(addr(input, i), 4, u64::from(sample(span + i).to_bits()))?;
            }
            let mut broken = cpu.clone();
            let wrong_buffers = cpu.clone();
            cpu.audio_fir()?;
            assert_eq!(cpu.pc, link);
            for i in 0..span {
                assert_eq!(
                    cpu.memory.load(addr(history, i), 4)?,
                    u64::from(sample(i + block).to_bits()),
                    "{taps} taps, history {i}"
                );
            }
            for i in 0..block {
                let expected: f32 = (0..taps).map(|j| tap(j) * sample(i + j + block)).sum();
                assert_eq!(
                    cpu.memory.load(addr(output, i), 4)?,
                    u64::from(expected.to_bits()),
                    "{taps} taps, sample {i}"
                );
            }
            if table == 0x1183_5b50 {
                for (offset, value) in [(0, 0x1183_6000_u32), (4, 0x1183_6400_u32)] {
                    let mut invalid = wrong_buffers.clone();
                    invalid.memory.store(table + offset, 4, u64::from(value))?;
                    assert!(
                        invalid.audio_fir().is_err(),
                        "accepted altered shared FIR buffer"
                    );
                }
            }
            broken.memory.store(0x1182_2fba, 2, 0x2ce6)?;
            assert!(broken.audio_fir().is_err(), "accepted altered SPMASK");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn playback_pack_samples_converts_signed_lanes_and_clears_stack()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_8360,
                ..Trace::default()
            },
        )?;
        let input = 0x1183_4500;
        let output = 0x1183_e498;
        let stack = 0x1183_e310;
        let samples = [i16::MIN, 1, -2, i16::MAX, 0, -15368, 1023, -17];
        for (index, x) in (0..).zip(samples) {
            cpu.memory
                .store(input + 2 * index, 2, u64::from(x.cast_unsigned()))?;
        }
        for index in 0..12 {
            cpu.memory
                .store(stack + 0x128 + 8 * index, 8, 0xdead_beef_cafe_f00d)?;
        }
        cpu.regs.write(true, 3, 0x1180_87bc)?;
        cpu.regs.write(false, 4, output)?;
        cpu.regs.write(true, 4, input)?;
        cpu.regs.write(false, 6, 8)?;
        cpu.regs.write(false, 17, 0x1183_3954)?;
        cpu.regs.write(true, 15, stack)?;
        cpu.until_pack_samples()?;
        assert_eq!(cpu.pc, 0x1180_88a4, "playback packer entry");
        assert_eq!(cpu.regs.ilc, 0, "playback clear loop ILC");
        for (index, x) in (0..).zip(samples) {
            assert_eq!(
                cpu.memory.load(output + 4 * index, 4)?,
                u64::from((f32::from(x) / 32768.0).to_bits()),
                "playback sample {index}"
            );
        }
        for index in 0..12 {
            assert_eq!(
                cpu.memory.load(stack + 0x128 + 8 * index, 8)?,
                0,
                "playback clear doubleword {index}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn playback_clear_loop_copies_twelve_doublewords() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_87c2,
                ..Trace::default()
            },
        )?;
        let stack = 0x1183_e310;
        let target = stack + 0x128;
        for index in 0..12 {
            cpu.memory
                .store(target + 8 * index, 8, 0xdead_beef_cafe_f00d)?;
        }
        cpu.regs.write(true, 15, stack)?;
        cpu.regs.write(false, 4, 0x1111_2222)?;
        cpu.regs.write(false, 10, 0x3333_4444)?;
        cpu.regs.write(false, 12, 0x5555_6666)?;
        cpu.regs.ilc = 8;
        cpu.playback_clear_loop()?;
        assert_eq!(cpu.pc, 0x1180_87d2, "playback clear loop return PC");
        assert_eq!(cpu.regs.ilc, 0, "playback clear loop ILC");
        assert_eq!(cpu.regs.read(false, 3)?, target + 96, "A3 post-increment");
        assert_eq!(cpu.regs.read(false, 5)?, 0x3333_4444, "A5 saved A10");
        assert_eq!(cpu.regs.read(false, 4)?, 0x5555_6666, "A4 restored A12");
        let expected = (u64::from(0x3333_4444_u32) << 32) | u64::from(0x5555_6666_u32);
        for index in 0..12 {
            assert_eq!(
                cpu.memory.load(target + 8 * index, 8)?,
                expected,
                "copied doubleword {index}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn playback_loops_reject_wrong_link_count_and_marker() -> Result<(), Box<dyn std::error::Error>>
    {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_8360,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(true, 3, 0x1180_87c0)?;
        cpu.regs.write(false, 4, 0x1183_e498)?;
        cpu.regs.write(true, 4, 0x1183_4500)?;
        cpu.regs.write(false, 6, 8)?;
        let error = cpu
            .until_pack_samples()
            .err()
            .context("accepted wrong playback PCM link")?;
        assert!(
            error.to_string().contains("playback PCM link"),
            "unexpected playback link error: {error:#}"
        );
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_87c2,
                ..Trace::default()
            },
        )?;
        cpu.regs.ilc = 7;
        let error = cpu
            .playback_clear_loop()
            .err()
            .context("accepted wrong playback clear count")?;
        assert!(
            error.to_string().contains("playback clear loop count"),
            "unexpected playback count error: {error:#}"
        );
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_87c2,
                ..Trace::default()
            },
        )?;
        cpu.regs.ilc = 8;
        cpu.memory.store(0x1180_87c2, 2, 0x0c66)?;
        let error = cpu
            .playback_clear_loop()
            .err()
            .context("accepted altered playback clear marker")?;
        assert!(
            error.to_string().contains("wrong DSP count"),
            "unexpected playback marker error: {error:#}"
        );
        Ok(())
    }
}
