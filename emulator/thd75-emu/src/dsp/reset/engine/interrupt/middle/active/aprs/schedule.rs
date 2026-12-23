// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Bounded APRS receive schedules after the shared filter tail.
//!
//! Each entry checks its entry PC and count before the shared pipeline
//! runs; the offset loop delegates its count and pointer checks to the
//! shared DV ring loop. The pipeline checks the SPLOOP or SPLOOPD marker
//! and the schedule extent, kernel, listed masks and protected loads
//! before executing the setup packet. It does not decode every repeated
//! body opcode and checks the iteration count after the setup packet
//! runs. TI SPRUFE8B Table 7-4 fixes the SPLOOPD minimum iteration bias:
//! four iterations for II=1, two for II=2 or II=3, and one for II>=4.
//! Plain SPLOOP takes ILC literally.

use super::Cpu;
use anyhow::{Context as _, Result, ensure};

impl Cpu {
    // 0x11826646: plain SPLOOP, II=2. The setup at 0x11826640 computes
    // B6 = A6 >> 2 and loads ILC from B6. Each iteration converts four
    // samples. Twelve samples use three groups of four; the 24-sample
    // PCM caller uses six; the 9600 APRS path uses twelve groups (48
    // samples, twice the 24-sample descriptor at 0x11835b82).
    pub(in crate::dsp::reset::engine::interrupt::middle::active) fn aprs_pcm_loop(
        &mut self,
    ) -> Result<()> {
        ensure!(self.pc == 0x1182_6646, "unexpected DSP APRS PCM loop entry");
        let count = self.regs.ilc;
        ensure!(
            matches!(count, 3 | 6 | 12),
            "unexpected DSP APRS PCM loop count"
        );
        ensure!(
            self.regs.read(false, 6)? == count * 4 && self.regs.read(true, 6)? == count,
            "unexpected DSP APRS PCM loop sample count"
        );
        self.pipeline(
            0x1182_66ac,
            2,
            count,
            &[
                (0x1182_6652, 0x2ce6),
                (0x1182_6654, 0x0727),
                (0x1182_6656, 0x2ee7),
                (0x1182_6658, 0x0661),
                (0x1182_665a, 0x7246),
                (0x1182_6660, 0x039b_7d8a),
            ],
        )
    }

    // 0x11811ecc: SPLOOPD, II=4, Table 7-4 bias one. The shared DV
    // ring loop validates the schedule, the A1 ring length, B5 = A1 - 1,
    // the A5 base pointer and the A4 ring index before running.
    pub(in crate::dsp::reset::engine::interrupt::middle::active) fn aprs_offset_loop(
        &mut self,
    ) -> Result<()> {
        ensure!(
            self.pc == 0x1181_1ecc,
            "unexpected DSP APRS offset loop entry"
        );
        self.dv_ring_loop()
    }

