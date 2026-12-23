// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Mixed FM on band A and AM on band B through the stock V1.03 DSP.

use std::f64::consts::TAU;

use super::{check_irqs, stock};
use crate::{DspMode, PanelKey, Radio, dsp};
use anyhow::Result;

mod broadcast;
mod if_output;

fn mixed() -> Result<Radio> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    radio.tap(PanelKey::Ab)?;
    radio.tune(162_425)?;
    for _ in 0..2 {
        radio.tap(PanelKey::Mode)?;
        radio.advance(10)?;
    }
    Ok(radio)
}

// Feed a 700 Hz FM tone on A and a 1100 Hz modulated AM carrier on B.
// Return raw TX energy and the fraction at each audio tone.
fn measure(radio: &mut Radio, settle_ticks: u32) -> Result<(f64, f64, f64)> {
    let before = radio.telemetry().ticks;
    let mut samples = Vec::new();
    let step = TAU / f64::from(dsp::Block::PCM_RATE);
    for bank in 0..(settle_ticks + 2) * 20 {
        let mut input = [0; 144];
        for (i, row) in (0..).zip(input.as_chunks_mut::<6>().0) {
            let phase = step * f64::from(bank * 24 + i);
            let a = 1024.0 * (700.0 * phase).sin();
            let b =
                8000.0 * (10_800.0 * phase).sin() * 0.6_f64.mul_add((1100.0 * phase).sin(), 1.0);
            #[expect(clippy::cast_possible_truncation, reason = "fits in PCM16")]
            let a = a.round() as i16;
            #[expect(clippy::cast_possible_truncation, reason = "fits in PCM16")]
            let b = b.round() as i16;
            row[0] = u32::from(a.cast_unsigned()) << 16;
            row[3] = u32::from(b.cast_unsigned()) << 16;
        }
        let output = radio.dsp_input(&input)?;
        if bank >= settle_ticks * 20 {
            samples.extend(dsp::serial_pcm(&output));
        }
    }
    assert_eq!(radio.telemetry().ticks - before, settle_ticks + 2);
    check_irqs(radio);
    assert_eq!(samples.len(), 960);
    let (mut s700, mut c700, mut s1100, mut c1100, mut energy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, sample) in (0..).zip(samples) {
        let x = f64::from(sample);
        let angle = step * f64::from(i);
        let (s, c) = (700.0 * angle).sin_cos();
        let (s2, c2) = (1100.0 * angle).sin_cos();
        s700 = x.mul_add(s, s700);
        c700 = x.mul_add(c, c700);
        s1100 = x.mul_add(s2, s1100);
        c1100 = x.mul_add(c2, c1100);
        energy = x.mul_add(x, energy);
    }
    let (f700, f1100) = if energy > 0.0 {
        (
            2.0 * s700.mul_add(s700, c700 * c700) / (960.0 * energy),
            2.0 * s1100.mul_add(s1100, c1100 * c1100) / (960.0 * energy),
        )
    } else {
        (0.0, 0.0)
    };
    Ok((energy, f700, f1100))
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_mixed_fm_and_am_receivers_mix_into_one_audio_stream()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = mixed()?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_signal(162_425_000, 128)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [true, true]);
    let open = radio.snapshot()?;

    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert!(energy > 0.0);
    assert!((f700 - 0.931).abs() < 0.005, "700 Hz fraction {f700}");
    assert!((f1100 - 0.069).abs() < 0.005, "1100 Hz fraction {f1100}");

    radio.rewind(&open)?;
    radio.set_signal(144_000_000, 0)?;
    radio.advance(20)?;
    assert_eq!(radio.squelch_open()?, [false, true]);
    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert!(energy > 0.0);
    assert!(f700 < 0.001, "dropped A leaked 700 Hz fraction {f700}");
    assert!(f1100 > 0.99, "remaining B 1100 Hz fraction {f1100}");

    radio.rewind(&open)?;
    radio.set_signal(162_425_000, 0)?;
    radio.advance(20)?;
    assert_eq!(radio.squelch_open()?, [true, false]);
    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert!(energy > 0.0);
    assert!(f700 > 0.99, "remaining A 700 Hz fraction {f700}");
    assert!(f1100 < 0.001, "dropped B leaked 1100 Hz fraction {f1100}");

    radio.rewind(&open)?;
    radio.clear_signals()?;
    radio.advance(20)?;
    assert_eq!(radio.squelch_open()?, [false, false]);
    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert_eq!(energy, 0.0);
    assert_eq!((f700, f1100), (0.0, 0.0));
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_mixed_squelch_thresholds_differ_by_mode() -> Result<(), Box<dyn std::error::Error>>
{
    let mut radio = mixed()?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [false, false]);
    let closed = radio.snapshot()?;

    radio.set_signal(144_000_000, 40)?;
    radio.set_signal(162_425_000, 40)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [false, true]);
    assert_eq!(radio.meter_samples()?, [40, 40]);

    radio.rewind(&closed)?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_signal(162_425_000, 128)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [true, true]);
    assert_eq!(radio.meter_samples()?, [128, 128]);
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_mixed_scan_pauses_on_band_a_with_both_carriers_open()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = mixed()?;
    radio.tap(PanelKey::Ab)?;
    radio.schedule_signal(4, 144_025_000, 128)?;
    radio.schedule_signal(4, 162_425_000, 128)?;
    radio.start_scan()?;
    assert_eq!(radio.scan_modes()?, [1, 0]);
    radio.advance(26)?;
    assert_eq!(radio.scan_modes()?, [1, 0]);
    assert_eq!(radio.receiver_frequencies()?, [144_025_000, 162_425_000]);
    assert_eq!(radio.squelch_open()?, [true, true]);
    assert_eq!(radio.meter_samples()?, [128, 128]);
    radio.clear_signals()?;
    assert_eq!(radio.squelch_open()?, [false, false]);
    radio.stop_scan()?;
    assert_eq!(radio.scan_modes()?, [0, 0]);
    check_irqs(&radio);
    Ok(())
}

