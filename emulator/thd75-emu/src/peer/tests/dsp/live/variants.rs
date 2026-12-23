// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Stock startup inputs that select the longer shared filter history.

use super::{check_irqs, nonzero, pulse, stock};
use crate::{DspMode, Radio};
use anyhow::Result;

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_long_history_inputs_receive_both_bands() -> Result<(), Box<dyn std::error::Error>> {
    for input in [9, 11, 13, 15] {
        let mut radio = Radio::with_dsp(stock()?.with_boot_input(input)?, DspMode::Firmware)?;
        // Home precedes the first shared filter setup at block +42.
        radio.advance(20)?;
        assert_eq!(radio.dsp_blocks(), Some(400));
        assert_eq!(
            radio.dsp_memory(0x1183_5b49, 1)?,
            1,
            "input {input} shared filter selector"
        );
        assert_eq!(
            radio.dsp_memory(0x1183_5b50 + 0x208, 2)?,
            256,
            "input {input} shared filter history"
        );
        assert_eq!(radio.receiver_frequencies()?, [145_000_000, 433_000_000]);
        assert_eq!(radio.squelch_open()?, [false, false]);
        radio.set_signal(145_000_000, 128)?;
        radio.advance(5)?;
        assert_eq!(radio.squelch_open()?, [true, false]);
        radio.set_signal(433_000_000, 128)?;
        assert_eq!(radio.squelch_open()?, [true, true]);
        let open = radio.snapshot()?;
        let a = pulse(&mut radio, 0x2000_0000, 0)?;
        radio.rewind(&open)?;
        let b = pulse(&mut radio, 0, 0x1000_0000)?;
        assert_eq!((nonzero(&a), nonzero(&b)), (558, 555), "input {input}");
        radio.tune(145_440)?;
        radio.advance(10)?;
        assert_eq!(radio.receiver_frequencies()?, [145_440_000, 433_000_000]);
        assert_eq!(radio.squelch_open()?, [false, true]);
        check_irqs(&radio);
    }
    Ok(())
}
