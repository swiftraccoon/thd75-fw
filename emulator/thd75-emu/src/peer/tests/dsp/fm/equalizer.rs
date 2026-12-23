// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! RX EQ sits after the two receivers mix. Compare raw serial energy
//! before any WAV normalization, speaker gain or rate conversion.

use super::{Radio, stock, tone_energy, tones};
use crate::{Key, PanelKey, View};
use anyhow::Result;

fn toggle(radio: &mut Radio) -> Result<()> {
    radio.select_menu("911")?;
    radio.press(Key::Enter)?;
    radio.press(Key::Enter)?; // Check or uncheck RX EQ.
    radio.tap(PanelKey::Ab)?;
    radio.press(Key::Menu)?;
    radio.advance(10)
}

fn adjust(radio: &mut Radio, point: usize, db: i32) -> Result<()> {
    radio.select_menu("913")?;
    radio.press(Key::Enter)?;
    for _ in 0..point {
        radio.press(Key::Down)?;
    }
    radio.tap(PanelKey::Ab)?;
    for _ in 0..db.unsigned_abs() {
        radio.press(if db < 0 { Key::Down } else { Key::Up })?;
    }
    radio.tap(PanelKey::Ab)?;
    radio.tap(PanelKey::Menu)?;
    assert_eq!(radio.screen()?.state, View::Home);
    radio.advance(10)
}

fn check_gain(power: f64, reference: f64, db: i32) {
    let measured = 10.0 * (power / reference).log10();
    assert!(
        (measured - f64::from(db)).abs() < 0.1,
        "expected {db} dB, got {measured}"
    );
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_rx_eq_changes_each_band_and_leaves_the_other_tone_alone()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::start(stock()?)?;
    for hz in radio.receiver_frequencies()? {
        radio.set_signal(hz, 128)?;
    }
    radio.advance(20)?;
    toggle(&mut radio)?;
    let flat = radio.snapshot()?;
    for (index, hz) in [400.0, 800.0, 1600.0, 3200.0, 6400.0]
        .into_iter()
        .enumerate()
    {
        let other = if index == 0 { 800.0 } else { 400.0 };
        let mut inputs = [hz, other];
        if index % 2 == 1 {
            inputs.reverse();
        }
        radio.rewind(&flat)?;
        let reference = tones(&mut radio, inputs, false)?;
        for db in [-9, 9] {
            radio.rewind(&flat)?;
            adjust(&mut radio, index, db)?;
            let audio = tones(&mut radio, inputs, false)?;
            check_gain(tone_energy(&audio, hz), tone_energy(&reference, hz), db);
            check_gain(
                tone_energy(&audio, other),
                tone_energy(&reference, other),
                0,
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_rx_eq_bypass_keeps_the_saved_levels() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::start(stock()?)?;
    radio.set_signal(144_000_000, 128)?;
    radio.advance(20)?;
    let level = |radio: &mut Radio| -> Result<f64> {
        Ok(tone_energy(&tones(radio, [400.0, 800.0], false)?, 400.0))
    };
    let reference = level(&mut radio)?;
    adjust(&mut radio, 0, 9)?;
    check_gain(level(&mut radio)?, reference, 0);
    toggle(&mut radio)?;
    check_gain(level(&mut radio)?, reference, 9);
    radio.power_cycle()?;
    radio.set_signal(144_000_000, 128)?;
    radio.advance(20)?;
    check_gain(level(&mut radio)?, reference, 9);
    toggle(&mut radio)?;
    check_gain(level(&mut radio)?, reference, 0);
    Ok(())
}
