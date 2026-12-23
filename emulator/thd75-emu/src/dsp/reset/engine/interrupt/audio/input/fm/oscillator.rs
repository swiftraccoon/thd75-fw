// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The active FM callback advances a phase accumulator, clips eight
//! signed table samples and doubles them before the receive mix.

use super::Cpu;
use anyhow::{Result, ensure};

// Byte address of the step and phase state pair.
const STATE: u32 = 0x1183_37f0;
// Byte address of the 512-halfword sine table.
const SINE: u32 = 0x1182_bb70;
// Byte address of the oscillator stack frame.
const SP: u32 = 0x1183_e340;
// Byte address of the eight-halfword oscillator output.
const OUTPUT: u32 = 0x1183_e4d8;
// Return PC after the oscillator callback.
const RETURN: u32 = 0x1181_19d8;

impl Cpu {
    pub(in crate::dsp::reset::engine::interrupt::audio::input) fn fm_oscillator(
        &mut self,
    ) -> Result<()> {
        self.retire()?;
        self.check_loop_entry()?;
        let [step, phase] = self.bank::<2>(STATE)?;
        ensure!(
            self.pc == 0x1182_53c0
                && self.regs.read(true, 3)? == RETURN
                && self.regs.read(true, 15)? == SP
                && self.regs.read(true, 4)? == SP + 8
                && self.regs.read(false, 1)? == 0
                && self.regs.read(false, 4)? == STATE
                && self.regs.read(false, 18)? == OUTPUT
                && self.memory.load(STATE + 8, 2)? == 8,
            "wrong DSP FM oscillator arguments"
        );
        let start = self.memory.changes.len();
        self.until(0x1182_53e8)?;
        ensure!(
            self.regs.read(false, 5)? == SINE
                && self.regs.read(true, 5)? == SINE
                && self.regs.read(false, 6)? == STATE
                && self.regs.read(true, 7)? == step
                && self.regs.read(false, 4)? == phase,
            "wrong DSP FM oscillator setup"
        );
        self.pipeline(
            0x1182_5430,
            2,
            4,
            &[
                (0x1182_53f0, 0xac66),
                (0x1182_53f2, 0x37d7),
                (0x1182_5412, 0xac66),
                (0x1182_5414, 0x0348_c942),
                (0x1182_541a, 0x2c67),
                (0x1182_5420, 0x01c8_9058),
            ],
        )?;
        self.until(RETURN)?;
        self.check_loop_entry()?;
        // The caller does the clipping with MAX2 and predicated EXT.
        // Its last two scratch stores issue in parallel with SPLOOPD.
        self.until(0x1181_1ad8)?;
        self.pipeline(
            0x1181_1af8,
            1,
            8,
            &[(0x1181_1aee, 0x2ce6), (0x1181_1af0, 0xb907)],
        )?;
        self.issue()?;
        ensure!(
            self.pc == 0x1181_1b0c
                && self.regs.read(true, 15)? == SP
                && self.regs.read(false, 5)? == SP + 40
                && self.regs.read(true, 5)? == OUTPUT + 16,
            "wrong DSP FM oscillator return"
        );
        self.check_loop_entry()?;
        self.check_fm_wave(start, step, phase)
    }

    // Check every byte in issue order. Each pair's odd sample is
    // stored first, then the even sample. Clipping has a different
    // order because the guest unrolls the eight comparisons.
    fn check_fm_wave(&self, start: usize, step: u32, phase: u32) -> Result<()> {
        let mut stores = self.memory.changes.iter().skip(start).copied();
        let sample = |i: u32| -> Result<i16> {
            let index = phase.wrapping_add(i.wrapping_mul(step)) >> 23;
            Ok(u16::try_from(self.memory.load(SINE + index * 2, 2)?)?.cast_signed())
        };
        for i in [1, 0, 3, 2, 5, 4, 7, 6] {
            let at = SP + 8 + i * 2;
            ensure!(
                stores
                    .by_ref()
                    .take(2)
                    .eq((at..).zip(sample(i)?.to_le_bytes())),
                "wrong DSP FM sine sample {i}"
            );
        }
        let next = phase.wrapping_add(step.wrapping_mul(8));
        ensure!(
            stores
                .by_ref()
                .take(4)
                .eq((STATE + 4..).zip(next.to_le_bytes())),
            "wrong DSP FM phase advance"
        );
        for i in [3, 1, 0, 6, 5, 7, 2, 4] {
            let at = SP + 24 + i * 2;
            let clipped = sample(i)?.clamp(-8192, 8192);
            ensure!(
                stores
                    .by_ref()
                    .take(2)
                    .eq((at..).zip(clipped.to_le_bytes())),
                "wrong DSP FM clipped sample {i}"
            );
        }
        for i in 0..8 {
            let at = OUTPUT + i * 2;
            let scaled = sample(i)?.clamp(-8192, 8192) * 2;
            ensure!(
                stores.by_ref().take(2).eq((at..).zip(scaled.to_le_bytes())),
                "wrong DSP FM output sample {i}"
            );
        }
        ensure!(stores.next().is_none(), "extra DSP FM oscillator stores");
        Ok(())
    }

    // The second PCM conversion accepts either the direct input or
    // the eight samples returned by the FM gain stage. SPTRUNC drops
    // fractional bits after the guest multiplies by 32768.
    pub(in crate::dsp::reset::engine::interrupt::audio::input) fn fm_gain(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1181_7224
                && self.regs.read(false, 3)? == 2
                && self.regs.read(false, 11)? == 32768.0_f32.to_bits()
                && self.regs.read(true, 10)? == OUTPUT - 4
                && self.regs.read(true, 11)? == SP + 8
                && self.regs.read(true, 15)? == SP,
            "wrong DSP FM gain arguments"
        );
        let start = self.memory.changes.len();
        self.pipeline(
            0x1181_726e,
            2,
            4,
            &[
                (0x1181_7232, 0x2c67),
                (0x1181_7234, 0x082c_0fd8),
                (0x1181_7254, 0x0013_0000),
                (0x1181_7258, 0x01a8_d1a0),
                (0x1181_725c, 0x0023_0000),
                (0x1181_7260, 0x0228_81a2),
            ],
        )?;
        let mut stores = self.memory.changes.iter().skip(start).copied();
        for i in [1, 3, 0, 5, 2, 7, 4, 6] {
            let [bits] = self.bank(SP + 8 + 4 * i)?;
            let sample = f32::from_bits(bits) * 32768.0;
            ensure!(sample.is_finite(), "non-finite DSP FM gain input");
            #[expect(
                clippy::cast_possible_truncation,
                reason = "SPTRUNC converts to a signed word before STH stores the low half"
            )]
            let bytes = (sample as i32).to_le_bytes();
            let at = OUTPUT + i * 2;
            ensure!(
                stores.by_ref().take(2).eq((at..).zip([bytes[0], bytes[1]])),
                "wrong DSP FM gain sample {i}"
            );
        }
        ensure!(stores.next().is_none(), "extra DSP FM gain stores");
        Ok(())
    }
}
