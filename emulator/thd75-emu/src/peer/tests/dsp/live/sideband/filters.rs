// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 band B menus 120–122 and 170–171. Probe serial output
//! after each change so a screen refresh alone cannot pass the tests.

use super::{band_b_am, measure, tone};
use crate::{Key, PanelKey, Radio};
use anyhow::Result;

fn band_b(steps_after_am: u32) -> Result<Radio> {
    let mut radio = band_b_am()?;
    for _ in 0..steps_after_am {
        radio.tap(PanelKey::Mode)?;
        radio.advance(10)?;
    }
    Ok(radio)
}

fn select(radio: &mut Radio, menu: &str, down: usize) -> Result<()> {
    radio.select_menu(menu)?;
    radio.press(Key::Enter)?;
    for _ in 0..down {
        radio.press(Key::Down)?;
        // Allow the DSP to apply each edit before the next key.
        radio.advance(35)?;
    }
    radio.press(Key::Enter)?;
    radio.press(Key::Menu)?;
    radio.advance(10)
}

fn open(radio: &mut Radio) -> Result<()> {
    radio.set_signal(162_425_000, 128)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [false, true]);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn cw_pitch_and_reverse_change_the_beat() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = band_b(3)?;
    let start = radio.snapshot()?;
    for (down, pitch) in [800, 700, 600, 500, 400, 1000, 900].into_iter().enumerate() {
        radio.rewind(&start)?;
        select(&mut radio, "170", down)?;
        open(&mut radio)?;
        let (_, fraction) = measure(&mut radio, tone(10_800), 8, pitch)?;
        assert!(fraction > 0.99, "pitch {pitch} Hz fraction {fraction}");
    }
    radio.rewind(&start)?;
    open(&mut radio)?;
    // Keep the same carrier open. Reverse swaps the sign of the
    // offset about 10.8 kHz and leaves the selected pitch alone.
    for (down, beats) in [[1000, 600], [600, 1000]].into_iter().enumerate() {
        select(&mut radio, "171", down)?;
        for (input, beat) in [11_000, 10_600].into_iter().zip(beats) {
            let (_, fraction) = measure(&mut radio, tone(input), 10, beat)?;
            assert!(
                fraction > 0.99,
                "reverse {down}, {beat} Hz fraction {fraction}"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn cw_width_changes_rejection_and_survives_power_cycle() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = band_b(3)?;
    let start = radio.snapshot()?;
    // Down cycles 1.0, 0.5, 0.3, 2.0, 1.5 kHz. Measure the tone
    // 900 Hz above center with identical initial gain and history.
    let mut energy = [0.0; 5];
    for (down, value) in energy.iter_mut().enumerate() {
        radio.rewind(&start)?;
        select(&mut radio, "121", down)?;
        open(&mut radio)?;
        let (power, fraction) = measure(&mut radio, tone(11_700), 8, 1700)?;
        assert!(fraction > 0.99, "width step {down} fraction {fraction}");
        *value = power;
    }
    let [normal, narrow, narrowest, widest, wide] = energy;
    assert!(normal > 10.0 * narrow.max(narrowest), "{energy:?}");
    assert!(wide.min(widest) > 1.5 * normal, "{energy:?}");
    radio.rewind(&start)?;
    select(&mut radio, "121", 2)?;
    radio.power_cycle()?;
    open(&mut radio)?;
    let (power, fraction) = measure(&mut radio, tone(11_700), 8, 1700)?;
    assert!(
        fraction > 0.99 && power < normal / 10.0,
        "{power}, {fraction}"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn ssb_high_cut_changes_both_sidebands() -> Result<(), Box<dyn std::error::Error>> {
    for (steps, input) in [(1, 7900), (2, 13_700)] {
        let mut radio = band_b(steps)?;
        let start = radio.snapshot()?;
        // 2.4, 2.2, 3.0, 2.8, 2.6 kHz. Probe 2.9 kHz from center.
        let mut energy = [0.0; 5];
        for (down, value) in energy.iter_mut().enumerate() {
            radio.rewind(&start)?;
            select(&mut radio, "120", down)?;
            open(&mut radio)?;
            let (power, fraction) = measure(&mut radio, tone(input), 8, 2900)?;
            assert!(
                fraction > 0.99,
                "input {input}, step {down} fraction {fraction}"
            );
            *value = power;
        }
        let [_, narrow, widest, wide, medium] = energy;
        assert!(
            widest.min(wide).min(medium) > 4.0 * narrow,
            "{input} {energy:?}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn am_high_cut_changes_both_filter_stages() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = band_b_am()?;
    let start = radio.snapshot()?;
    // 6.0, 4.5, 3.0, 7.5 kHz. The 3 kHz selection shortens both cascades.
    let mut energy = [0.0; 4];
    for (down, value) in energy.iter_mut().enumerate() {
        radio.rewind(&start)?;
        select(&mut radio, "122", down)?;
        open(&mut radio)?;
        let am = |phase: f64| {
            8000.0 * (10_800.0 * phase).sin() * 0.6_f64.mul_add((3900.0 * phase).sin(), 1.0)
        };
        let (power, fraction) = measure(&mut radio, am, 17, 3900)?;
        assert!(power > 0.0, "AM high-cut step {down} produced no energy");
        if down == 2 {
            assert!(
                fraction > 0.0,
                "AM high-cut step {down} lost the 3900 Hz beat"
            );
        } else {
            assert!(
                fraction > 0.99,
                "AM high-cut step {down} fraction {fraction}"
            );
        }
        *value = power * fraction;
    }
    let [normal, medium, narrow, wide] = energy;
    assert!(narrow > 0.0, "3 kHz AM high-cut produced no energy");
    assert!(normal.min(medium).min(wide) > 1000.0 * narrow, "{energy:?}");
    Ok(())
}
