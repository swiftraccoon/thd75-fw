// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Tones and amplitude modulation on band B's serial input. Frequencies describe the
//! modeled sample stream at one VFO setting, independent of RF tuning.

mod filters;

use std::f64::consts::TAU;

use super::{check_irqs, stock};
use crate::{DspMode, PanelKey, Radio, dsp};
use anyhow::Result;

fn tone(hz: u32) -> impl Fn(f64) -> f64 {
    move |phase| 4000.0 * (f64::from(hz) * phase).sin()
}

// Return raw TX energy and the fraction at the expected audio beat.
// The final 20 ms contain whole periods. Measure both quadratures so
// the test is insensitive to the phase of the receiver's oscillator.
fn measure(
    radio: &mut Radio,
    source: impl Fn(f64) -> f64,
    settle_ticks: u32,
    beat: u32,
) -> Result<(f64, f64)> {
    let before = radio.telemetry().ticks;
    let mut samples = Vec::new();
    let step = TAU / f64::from(dsp::Block::PCM_RATE);
    for bank in 0..(settle_ticks + 2) * 20 {
        let mut input = [0; 144];
        for (i, row) in (0..).zip(input.as_chunks_mut::<6>().0) {
            let value = source(step * f64::from(bank * 24 + i)).round();
            #[expect(
                clippy::cast_possible_truncation,
                reason = "the largest modulated sine fits in ±12800 PCM16 counts"
            )]
            let sample = value as i16;
            row[3] = u32::from(sample.cast_unsigned()) << 16;
        }
        let output = radio.dsp_input(&input)?;
        if bank >= settle_ticks * 20 {
            samples.extend(dsp::serial_pcm(&output));
        }
    }
    assert_eq!(radio.telemetry().ticks - before, settle_ticks + 2);
    check_irqs(radio);
    assert_eq!(samples.len(), 960);
    let (mut sine, mut cosine, mut energy) = (0.0, 0.0, 0.0);
    for (i, sample) in (0..).zip(samples) {
        let x = f64::from(sample);
        let angle = step * f64::from(beat * i);
        let (s, c) = angle.sin_cos();
        sine = x.mul_add(s, sine);
        cosine = x.mul_add(c, cosine);
        energy = x.mul_add(x, energy);
    }
    let fraction = if energy > 0.0 {
        2.0 * sine.mul_add(sine, cosine * cosine) / (960.0 * energy)
    } else {
        0.0
    };
    Ok((energy, fraction))
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_am_recovers_the_envelope_from_a_modulated_input()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = band_b_am()?;
    radio.set_signal(162_425_000, 128)?;
    radio.advance(26)?;
    assert_eq!(radio.squelch_open()?, [false, true]);
    let open = radio.snapshot()?;
    // Switch only the 60% modulation depth, keeping the carrier
    // amplitude and the receiver's gain history identical.
    let carrier = |phase: f64| 8000.0 * (10_800.0 * phase).sin();
    let am = |phase: f64| carrier(phase) * 0.6_f64.mul_add((700.0 * phase).sin(), 1.0);
    let (energy, fraction) = measure(&mut radio, am, 20, 700)?;
    assert!(fraction > 0.95, "700 Hz fraction {fraction}");
    radio.rewind(&open)?;
    let (unmodulated, _) = measure(&mut radio, carrier, 20, 700)?;
    assert!(
        unmodulated < 0.001 * energy,
        "unmodulated energy {unmodulated}"
    );
    Ok(())
}

fn band_b_am() -> Result<Radio> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    radio.tap(PanelKey::Ab)?;
    radio.tune(162_425)?;
    for _ in 0..2 {
        radio.tap(PanelKey::Mode)?;
        radio.advance(10)?;
    }
    Ok(radio)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_band_b_selects_sidebands_and_tracks_the_beat()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = band_b_am()?;
    // Probe opposite 1.2 kHz offsets about 10.8 kHz in LSB and USB,
    // and about 10 kHz in CW. A second offset must shift the beat.
    for (mode, pass, mirror, other, beat) in [
        ("LSB", 9600, 12_000, 8800, 2000),
        ("USB", 12_000, 9600, 12_800, 2000),
        ("CW", 11_200, 8800, 10_800, 800),
    ] {
        radio.tap(PanelKey::Mode)?;
        radio.advance(10)?;
        let idle = radio.snapshot()?;
        radio.set_signal(162_425_000, 128)?;
        radio.advance(26)?;
        assert_eq!(radio.squelch_open()?, [false, true]);
        // Restore identical filter and gain histories for every tone.
        let open = radio.snapshot()?;
        let (wanted, fraction) = measure(&mut radio, tone(pass), 4, 1200)?;
        assert!(fraction > 0.99, "{mode} 1200 Hz fraction {fraction}");
        radio.rewind(&open)?;
        let (rejected, _) = measure(&mut radio, tone(mirror), 4, 1200)?;
        assert!(
            rejected < wanted * 0.0001,
            "{mode} mirror energy {rejected} vs wanted {wanted}"
        );
        radio.rewind(&open)?;
        let (_, shifted) = measure(&mut radio, tone(other), 4, beat)?;
        assert!(shifted > 0.99, "{mode} {beat} Hz fraction {shifted}");
        radio.rewind(&idle)?;
    }
    Ok(())
}
