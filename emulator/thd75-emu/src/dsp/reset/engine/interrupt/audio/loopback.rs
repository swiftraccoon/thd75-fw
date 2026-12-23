// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compare the normal startup source with the firmware's direct capture
//! source. Change only the copy of the shared selector before task setup.

use super::Cpu;
use crate::dsp::reset::engine::Pins;
use anyhow::{Result, ensure};

// Byte address of the shared capture source selector.
const SOURCE: u32 = 0x8000_0421;
// Byte address of the 96-byte direct capture buffer.
const CAPTURE: u32 = 0x1183_42d8;

impl Cpu {
    pub(in crate::dsp::reset::engine) fn loopback(mut self, pins: Pins) -> Result<String> {
        let original = self.memory.load(SOURCE, 1)?;
        self.memory.store(SOURCE, 1, 6)?;
        let post = self.start_probe(pins)?;
        let stream = self.trace_stream(&post, None)?;
        ensure!(
            self.memory.load(0x1182_9d4d, 1)? == 6 && self.memory.load(0x1183_35b5, 1)? == 6,
            "DSP did not import the direct capture selector"
        );
        Ok(format!(
            "Isolated DSP loopback  private selector {SOURCE:#010x} = 6 (ARM selected {original})\n\
             Loopback TX  {}\n",
            stream.transmit_summary()
        ))
    }

    // A10=6 indexes 0x1183E71C. The guest branches through that pointer
    // and copies the 24 floats produced from lane 4. Require both the
    // branch and the complete ordered stores, even on silent input.
    pub(in crate::dsp::reset::engine::interrupt) fn direct_capture(
        &mut self,
        link: u32,
        output: u32,
    ) -> Result<()> {
        let mut captured = [0; 96];
        for (byte, address) in captured.iter_mut().zip(CAPTURE..) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        let start = self.memory.changes.len();
        self.until(0x1181_7860)?;
        self.issue()?;
        ensure!(self.pc == 0x1181_7990, "wrong DSP direct capture target");
        self.until(0x1181_7996)?;
        self.pipeline(
            0x1181_79b4,
            2,
            12,
            &[(0x1181_79aa, 0x2c67), (0x1181_79ac, 0xde06)],
        )?;
        self.until(link)?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .copied()
                .eq((output..).zip(captured)),
            "incorrect DSP direct capture stores"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::source_one;
    use super::*;
    use anyhow::Context as _;

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn direct_capture_reaches_tx_two_frames_later_only_on_lane_six()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = source_one()?;
        let mut stock = cpu.clone();
        let post = stock.start_probe(Pins::STOCK)?;
        assert!(
            stock
                .trace_stream(&post, None)?
                .output
                .iter()
                .all(|&word| word == 0),
            "stock TX changed"
        );

        let control = cpu.clone().loopback(Pins::STOCK)?;
        assert!(control.contains("224 nonzero of 1152 words"), "{control}");
        assert!(control.contains("first nonzero frame +03"), "{control}");
        assert!(
            control.contains("13d9a6ac96230f4a6d94b4dab7551ae28c25832104349f83158644251b161dce"),
            "{control}"
        );
        assert_eq!(cpu.memory.load(SOURCE, 1)?, 1);

        // Lane 6 occupies the first word of each four-word TX row.
        // Frames 1 and 2 drain banks filled before any tagged input.
        cpu.memory.store(SOURCE, 1, 6)?;
        let post = cpu.start_probe(Pins::STOCK)?;
        let trace = cpu.trace_stream(&post, None)?;
        let expected = [0, 0, 8, 24, 24, 24, 24, 24, 24, 24, 24, 24];
        assert_eq!(trace.output.len(), expected.len() * 96);
        for (block, count) in trace.output.as_chunks::<96>().0.iter().zip(expected) {
            assert_eq!(block.iter().filter(|&&sample| sample != 0).count(), count);
            for &[_sample, lane8, lane7, lane9] in block.as_chunks::<4>().0 {
                assert_eq!([lane8, lane7, lane9], [0; 3]);
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn direct_capture_impulse_matches_the_selected_input_and_guest_taps()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::dsp::reset::engine::post::word;

        let mut base = source_one()?;
        base.memory.store(SOURCE, 1, 6)?;
        let post = base.start_probe(Pins::STOCK)?;
        // The third word of each six-word RX row feeds lane 4. An
        // impulse in any other column should leave all four TX lanes
        // silent, even at half scale. Only the last completion passes
        // the countdown gate and reaches the FIR.
        for column in 0..6 {
            let mut cpu = base.clone();
            let mut input = [0; 144];
            *input.get_mut(column).context("missing RX slot")? = 0x4000_0000;
            let _irq = cpu.completions(&post, &input)?;
            assert!(cpu.sample_calls()?.is_none(), "unexpected open DSP channel");
            let output = cpu.output_frame()?;

            // Zero history and one nonzero sample reduce each dot
            // product to a single tap. The guest applies the input
            // gain, the 32-tap filter, then the scale at 0x11808AF4.
            let gain = f32::from_bits(word(&cpu.memory, 0x1183_3728)?);
            let taps = word(&cpu.memory, 0x1183_397c)?;
            let scale = f32::from_bits(0x3f57_65ab);
            for row in 0..24 {
                let tap = f32::from_bits(word(&cpu.memory, taps + 4 * (31 - row))?);
                let expected = if column == 2 {
                    (0.5 * gain * tap * scale * 2_147_483_648.0).round_ties_even()
                } else {
                    0.0
                };
                let address = output + 16 * row;
                let actual = word(&cpu.memory, address)?.cast_signed();
                assert!(
                    (f64::from(actual) - f64::from(expected)).abs() < 0.5,
                    "RX column {column}, row {row}, expected {expected}, got {actual}"
                );
                if column == 2 && row == 16 {
                    assert!(actual > 0, "silent impulse response");
                }
                assert_eq!(cpu.memory.load(address + 4, 8)?, 0);
                assert_eq!(word(&cpu.memory, address + 12)?, 0);
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn direct_capture_requires_the_firmware_branch_and_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = source_one()?;
        for (address, width, replacement) in [
            (0x1183_e71c, 4, 0x1181_7864), // use the normal interpolator
            (0x1181_79ac, 2, 0x0c6e),      // drop output pointer setup
            (0x1181_79b2, 2, 0x0c6e),      // omit a store, initially all zeros
        ] {
            let mut damaged = base.clone();
            damaged.memory.store(address, width, replacement)?;
            assert!(
                damaged.loopback(Pins::STOCK).is_err(),
                "accepted edit at {address:#x}"
            );
        }
        Ok(())
    }
}
