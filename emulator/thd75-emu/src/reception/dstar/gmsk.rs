// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! 4800 bps GMSK discriminator samples at 48 kHz for test-only stimulus.
//! Bit one is negative deviation and bit zero is positive deviation, so a
//! receiver slicing at zero recovers the transmitted LSB-first bits.

use anyhow::{Result, ensure};

pub(super) const SAMPLE_RATE: u32 = 48_000;
pub(super) const SYMBOL_RATE: u32 = 4_800;
pub(super) const SAMPLES_PER_SYMBOL: usize = 10;

// Gaussian pulse shaping with BT = 0.35, similar to MMDVM's 15-tap,
// 5-sample-per-symbol D-STAR filter. This test filter spans ±1.5 symbols
// at 10 samples per symbol with zero-phase alignment.
const BT: f64 = 0.35;
const HALF_SPAN_SAMPLES: usize = 15;
const TAPS: usize = HALF_SPAN_SAMPLES * 2 + 1;
const CENTER: usize = HALF_SPAN_SAMPLES;

fn gaussian_taps() -> Result<[f64; TAPS]> {
    let sigma = (2.0_f64.ln()).sqrt() / (std::f64::consts::TAU * BT);
    let center = f64::from(u32::try_from(CENTER)?);
    let samples_per_symbol = f64::from(u32::try_from(SAMPLES_PER_SYMBOL)?);
    let mut taps = [0.0_f64; TAPS];
    let mut sum = 0.0_f64;
    for (index, tap) in taps.iter_mut().enumerate() {
        let offset = (f64::from(u32::try_from(index)?) - center) / samples_per_symbol;
        let value = (-offset * offset / (2.0 * sigma * sigma)).exp();
        *tap = value;
        sum += value;
    }
    for tap in &mut taps {
        *tap /= sum;
    }
    Ok(taps)
}

pub(super) fn gmsk_discriminator(symbols: &[bool], magnitude: i16) -> Result<Vec<i16>> {
    ensure!(magnitude >= 0, "GMSK magnitude must be non-negative");
    let taps = gaussian_taps()?;
    let mut levels = Vec::with_capacity(symbols.len() * SAMPLES_PER_SYMBOL);
    for &bit in symbols {
        let level = if bit { -1.0_f64 } else { 1.0_f64 };
        levels.extend(std::iter::repeat_n(level, SAMPLES_PER_SYMBOL));
    }
    let mut padded = vec![0.0_f64; CENTER];
    padded.extend_from_slice(&levels);
    padded.extend(std::iter::repeat_n(0.0_f64, CENTER));
    let scale = f64::from(magnitude);
    let mut samples = Vec::with_capacity(levels.len());
    for index in 0..levels.len() {
        let mut filtered = 0.0_f64;
        for (tap_index, &tap) in taps.iter().enumerate() {
            if let Some(&level) = padded.get(index + tap_index) {
                filtered = level.mul_add(tap, filtered);
            }
        }
        let value = (filtered * scale).round();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the filtered level is within ±1 and magnitude fits i16"
        )]
        let sample = value as i16;
        samples.push(sample);
    }
    Ok(samples)
}

pub(super) fn silence(samples: usize) -> Vec<i16> {
    vec![0_i16; samples]
}