fn tuning_mode(radio: &Radio) -> Result<u32> {
    crate::machine::num(&radio.cpu, crate::panel::TUNING + 9, 1)
}

fn toggle_fm_narrow(radio: &mut Radio) -> Result<()> {
    use crate::{Key, View};
    assert_eq!(radio.screen()?.state, View::Home);
    radio.select_menu("103")?;
    radio.press(Key::Enter)?;
    radio.press(Key::Down)?;
    radio.press(Key::Enter)?;
    radio.press(Key::Menu)?;
    assert_eq!(radio.screen()?.state, View::Home);
    Ok(())
}

fn narrow_fm_audio() -> Result<(f64, f64, f64)> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    toggle_fm_narrow(&mut radio)?;
    assert_eq!(tuning_mode(&radio)?, 0x69);
    radio.set_signal(144_000_000, 128)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [true, false]);
    assert_eq!(radio.meter_samples()?, [128, 0]);
    measure(&mut radio, 20)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_fm_narrow_persists_and_matches_native_receiver()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::View;

    // Grounded control: the same startup input with menu 103 untouched.
    let control = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Reply)?;
    assert_eq!(tuning_mode(&control)?, 0x01);
    let control_digests = control.storage_digests();

    // Menu 103 changes the active VFO's RX/TX mode nibbles. The setting
    // is RAM-only until the power path commits the tuning record.
    let mut narrow = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Reply)?;
    toggle_fm_narrow(&mut narrow)?;
    assert_eq!(tuning_mode(&narrow)?, 0x69);
    assert_eq!(narrow.storage_digests(), control_digests);
    narrow.power_cycle()?;
    assert_eq!(narrow.screen()?.state, View::Home);
    assert_eq!(tuning_mode(&narrow)?, 0x69);
    assert_ne!(narrow.storage_digests(), control_digests);
    let saved = narrow.storage_digests();
    narrow.reload()?;
    assert_eq!(tuning_mode(&narrow)?, 0x69);
    assert_eq!(narrow.storage_digests(), saved);
    narrow.set_signal(144_000_000, 128)?;
    narrow.advance(26)?;
    assert_eq!(narrow.squelch_open()?, [true, false]);
    assert_eq!(narrow.meter_samples()?, [128, 0]);

    // Native FM audio control in the live DSP.
    let mut native = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    assert_eq!(tuning_mode(&native)?, 0x01);
    native.set_signal(144_000_000, 128)?;
    native.advance(26)?;
    assert_eq!(native.squelch_open()?, [true, false]);
    assert_eq!(native.meter_samples()?, [128, 0]);
    let (native_energy, native_f700, native_f1100) = measure(&mut native, 20)?;
    assert!(native_energy > 0.0, "native FM produced no audio");
    assert!(native_f700 > 0.99, "native 700 Hz fraction {native_f700}");
    assert!(
        native_f1100 < 0.001,
        "native 1100 Hz fraction {native_f1100}"
    );
    check_irqs(&native);

    // Narrow FM reaches the live DSP as channel mode 1. Compare the
    // recovered tone with the native FM control.
    let (energy, f700, f1100) = narrow_fm_audio()?;
    assert!(energy > 0.0, "narrow FM produced no audio");
    assert!(
        (f700 - native_f700).abs() < 0.005,
        "narrow 700 Hz fraction {f700}"
    );
    assert!(f1100 < 0.001, "narrow 1100 Hz fraction {f1100}");
    Ok(())
}