    // 0x1180e53c: plain SPLOOP, II=2. The wide marker at 0x1180e53c
    // takes ILC literally. The body loads a signed byte at stage 0,
    // waits two cycles, then at stage 4 SPMASK L2 masks MV .L2X A7,B4
    // and at stage 5 SPMASK S1 masks MV .S1 A7,A5. The same stage-5
    // packet repeats ADD .L2X B4,A6,B4 and CMPEQ .L1 0,A6,A3; stage 6
    // toggles A3 and stage 7 adds it to A5 beside SPKERNEL. The loop
    // therefore accumulates the signed sum in B4 and the nonzero count
    // in A5.
    pub(in crate::dsp::reset::engine::interrupt::middle::active) fn aprs_byte_scan_loop(
        &mut self,
    ) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e53c,
            "unexpected DSP APRS byte scan loop entry"
        );
        let count = self.regs.ilc;
        ensure!(count == 90, "unexpected DSP APRS byte scan loop count");
        self.pipeline(
            0x1180_e55a,
            2,
            count,
            &[
                (0x1180_e546, 0x2ce6),
                (0x1180_e548, 0x93c7),
                (0x1180_e54a, 0x2d66),
                (0x1180_e54c, 0xa3ce),
            ],
        )
    }

    // 0x1180e674: SPLOOPD, II=2, Table 7-4 bias two. The setup at
    // 0x1180e676 loads ILC from B4, so three iterations use B4 = 1.
    // Each iteration loads a doubleword from A3 and copies A4 to B4.
    pub(in crate::dsp::reset::engine::interrupt::middle::active) fn aprs_load_loop(
        &mut self,
    ) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e674,
            "unexpected DSP APRS load loop entry"
        );
        let b4 = self.regs.read(true, 4)?;
        ensure!(b4 == 1, "unexpected DSP APRS load loop count");
        let count = b4
            .checked_add(2)
            .context("DSP APRS load loop count overflow")?;
        self.pipeline(
            0x1180_e6a8,
            2,
            count,
            &[
                (0x1180_e686, 0x2d66),
                (0x1180_e688, 0x0303_7828),
                (0x1180_e68e, 0x2ce6),
                (0x1180_e690, 0x0319_507a),
                (0x1180_e694, 0x2c67),
                (0x1180_e696, 0xb2c7),
                (0x1180_e698, 0x03a8_d078),
            ],
        )
    }

    // 0x1180e6ba: SPLOOPD, II=3, Table 7-4 bias two. Six iterations use
    // ILC = 4. Each iteration loads a signed halfword from A6 and stores
    // it to B5 with an eight-byte stride.
    pub(in crate::dsp::reset::engine::interrupt::middle::active) fn aprs_interleave_loop(
        &mut self,
    ) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e6ba,
            "unexpected DSP APRS interleave loop entry"
        );
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP APRS interleave loop count overflow")?;
        ensure!(count == 6, "unexpected DSP APRS interleave loop count");
        self.pipeline(
            0x1180_e6f0,
            3,
            count,
            &[
                (0x1180_e6ca, 0x2c67),
                (0x1180_e6cc, 0xd6c0),
                (0x1180_e6ce, 0xac67),
                (0x1180_e6d0, 0x96d0),
                (0x1180_e6d2, 0x91c7),
                (0x1180_e6d4, 0x0190_9654),
                (0x1180_e6d8, 0x0314_4942),
            ],
        )
    }

    // 0x1180e700: SPLOOPD, II=3, Table 7-4 bias two. Six iterations use
    // ILC = 4. Each iteration loads a signed halfword from A6 and stores
    // it to A5 with an eight-byte stride while B4 is written to B5 and B6.
    pub(in crate::dsp::reset::engine::interrupt::middle::active) fn aprs_deinterleave_loop(
        &mut self,
    ) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e700,
            "unexpected DSP APRS deinterleave loop entry"
        );
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP APRS deinterleave loop count overflow")?;
        ensure!(count == 6, "unexpected DSP APRS deinterleave loop count");
        self.pipeline(
            0x1180_e730,
            3,
            count,
            &[
                (0x1180_e706, 0x2ce6),
                (0x1180_e708, 0x56e1),
                (0x1180_e70a, 0x2ce7),
                (0x1180_e70c, 0xb2c7),
                (0x1180_e70e, 0xc6c0),
                (0x1180_e710, 0x2c67),
                (0x1180_e712, 0x86d0),
                (0x1180_e714, 0x0190_9654),
                (0x1180_e718, 0x020c_1fda),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{packet::fetch, prefix::Trace};
    use anyhow::Result;
    use std::{env, path::PathBuf};

    fn sections(target: u32) -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        Cpu::start(
            &data,
            &Trace {
                target,
                ..Trace::default()
            },
        )
    }

    fn synthetic(target: u32) -> Result<Cpu> {
        Cpu::start(
            &[],
            &Trace {
                target,
                ..Trace::default()
            },
        )
    }

    fn assert_rejected(result: Result<()>, expected: &str, what: &str) {
        let message = match result {
            Ok(()) => String::new(),
            Err(error) => format!("{error:#}"),
        };
        assert!(!message.is_empty(), "{what}: accepted");
        assert!(message.contains(expected), "{what}: {message}");
    }

    fn put_u16(image: &mut [u8], address: u32, value: u16) -> Result<()> {
        let offset = usize::try_from(address - 0x1180_0000)?;
        image
            .get_mut(offset..offset + 2)
            .context("short offset schedule image")?
            .copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn put_u32(image: &mut [u8], address: u32, value: u32) -> Result<()> {
        let offset = usize::try_from(address - 0x1180_0000)?;
        image
            .get_mut(offset..offset + 4)
            .context("short offset schedule image")?
            .copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn offset_schedule() -> Result<Vec<u8>> {
        let mut image = vec![0; 0x11f00];
        put_u32(&mut image, 0x1181_1edc, 0xed80_3840)?;
        put_u32(&mut image, 0x1181_1efc, 0xefe3_028c)?;
        put_u16(&mut image, 0x1181_1ecc, 0x0de7)?;
        put_u16(&mut image, 0x1181_1ece, 0xdaef)?;
        put_u32(&mut image, 0x1181_1ed0, 0x0394_9a41)?;
        put_u16(&mut image, 0x1181_1ed4, 0x2640)?;
        put_u16(&mut image, 0x1181_1ed6, 0x2c67)?;
        put_u16(&mut image, 0x1181_1ed8, 0xc0c6)?;
        put_u16(&mut image, 0x1181_1eda, 0x9262)?;
        put_u16(&mut image, 0x1181_1ee0, 0x4bfc)?;
        put_u16(&mut image, 0x1181_1ee2, 0x8f48)?;
        put_u16(&mut image, 0x1181_1ee4, 0x2d66)?;
        put_u16(&mut image, 0x1181_1ee6, 0x73ce)?;
        put_u16(&mut image, 0x1181_1ee8, 0x4a66)?;
        put_u16(&mut image, 0x1181_1eea, 0x0c6e)?;
        put_u16(&mut image, 0x1181_1eec, 0x0c6e)?;
        put_u16(&mut image, 0x1181_1eee, 0x1c66)?;
        put_u16(&mut image, 0x1181_1ef0, 0xe1ba)?;
        Ok(image)
    }

    fn offset_cpu(b5: u32) -> Result<Cpu> {
        let image = offset_schedule()?;
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: 0x1181_1ecc,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 1, 8)?;
        cpu.regs.write(true, 5, b5)?;
        Ok(cpu)
    }

    fn assert_pair_rejected(
        target: u32,
        loop_name: &str,
        entry_error: &str,
        count_error: &str,
    ) -> Result<()> {
        let mut cpu = synthetic(target)?;
        cpu.pc = target + 1;
        let result = if target == 0x1180_e6ba {
            cpu.aprs_interleave_loop()
        } else {
            cpu.aprs_deinterleave_loop()
        };
        let what = format!("{loop_name} wrong entry");
        assert_rejected(result, entry_error, &what);
        for ilc in [3_u32, 5] {
            let mut cpu = synthetic(target)?;
            cpu.regs.ilc = ilc;
            let result = if target == 0x1180_e6ba {
                cpu.aprs_interleave_loop()
            } else {
                cpu.aprs_deinterleave_loop()
            };
            let what = format!("{loop_name} count ILC {ilc}");
            assert_rejected(result, count_error, &what);
        }
        Ok(())
    }

    fn byte_scan(bytes: &[u8; 90]) -> Result<(u32, i32)> {
        let mut cpu = sections(0x1180_e53c)?;
        let source = 0x1183_0000;
        for (index, &byte) in (0..).zip(bytes) {
            cpu.memory.store(source + index, 1, u64::from(byte))?;
        }
        cpu.regs.write(false, 4, 0)?;
        cpu.regs.write(false, 6, source)?;
        cpu.regs.write(false, 3, 0)?;
        cpu.regs.write(false, 7, 0)?;
        cpu.regs.write(false, 5, 0)?;
        cpu.regs.write(true, 4, 0)?;
        cpu.regs.ilc = 90;
        cpu.aprs_byte_scan_loop()?;
        assert_eq!(cpu.pc, 0x1180_e55a, "byte scan loop end");
        assert_eq!(cpu.regs.ilc, 0, "byte scan loop ILC");
        assert_eq!(cpu.regs.read(false, 4)?, source + 90, "byte scan A4");
        let last = i32::from(bytes.last().context("empty byte scan")?.cast_signed());
        assert_eq!(
            cpu.regs.read(false, 6)?,
            last.cast_unsigned(),
            "byte scan last signed byte"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            u32::from(last != 0),
            "byte scan last nonzero"
        );
        Ok((
            cpu.regs.read(false, 5)?,
            cpu.regs.read(true, 4)?.cast_signed(),
        ))
    }

    #[test]
    fn aprs_schedules_reject_wrong_entry_and_count() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = synthetic(0x1182_6646)?;
        cpu.pc = 0x1182_6647;
        assert_rejected(
            cpu.aprs_pcm_loop(),
            "unexpected DSP APRS PCM loop entry",
            "PCM wrong entry",
        );
        for (ilc, a6, b6, expected) in [
            (4_u32, 16_u32, 4_u32, "unexpected DSP APRS PCM loop count"),
            (9, 36, 9, "unexpected DSP APRS PCM loop count"),
            (3, 11, 3, "unexpected DSP APRS PCM loop sample count"),
            (3, 12, 2, "unexpected DSP APRS PCM loop sample count"),
            (12, 47, 12, "unexpected DSP APRS PCM loop sample count"),
            (12, 48, 11, "unexpected DSP APRS PCM loop sample count"),
        ] {
            let mut cpu = synthetic(0x1182_6646)?;
            cpu.regs.ilc = ilc;
            cpu.regs.write(false, 6, a6)?;
            cpu.regs.write(true, 6, b6)?;
            let what = format!("PCM count ILC {ilc} A6 {a6} B6 {b6}");
            assert_rejected(cpu.aprs_pcm_loop(), expected, &what);
        }

        let mut cpu = synthetic(0x1181_1ecc)?;
        cpu.pc = 0x1181_1ecd;
        assert_rejected(
            cpu.aprs_offset_loop(),
            "unexpected DSP APRS offset loop entry",
            "offset wrong entry",
        );
        for b5 in [6_u32, 8] {
            let mut cpu = offset_cpu(b5)?;
            let what = format!("offset count B5 {b5}");
            assert_rejected(
                cpu.aprs_offset_loop(),
                "unexpected DSP DV ring count",
                &what,
            );
        }

        let mut cpu = synthetic(0x1180_e53c)?;
        cpu.pc = 0x1180_e53d;
        assert_rejected(
            cpu.aprs_byte_scan_loop(),
            "unexpected DSP APRS byte scan loop entry",
            "byte scan wrong entry",
        );
        for ilc in [89_u32, 91] {
            let mut cpu = synthetic(0x1180_e53c)?;
            cpu.regs.ilc = ilc;
            let what = format!("byte scan count ILC {ilc}");
            assert_rejected(
                cpu.aprs_byte_scan_loop(),
                "unexpected DSP APRS byte scan loop count",
                &what,
            );
        }

        let mut cpu = synthetic(0x1180_e674)?;
        cpu.pc = 0x1180_e675;
        assert_rejected(
            cpu.aprs_load_loop(),
            "unexpected DSP APRS load loop entry",
            "load wrong entry",
        );
        for b4 in [0_u32, 2] {
            let mut cpu = synthetic(0x1180_e674)?;
            cpu.regs.write(true, 4, b4)?;
            let what = format!("load count B4 {b4}");
            assert_rejected(
                cpu.aprs_load_loop(),
                "unexpected DSP APRS load loop count",
                &what,
            );
        }

        for (target, loop_name, entry_error, count_error) in [
            (
                0x1180_e6ba_u32,
                "interleave",
                "unexpected DSP APRS interleave loop entry",
                "unexpected DSP APRS interleave loop count",
            ),
            (
                0x1180_e700,
                "deinterleave",
                "unexpected DSP APRS deinterleave loop entry",
                "unexpected DSP APRS deinterleave loop count",
            ),
        ] {
            assert_pair_rejected(target, loop_name, entry_error, count_error)?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_schedules_reject_damaged_markers_and_kernels() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = sections(0x1182_6646)?;
        cpu.regs.ilc = 3;
        cpu.regs.write(false, 6, 12)?;
        cpu.regs.write(true, 6, 3)?;
        cpu.memory.store(0x1182_6646, 2, 0x0ce5)?;
        assert_rejected(
            cpu.aprs_pcm_loop(),
            "wrong DSP loop marker",
            "damaged PCM marker",
        );

        let mut cpu = sections(0x1181_1ecc)?;
        cpu.regs.write(true, 5, 7)?;
        cpu.memory.store(0x1181_1ecc, 2, 0x0de6)?;
        assert_rejected(
            cpu.aprs_offset_loop(),
            "unexpected DSP DV ring op",
            "damaged offset marker",
        );

        let mut cpu = sections(0x1180_e53c)?;
        cpu.regs.ilc = 90;
        cpu.memory.store(0x1180_e53c, 4, 0x0083_8002)?;
        assert_rejected(
            cpu.aprs_byte_scan_loop(),
            "wrong DSP loop marker",
            "damaged byte scan marker",
        );

        let mut cpu = sections(0x1180_e674)?;
        cpu.regs.write(true, 4, 1)?;
        cpu.memory.store(0x1180_e674, 2, 0x0ce5)?;
        assert_rejected(
            cpu.aprs_load_loop(),
            "wrong DSP loop marker",
            "damaged load marker",
        );

        for (target, kernel_pc, kernel_bits, loop_name) in [
            (
                0x1180_e6ba_u32,
                0x1180_e6e4_u32,
                0x0003_4000_u32,
                "interleave",
            ),
            (0x1180_e700, 0x1180_e724, 0x0003_4000, "deinterleave"),
        ] {
            let mut cpu = sections(target)?;
            cpu.regs.ilc = 4;
            cpu.memory
                .store(kernel_pc, 4, u64::from(kernel_bits ^ 0x0200_0000))?;
            let result = if target == 0x1180_e6ba {
                cpu.aprs_interleave_loop()
            } else {
                cpu.aprs_deinterleave_loop()
            };
            let what = format!("damaged {loop_name} kernel");
            assert_rejected(result, "missing DSP kernel", &what);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_pcm_loop_converts_twelve_samples() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = sections(0x1182_8360)?;
        let marker = fetch(&cpu.memory.bytes, 0x1182_6646)?;
        assert_eq!(marker.bits, 0x0ce6, "PCM SPLOOP marker");
        let setup = fetch(&cpu.memory.bytes, 0x1182_6642)?;
        assert_eq!(setup.bits, 0xdb6f, "PCM ILC load");
        let groups = fetch(&cpu.memory.bytes, 0x1182_6640)?;
        assert_eq!(groups.bits, 0x5f6b, "PCM group shift");

        let input = 0x1183_e4d8;
        let output = 0x1183_e398;
        let samples = [
            i16::MIN,
            1,
            -2,
            i16::MAX,
            0,
            -15368,
            1023,
            -17,
            32767,
            -32768,
            100,
            -100,
        ];
        for (index, value) in (0..).zip(samples) {
            cpu.memory
                .store(input + 2 * index, 2, u64::from(value.cast_unsigned()))?;
        }
        cpu.regs.write(false, 4, output)?;
        cpu.regs.write(true, 4, input)?;
        cpu.regs.write(false, 6, 12)?;
        cpu.until(0x1182_6646)?;
        cpu.aprs_pcm_loop()?;
        assert_eq!(cpu.pc, 0x1182_66ac, "PCM loop did not reach its end");
        assert_eq!(cpu.regs.ilc, 0, "PCM loop did not clear ILC");
        assert_eq!(cpu.regs.read(false, 16)?, input + 24, "PCM source pointer");
        assert_eq!(
            cpu.regs.read(false, 3)?,
            output + 48,
            "PCM first destination pointer"
        );
        assert_eq!(
            cpu.regs.read(true, 6)?,
            output + 8 + 48,
            "PCM second destination pointer"
        );
        for (index, value) in (0..).zip(samples) {
            let expected = f32::from(value) / 32768.0;
            assert_eq!(
                cpu.memory.load(output + 4 * index, 4)?,
                u64::from(expected.to_bits()),
                "PCM sample {index}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_pcm_loop_converts_forty_eight_samples() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = sections(0x1182_8360)?;
        let input = 0x1183_e4d8;
        let output = 0x1183_e398;
        let samples = [
            i16::MIN,
            1,
            -2,
            i16::MAX,
            0,
            -15368,
            1023,
            -17,
            32767,
            -32768,
            100,
            -100,
            1234,
            -5678,
            0,
            1,
            -1,
            2,
            -3,
            4,
            -5,
            6,
            -7,
            8,
            9,
            -10,
            11,
            -12,
            13,
            -14,
            15,
            -16,
            17,
            -18,
            19,
            -20,
            21,
            -22,
            23,
            -24,
            25,
            -26,
            27,
            -28,
            29,
            -30,
            31,
            -32,
        ];
        for (index, value) in (0..).zip(samples) {
            cpu.memory
                .store(input + 2 * index, 2, u64::from(value.cast_unsigned()))?;
        }
        cpu.regs.write(false, 4, output)?;
        cpu.regs.write(true, 4, input)?;
        cpu.regs.write(false, 6, 48)?;
        cpu.until(0x1182_6646)?;
        cpu.aprs_pcm_loop()?;
        assert_eq!(cpu.pc, 0x1182_66ac, "PCM 48 loop end");
        assert_eq!(cpu.regs.ilc, 0, "PCM 48 loop ILC");
        assert_eq!(
            cpu.regs.read(false, 16)?,
            input + 96,
            "PCM 48 source pointer"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            output + 192,
            "PCM 48 first destination pointer"
        );
        assert_eq!(
            cpu.regs.read(true, 6)?,
            output + 8 + 192,
            "PCM 48 second destination pointer"
        );
        for (index, value) in (0..).zip(samples) {
            let expected = f32::from(value) / 32768.0;
            assert_eq!(
                cpu.memory.load(output + 4 * index, 4)?,
                u64::from(expected.to_bits()),
                "PCM 48 sample {index}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_offset_loop_advances_pointer() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = sections(0x1181_1ecc)?;
        let marker = fetch(&cpu.memory.bytes, 0x1181_1ecc)?;
        assert_eq!(marker.bits, 0x0de7, "offset SPLOOPD marker");
        let setup = fetch(&cpu.memory.bytes, 0x1181_1ece)?;
        assert_eq!(setup.bits, 0xdaef, "offset ILC load");

        cpu.regs.write(true, 5, 7)?;
        cpu.regs.write(false, 1, 8)?;
        cpu.regs.write(false, 4, 0)?;
        cpu.regs.write(false, 5, 0x1183_0000)?;
        cpu.regs.write(false, 0, 1)?;
        cpu.regs.write(true, 7, 0)?;
        cpu.regs.write(true, 3, 0)?;
        cpu.memory.store(0x1183_0022, 2, 0x1234)?;
        cpu.aprs_offset_loop()?;
        assert_eq!(cpu.pc, 0x1181_1ef2, "offset loop end");
        assert_eq!(cpu.regs.ilc, 0, "offset loop ILC");
        assert_eq!(cpu.regs.read(false, 4)?, 0, "offset A4 progress");
        assert_eq!(cpu.regs.read(false, 7)?, 0x1234, "offset A7 progress");
        assert_eq!(cpu.regs.read(false, 3)?, 0x1234, "offset A3 progress");
        assert_eq!(cpu.regs.read(false, 6)?, 8, "offset A6 copy");
        assert_eq!(cpu.regs.read(false, 0)?, 0, "offset predicate");
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_byte_scan_loop_advances_source() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = sections(0x1180_e53c)?;
        let marker = fetch(&cpu.memory.bytes, 0x1180_e53c)?;
        assert_eq!(marker.bits, 0x0083_8000, "byte scan SPLOOP marker");
        let setup = fetch(&cpu.memory.bytes, 0x1180_e540)?;
        assert_eq!(setup.bits, 0x8346, "byte scan setup");
        assert_eq!(setup.header, 0xede1_08e8, "byte scan packet header");
        assert_eq!((setup.header >> 16) & 7, 1, "byte scan packet DSZ");

        let source = 0x1183_0000;
        for index in 0..90_u32 {
            let value = u8::try_from(index)?.wrapping_mul(3).wrapping_add(0x80);
            cpu.memory.store(source + index, 1, u64::from(value))?;
        }
        cpu.regs.write(false, 4, 0)?;
        cpu.regs.write(false, 6, source)?;
        cpu.regs.write(false, 3, 0x55)?;
        cpu.regs.write(false, 7, 0x1183_0100)?;
        cpu.regs.write(true, 7, 0x1183_0200)?;
        cpu.regs.ilc = 90;
        cpu.aprs_byte_scan_loop()?;
        assert_eq!(cpu.pc, 0x1180_e55a, "byte scan loop end");
        assert_eq!(cpu.regs.ilc, 0, "byte scan loop ILC");
        assert_eq!(cpu.regs.read(false, 4)?, source + 90, "byte scan A4");
        let last = (89_u8).wrapping_mul(3).wrapping_add(0x80);
        assert_eq!(
            cpu.regs.read(false, 6)?,
            i32::from(last.cast_signed()).cast_unsigned(),
            "byte scan last signed byte"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_byte_scan_loop_sums_and_counts_sign_history() -> Result<(), Box<dyn std::error::Error>>
    {
        // The 90-byte sign-history window read at block 288. The loop
        // must accumulate the signed sum in B4 and the nonzero count
        // in A5; the masked moves only initialize those registers once.
        const BLOCK_288: [u8; 90] = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff,
            0x00, 0x00, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0xff, 0x00, 0x01, 0xff, 0xff,
            0xff, 0xff, 0x00, 0x00, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, 0xff,
            0xff, 0xff, 0xff, 0xff, 0x01, 0xff, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut mixed = [0_u8; 90];
        for (index, byte) in (0..).zip(&mut mixed) {
            *byte = match index % 9 {
                1 => 0x01,
                2 => 0xff,
                3 => 0x80,
                4 => 0x7f,
                5 => 0xfe,
                6 => 0x02,
                7 => 0x81,
                _ => 0x00,
            };
        }
        for (label, bytes, expected) in [
            ("block 288", &BLOCK_288, Some((31_u32, -17_i32))),
            ("mixed extremes", &mixed, None),
        ] {
            let mut sum = 0_i32;
            let mut count = 0_u32;
            for &byte in bytes {
                let value = i32::from(byte.cast_signed());
                sum = sum.wrapping_add(value);
                if value != 0 {
                    count += 1;
                }
            }
            if let Some((expected_count, expected_sum)) = expected {
                assert_eq!(
                    (count, sum),
                    (expected_count, expected_sum),
                    "{label}: scalar"
                );
            }
            assert_eq!(byte_scan(bytes)?, (count, sum), "{label}: loop");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_load_loop_advances_source() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = sections(0x1180_e674)?;
        let marker = fetch(&cpu.memory.bytes, 0x1180_e674)?;
        assert_eq!(marker.bits, 0x0ce7, "load SPLOOPD marker");
        let setup = fetch(&cpu.memory.bytes, 0x1180_e676)?;
        assert_eq!(setup.bits, 0xda6f, "load ILC load");

        let source = 0x1183_0000;
        let values = [
            0x1111_2222_3333_4444_u64,
            0x5555_6666_7777_8888,
            0x9999_aaaa_bbbb_cccc,
        ];
        for (index, value) in (0..).zip(values) {
            cpu.memory.store(source + 8 * index, 8, value)?;
        }
        cpu.regs.write(false, 31, source - 0x50)?;
        cpu.regs.write(true, 5, 0x9999_aaaa)?;
        cpu.regs.write(true, 10, 0x1183_0100 - 0x6f0)?;
        cpu.regs.write(false, 4, 0x1234_5678)?;
        cpu.regs.write(true, 4, 1)?;
        cpu.aprs_load_loop()?;
        assert_eq!(cpu.pc, 0x1180_e6a8, "load loop end");
        assert_eq!(cpu.regs.ilc, 0, "load loop ILC");
        assert_eq!(cpu.regs.read(false, 3)?, source + 24, "load A3 progress");
        assert_eq!(cpu.regs.read(false, 4)?, 0xbbbb_cccc, "load A4");
        assert_eq!(cpu.regs.read(false, 5)?, 0x9999_aaaa, "load A5");
        assert_eq!(cpu.regs.read(true, 4)?, 0xbbbb_cccc, "load B4 copy");
        assert_eq!(
            cpu.memory.load(0x1183_0110, 8)?,
            0x1111_2222_bbbb_cccc,
            "load stored doubleword"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_interleave_loop_stores_strided_halfwords() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = sections(0x1180_e6ba)?;
        let marker = fetch(&cpu.memory.bytes, 0x1180_e6ba)?;
        assert_eq!(marker.bits, 0x0d67, "interleave SPLOOPD marker");

        let sp = 0x1183_e000;
        let source = 0x1183_0000;
        let destination = 0x1183_0200;
        cpu.regs.write(true, 15, sp)?;
        cpu.memory.store(sp + 0xcc, 4, u64::from(destination))?;
        cpu.regs.write(false, 6, source)?;
        cpu.regs.write(false, 5, destination)?;
        cpu.regs.write(false, 3, 0)?;
        cpu.regs.write(true, 3, 0x5678)?;
        cpu.regs.write(false, 18, 0x2345)?;
        cpu.regs.write(false, 7, 0x1183_0500)?;
        cpu.regs.write(true, 7, 0x1183_0600)?;
        cpu.regs.write(false, 1, 0x1000)?;
        for index in 0..6_u32 {
            cpu.memory
                .store(source + 2 * index, 2, 0x1000 + u64::from(index))?;
        }
        cpu.regs.ilc = 4;
        cpu.aprs_interleave_loop()?;
        assert_eq!(cpu.pc, 0x1180_e6f0, "interleave loop end");
        assert_eq!(cpu.regs.ilc, 0, "interleave loop ILC");
        assert_eq!(cpu.regs.read(false, 6)?, source + 12, "interleave A6");
        assert_eq!(cpu.regs.read(false, 3)?, 0x1005, "interleave last halfword");
        assert_eq!(cpu.regs.read(true, 4)?, 0x1000, "interleave first halfword");
        assert_eq!(cpu.regs.read(true, 5)?, destination + 48, "interleave B5");
        assert_eq!(cpu.regs.read(false, 5)?, destination + 52, "interleave A5");
        assert_eq!(cpu.regs.read(true, 6)?, destination + 50, "interleave B6");
        for index in 0..6_u32 {
            assert_eq!(
                cpu.memory.load(destination + 8 * index, 2)?,
                0x1000,
                "interleave B5 store {index}"
            );
            assert_eq!(
                cpu.memory.load(destination + 2 + 8 * index, 2)?,
                0x1000,
                "interleave B6 store {index}"
            );
            assert_eq!(
                cpu.memory.load(destination + 4 + 8 * index, 2)?,
                0x1000 + u64::from(index),
                "interleave A5 store {index}"
            );
        }
        assert_eq!(
            cpu.memory.load(destination + 6, 2)?,
            0x1000,
            "interleave A4 once store"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_deinterleave_loop_stores_strided_halfwords() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = sections(0x1180_e700)?;
        let marker = fetch(&cpu.memory.bytes, 0x1180_e700)?;
        assert_eq!(marker.bits, 0x0d67, "deinterleave SPLOOPD marker");
        assert_eq!(marker.header, 0xe3e3_0368, "deinterleave packet header");
        assert_eq!((marker.header >> 16) & 7, 3, "deinterleave packet DSZ");

        let source = 0x1183_0000;
        let destination = 0x1183_0200;
        cpu.regs.write(false, 6, source)?;
        cpu.regs.write(false, 5, destination)?;
        cpu.regs.write(true, 5, destination)?;
        cpu.regs.write(true, 4, 0x1234)?;
        cpu.regs.write(false, 3, 0)?;
        cpu.regs.write(false, 4, 0x1183_0400)?;
        for index in 0..6_u32 {
            cpu.memory
                .store(source + 2 * index, 2, 0x2000 + u64::from(index))?;
        }
        cpu.regs.ilc = 4;
        cpu.aprs_deinterleave_loop()?;
        assert_eq!(cpu.pc, 0x1180_e730, "deinterleave loop end");
        assert_eq!(cpu.regs.ilc, 0, "deinterleave loop ILC");
        assert_eq!(cpu.regs.read(false, 6)?, source + 12, "deinterleave A6");
        assert_eq!(
            cpu.regs.read(false, 3)?,
            0x2005,
            "deinterleave last halfword"
        );
        assert_eq!(
            cpu.regs.read(true, 4)?,
            0x2000,
            "deinterleave first halfword"
        );
        assert_eq!(cpu.regs.read(true, 5)?, destination + 48, "deinterleave B5");
        assert_eq!(
            cpu.regs.read(false, 5)?,
            destination + 52,
            "deinterleave A5"
        );
        assert_eq!(cpu.regs.read(true, 6)?, destination + 50, "deinterleave B6");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            destination + 14,
            "deinterleave A4"
        );
        for index in 0..6_u32 {
            assert_eq!(
                cpu.memory.load(destination + 8 * index, 2)?,
                0x2000,
                "deinterleave B5 store {index}"
            );
            assert_eq!(
                cpu.memory.load(destination + 2 + 8 * index, 2)?,
                0x2000,
                "deinterleave B6 store {index}"
            );
            assert_eq!(
                cpu.memory.load(destination + 4 + 8 * index, 2)?,
                0x2000 + u64::from(index),
                "deinterleave A5 store {index}"
            );
        }
        assert_eq!(
            cpu.memory.load(destination + 6, 2)?,
            0x2000,
            "deinterleave A4 once store"
        );
        Ok(())
    }
}