const MODE_A: u32 = 0x1182_d5a8 + 5;

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_narrow_fm_receives_the_same_700_hz_tone() -> Result<(), Box<dyn std::error::Error>>
{
    for (narrow_mode, expected_mode) in [(false, 0), (true, 1)] {
        let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
        if narrow_mode {
            toggle_fm_narrow(&mut radio)?;
        }
        // Closed control: no carrier, no audio.
        radio.advance(26)?;
        assert_eq!(radio.squelch_open()?, [false, false]);
        let (energy, f700, f1100) = measure(&mut radio, 20)?;
        assert_eq!(energy, 0.0);
        assert_eq!((f700, f1100), (0.0, 0.0));
        // Open band A with a 700 Hz FM tone.
        radio.set_signal(144_000_000, 128)?;
        radio.advance(26)?;
        assert_eq!(radio.squelch_open()?, [true, false]);
        assert_eq!(radio.meter_samples()?, [128, 0]);
        assert_eq!(radio.dsp_memory(MODE_A, 1)?, expected_mode);
        let (energy, f700, f1100) = measure(&mut radio, 20)?;
        assert!(energy > 0.0, "no audio for mode {expected_mode}");
        assert!(
            (f700 - 1.0).abs() < 0.01,
            "700 Hz fraction {f700} for mode {expected_mode}"
        );
        assert!(
            f1100 < 0.001,
            "1100 Hz fraction {f1100} for mode {expected_mode}"
        );
        assert!(radio.dsp_blocks().is_some_and(|blocks| blocks > 0));
        check_irqs(&radio);
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_fm_radio_mode_routes_away_from_vfo_mix() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = mixed()?;
    radio.set_fm_mode(true)?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_signal(162_425_000, 128)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [true, true]);
    assert_eq!(radio.meter_samples()?, [128, 128]);
    // FM Radio Mode closes both DSP band gates while the ARM squelch and
    // meters stay open. mix_channels clears both channel buffers; the
    // broadcast branch also reads serial column 1, which measure() leaves
    // zero. No broadcast RF model is involved.
    assert_eq!(radio.dsp_memory(0x1182_9da5, 2)?, 0);
    assert_eq!(radio.dsp_memory(0x1182_9da7, 1)?, 0);
    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert_eq!(energy, 0.0);
    assert_eq!((f700, f1100), (0.0, 0.0));
    let (column_one, fraction) = broadcast::measure_column(&mut radio, 1, 700.0, 20)?;
    assert_eq!(column_one, 0.0, "broadcast column leaked into VFO mix");
    assert_eq!(fraction, 0.0, "broadcast column tone fraction");

    // Returning to the normal VFO mix restores both tones.
    radio.set_fm_mode(false)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [true, true]);
    assert_eq!(radio.meter_samples()?, [128, 128]);
    assert_eq!(radio.dsp_memory(0x1182_9da5, 2)?, 0x0101);
    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert!(energy > 0.0, "FM mode off produced no audio");
    assert!(f700 > 0.2, "700 Hz fraction {f700}");
    assert!(f1100 > 0.2, "1100 Hz fraction {f1100}");
    assert!(
        f700 + f1100 > 0.99,
        "unexpected mixed spectrum {f700} {f1100}"
    );
    check_irqs(&radio);
    Ok(())
}
