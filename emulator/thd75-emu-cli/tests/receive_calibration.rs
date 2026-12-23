// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Synthetic tests for the receive calibration example.

use analysis::analyze;
use anyhow::{Context as _, Result};
use png as _;
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicU64, Ordering},
};
use thd75_emu::dsp::MAX_WAV_BYTES;
use thd75_emu_cli as _;
use wav::{SampleFormat, Wav};

#[path = "../examples/receive_calibration/analysis.rs"]
mod analysis;
#[path = "../examples/receive_calibration/cli.rs"]
mod cli;
#[path = "../examples/receive_calibration/wav.rs"]
mod wav;

const RATE: u32 = 48_000;

const fn wav_format(samples: Vec<f64>, format: SampleFormat) -> Wav {
    Wav {
        rate: RATE,
        format,
        samples,
        clipped: 0,
    }
}

const fn wav(samples: Vec<f64>) -> Wav {
    wav_format(samples, SampleFormat::Pcm32)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test durations are positive and bounded"
)]
fn sample_count(seconds: f64) -> usize {
    (seconds * f64::from(RATE)) as usize
}

fn chirp(seconds: f64, start_hz: f64, end_hz: f64, amplitude: f64) -> Vec<f64> {
    let count = sample_count(seconds);
    let duration = seconds;
    let mut samples: Vec<f64> = (0..count)
        .map(|index| {
            let t = count_f64(index) / f64::from(RATE);
            let sweep = (end_hz - start_hz) * t * t / (2.0 * duration);
            let phase = std::f64::consts::TAU * start_hz.mul_add(t, sweep);
            amplitude * phase.sin()
        })
        .collect();
    let mean = samples.iter().sum::<f64>() / count_f64(samples.len());
    for sample in &mut samples {
        *sample -= mean;
    }
    samples
}

fn sine(seconds: f64, hz: f64, amplitude: f64) -> Vec<f64> {
    let count = sample_count(seconds);
    (0..count)
        .map(|index| {
            let t = count_f64(index) / f64::from(RATE);
            amplitude * (std::f64::consts::TAU * hz * t).sin()
        })
        .collect()
}

fn tone_burst(seconds: f64, start: f64, end: f64, hz: f64, amplitude: f64) -> Vec<f64> {
    let count = sample_count(seconds);
    (0..count)
        .map(|index| {
            let t = count_f64(index) / f64::from(RATE);
            if t >= start && t < end {
                amplitude * (std::f64::consts::TAU * hz * (t - start)).sin()
            } else {
                0.0
            }
        })
        .collect()
}

fn shifted(samples: &[f64], shift: i64, gain: f64) -> Vec<f64> {
    let mut output = vec![0.0; samples.len()];
    for (index, &sample) in samples.iter().enumerate() {
        let target = i64::try_from(index).unwrap_or(i64::MAX) + shift;
        if let Ok(target) = usize::try_from(target)
            && let Some(slot) = output.get_mut(target)
        {
            *slot = sample * gain;
        }
    }
    output
}

fn noise(count: usize) -> Result<Vec<i32>> {
    let mut state = 0x1234_5678_u32;
    let mut samples = Vec::with_capacity(count);
    for _ in 0..count {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let value = i16::try_from((state >> 17) & 0x7fff)? - 16_384;
        samples.push(i32::from(value));
    }
    Ok(samples)
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(case: &str) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "thd75-calibration-{case}-{}-{serial}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

fn paths_args(paths: &[&Path]) -> Vec<OsString> {
    paths
        .iter()
        .map(|path| path.as_os_str().to_os_string())
        .collect()
}

fn run_cli(args: &[OsString]) -> Result<(ExitCode, String)> {
    let mut output = Vec::new();
    let code = cli::run(args, &mut output)?;
    Ok((code, String::from_utf8(output)?))
}

fn cli_error(args: &[OsString]) -> Result<String> {
    let mut output = Vec::new();
    let error = cli::run(args, &mut output)
        .err()
        .context("accepted invalid arguments")?;
    Ok(format!("{error:#}"))
}

fn parse_error(bytes: &[u8]) -> Result<String> {
    let error = Wav::parse(bytes).err().context("accepted malformed WAV")?;
    Ok(error.to_string())
}

fn check(condition: bool, message: impl Into<String>) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

fn fmt_payload(
    rate: u32,
    channels: u16,
    tag: u16,
    bits: u16,
    byte_rate: u32,
    block_align: u16,
) -> Vec<u8> {
    let mut fmt = Vec::new();
    fmt.extend(tag.to_le_bytes());
    fmt.extend(channels.to_le_bytes());
    fmt.extend(rate.to_le_bytes());
    fmt.extend(byte_rate.to_le_bytes());
    fmt.extend(block_align.to_le_bytes());
    fmt.extend(bits.to_le_bytes());
    fmt
}

fn riff(chunks: &[(&[u8; 4], &[u8])]) -> Result<Vec<u8>> {
    let mut file = b"RIFF".to_vec();
    file.extend(0_u32.to_le_bytes());
    file.extend_from_slice(b"WAVE");
    for (id, payload) in chunks {
        file.extend_from_slice(*id);
        file.extend(u32::try_from(payload.len())?.to_le_bytes());
        file.extend_from_slice(payload);
        if !payload.len().is_multiple_of(2) {
            file.push(0);
        }
    }
    let size = u32::try_from(file.len() - 8)?;
    file.get_mut(4..8)
        .context("missing RIFF size")?
        .copy_from_slice(&size.to_le_bytes());
    Ok(file)
}

#[test]
fn known_delay_and_gain_are_recovered() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(chirp(0.5, 200.0, 4000.0, 0.5));
    let reference = wav(shifted(&simulated.samples, 37, 0.5));
    let analysis = analyze(&simulated, &reference)?;
    let lag = analysis.lag.context("missing lag")?;
    assert_eq!(lag.samples, 37, "wrong lag");
    assert!(
        (lag.correlation - 1.0).abs() < 1e-4,
        "correlation too low: {}",
        lag.correlation
    );
    assert!(
        lag.peak_ratio.is_none_or(|ratio| ratio > 1.1),
        "lag should be unambiguous: {:?}",
        lag.peak_ratio
    );
    let error = analysis.error.context("missing error")?;
    assert!(
        (error.gain - 0.5).abs() < 1e-4,
        "wrong gain: {}",
        error.gain
    );
    assert!(
        error.error_db.is_none_or(|db| db < -80.0),
        "residual too high: {:?}",
        error.error_db
    );
    assert!(
        analysis.guard.passed(),
        "guard should pass: {:?}",
        analysis.guard
    );
    Ok(())
}

#[test]
fn negative_lag_and_inversion_are_recovered() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(chirp(0.5, 200.0, 4000.0, 0.5));
    let inverted = wav(shifted(&simulated.samples, 37, -1.0));
    let analysis = analyze(&simulated, &inverted)?;
    let lag = analysis.lag.context("missing inverted lag")?;
    assert_eq!(lag.samples, 37, "wrong inverted lag");
    assert!(
        lag.correlation < -0.99,
        "inverted correlation: {}",
        lag.correlation
    );
    let error = analysis.error.context("missing inverted error")?;
    assert!(
        (error.gain + 1.0).abs() < 1e-3,
        "wrong inverted gain: {}",
        error.gain
    );
    assert!(
        analysis.guard.passed(),
        "inverted guard should pass: {:?}",
        analysis.guard
    );

    let advanced = wav(shifted(&simulated.samples, -37, 1.0));
    let analysis = analyze(&simulated, &advanced)?;
    let lag = analysis.lag.context("missing negative lag")?;
    assert_eq!(lag.samples, -37, "wrong negative lag");
    assert!(
        lag.correlation > 0.99,
        "negative lag correlation: {}",
        lag.correlation
    );
    assert!(
        analysis.guard.passed(),
        "negative lag guard should pass: {:?}",
        analysis.guard
    );
    Ok(())
}

#[test]
fn swapped_roles_reverse_lag_and_gain() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(chirp(0.5, 200.0, 4000.0, 0.5));
    let reference = wav(shifted(&simulated.samples, 37, 0.5));
    let forward = analyze(&simulated, &reference)?;
    let reverse = analyze(&reference, &simulated)?;
    let forward_lag = forward.lag.context("missing forward lag")?;
    let reverse_lag = reverse.lag.context("missing reverse lag")?;
    assert_eq!(forward_lag.samples, 37, "wrong forward lag");
    assert_eq!(reverse_lag.samples, -37, "wrong reverse lag");
    let forward_error = forward.error.context("missing forward error")?;
    let reverse_error = reverse.error.context("missing reverse error")?;
    assert!(
        (forward_error.gain - 0.5).abs() < 1e-4,
        "wrong forward gain: {}",
        forward_error.gain
    );
    assert!(
        (reverse_error.gain - 2.0).abs() < 1e-3,
        "wrong reverse gain: {}",
        reverse_error.gain
    );
    assert!(
        forward.guard.passed() && reverse.guard.passed(),
        "swapped guard should pass: {:?} / {:?}",
        forward.guard,
        reverse.guard
    );
    Ok(())
}

#[test]
fn minimum_duration_boundary_is_enforced() -> Result<(), Box<dyn std::error::Error>> {
    let samples = chirp(0.02, 200.0, 4000.0, 0.5);
    let accepted = analyze(&wav(samples.clone()), &wav(samples.clone()))?;
    assert!(
        accepted.guard.passed(),
        "20 ms chirp guard should pass: {:?}",
        accepted.guard
    );
    let mut short = samples;
    short.truncate(959);
    let error = analyze(&wav(short.clone()), &wav(short))
        .err()
        .context("accepted 19.98 ms clip")?;
    assert!(
        error.to_string().contains("too short"),
        "wrong error: {error}"
    );
    Ok(())
}

#[test]
fn minimum_overlap_rounds_up_to_one_quarter() -> Result<(), Box<dyn std::error::Error>> {
    let samples: Vec<f64> = (0..161).map(|index| f64::from(index % 7 - 3)).collect();
    let mut simulated = wav(samples.clone());
    simulated.rate = 8_000;
    let mut reference = wav(samples);
    reference.rate = 8_000;
    let analysis = analyze(&simulated, &reference)?;
    let lag = analysis.lag.context("missing lag")?;
    assert_eq!(lag.min_overlap, 41, "minimum overlap must round up");
    Ok(())
}

#[test]
fn dc_offset_is_reported_without_biasing_gain() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(chirp(0.5, 200.0, 4000.0, 0.5));
    let mut reference_samples = shifted(&simulated.samples, 0, 1.0);
    for sample in &mut reference_samples {
        *sample += 0.05;
    }
    let reference = wav(reference_samples);
    let analysis = analyze(&simulated, &reference)?;
    assert!(
        (analysis.reference.dc - 0.05).abs() < 1e-4,
        "wrong DC: {}",
        analysis.reference.dc
    );
    let error = analysis.error.context("missing error")?;
    assert!(
        (error.gain - 1.0).abs() < 1e-3,
        "DC biased gain: {}",
        error.gain
    );
    assert!(
        analysis
            .guard
            .warnings
            .iter()
            .any(|warning| warning.contains("DC offset")),
        "missing DC warning"
    );
    assert!(
        analysis.guard.failures.is_empty(),
        "unexpected guard failure: {:?}",
        analysis.guard.failures
    );
    Ok(())
}

#[test]
fn clipping_is_reported_as_a_warning() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(chirp(0.5, 200.0, 4000.0, 0.5));
    let mut reference = wav(shifted(&simulated.samples, 0, 1.0));
    reference.clipped = 12;
    let analysis = analyze(&simulated, &reference)?;
    assert!(
        analysis
            .guard
            .warnings
            .iter()
            .any(|warning| warning.contains("clipping")),
        "missing clipping warning"
    );
    assert_eq!(analysis.guard.status(), "WARN", "wrong guard status");
    Ok(())
}

#[test]
fn parsed_full_scale_pcm16_warns_on_clipping() -> Result<(), Box<dyn std::error::Error>> {
    let mut samples = noise(24_000)?;
    *samples.first_mut().context("empty noise")? = i32::from(i16::MAX);
    *samples.get_mut(1).context("short noise")? = i32::from(i16::MIN);
    let bytes = wav_bytes(48_000, SampleFormat::Pcm16, &samples);
    let simulated = Wav::parse(&bytes)?;
    let reference = Wav::parse(&bytes)?;
    assert!(simulated.clipped > 0, "fixture did not clip");
    let analysis = analyze(&simulated, &reference)?;
    assert!(
        analysis
            .guard
            .warnings
            .iter()
            .any(|warning| warning.contains("clipping")),
        "missing clipping warning"
    );
    assert_eq!(
        analysis.guard.status(),
        "WARN",
        "clipping should only warn: {:?}",
        analysis.guard
    );
    Ok(())
}

#[test]
fn silence_is_reported_without_lag_or_gain() -> Result<(), Box<dyn std::error::Error>> {
    let silent = wav(vec![0.0; 4800]);
    let active = wav(chirp(0.5, 200.0, 4000.0, 0.5));
    let analysis = analyze(&silent, &active)?;
    assert!(analysis.lag.is_none(), "silent input produced a lag");
    assert!(analysis.error.is_none(), "silent input produced gain");
    assert!(
        analysis
            .guard
            .failures
            .iter()
            .any(|failure| failure.contains("silent")),
        "missing silence failure"
    );
    assert_eq!(analysis.guard.status(), "FAIL", "wrong guard status");
    Ok(())
}

#[test]
fn quiet_correlated_pcm16_is_silent() -> Result<(), Box<dyn std::error::Error>> {
    let samples = sine(0.5, 1000.0, 1e-4);
    let simulated = wav_format(samples.clone(), SampleFormat::Pcm16);
    let reference = wav_format(samples, SampleFormat::Pcm16);
    let analysis = analyze(&simulated, &reference)?;
    assert!(analysis.lag.is_none(), "quiet PCM16 produced a lag");
    assert!(
        analysis
            .guard
            .failures
            .iter()
            .any(|failure| failure.contains("silent")),
        "missing quiet silence failure"
    );
    Ok(())
}

#[test]
fn quiet_raw_pcm32_native_output_is_measured() -> Result<(), Box<dyn std::error::Error>> {
    let amplitude = 25_691.0 / 2_147_483_648.0;
    let simulated = wav(chirp(0.5, 200.0, 4000.0, amplitude));
    let reference = wav(simulated.samples.clone());
    let analysis = analyze(&simulated, &reference)?;
    assert!(
        analysis.simulated.rms_dbfs.is_some_and(|db| db < -90.0),
        "expected quiet native output: {:?}",
        analysis.simulated.rms_dbfs
    );
    assert!(analysis.lag.is_some(), "quiet PCM32 produced no lag");
    assert!(
        analysis.guard.passed(),
        "quiet PCM32 guard should pass: {:?}",
        analysis.guard
    );
    Ok(())
}

#[test]
fn tiny_clips_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let tiny = wav(vec![0.5, -0.5, 0.0]);
    let error = analyze(&tiny, &tiny).err().context("accepted tiny clip")?;
    assert!(
        error.to_string().contains("too short"),
        "wrong error: {error}"
    );
    Ok(())
}

#[test]
fn periodic_tone_flags_ambiguous_lag() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(sine(0.5, 1000.0, 0.5));
    let reference = wav(shifted(&simulated.samples, 100, 1.0));
    let analysis = analyze(&simulated, &reference)?;
    let lag = analysis.lag.context("missing lag")?;
    assert!(
        lag.peak_ratio.is_some_and(|ratio| ratio < 1.1),
        "periodic tone should be ambiguous: {:?}",
        lag.peak_ratio
    );
    assert!(
        analysis
            .guard
            .failures
            .iter()
            .any(|failure| failure.contains("ambiguous")),
        "missing ambiguity failure"
    );
    Ok(())
}

#[test]
fn phase_lag_matches_delay_at_dominant_tone() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(sine(0.5, 1000.0, 0.5));
    let reference = wav(shifted(&simulated.samples, 10, 1.0));
    let analysis = analyze(&simulated, &reference)?;
    let spectrum = analysis.spectrum.context("missing spectrum")?;
    let phase = spectrum.phase_lag_deg.context("missing phase")?;
    let expected = 360.0 * 1000.0 * 10.0 / f64::from(RATE);
    assert!(
        (phase - expected).abs() < 5.0,
        "phase {phase} vs expected {expected}"
    );
    Ok(())
}

#[test]
fn gate_and_tone_latency_follow_known_delay() -> Result<(), Box<dyn std::error::Error>> {
    let simulated_samples = tone_burst(0.8, 0.2, 0.6, 1000.0, 0.5);
    let simulated = wav(simulated_samples.clone());
    let reference = wav(shifted(&simulated_samples, 480, 1.0));
    let analysis = analyze(&simulated, &reference)?;
    let open = analysis
        .gate
        .start_latency_ms
        .context("missing gate open latency")?;
    let close = analysis
        .gate
        .end_latency_ms
        .context("missing gate close latency")?;
    assert!((open - 10.0).abs() < 1.5, "gate open latency {open}");
    assert!((close - 10.0).abs() < 1.5, "gate close latency {close}");
    let on = analysis
        .tone
        .start_latency_ms
        .context("missing tone on latency")?;
    let off = analysis
        .tone
        .end_latency_ms
        .context("missing tone off latency")?;
    assert!((on - 10.0).abs() < 2.0, "tone on latency {on}");
    assert!((off - 10.0).abs() < 2.0, "tone off latency {off}");
    Ok(())
}

#[test]
fn filter_band_gain_is_quantified() -> Result<(), Box<dyn std::error::Error>> {
    let low = sine(0.5, 500.0, 0.3);
    let mid = sine(0.5, 2000.0, 0.3);
    let high = sine(0.5, 5000.0, 0.3);
    let simulated: Vec<f64> = low
        .iter()
        .zip(&mid)
        .zip(&high)
        .map(|((a, b), c)| a + b + c)
        .collect();
    let reference: Vec<f64> = low
        .iter()
        .zip(&mid)
        .zip(&high)
        .map(|((a, b), c)| a + b + 0.5 * c)
        .collect();
    let analysis = analyze(&wav(simulated), &wav(reference))?;
    let spectrum = analysis.spectrum.context("missing spectrum")?;
    let band = spectrum
        .bands
        .iter()
        .find(|band| (band.lo - 3000.0).abs() < 1e-9)
        .context("missing 3-6.4 kHz band")?;
    let gain = band.gain_db.context("missing band gain")?;
    assert!(
        (gain - (-6.02)).abs() < 0.5,
        "band gain {gain} dB vs -6.02 dB"
    );
    Ok(())
}

#[test]
fn bands_clip_to_nyquist_and_omit_empty_bands() -> Result<(), Box<dyn std::error::Error>> {
    let samples: Vec<f64> = (0..4000)
        .map(|index| {
            let t = count_f64(index) / 8000.0;
            0.5 * (std::f64::consts::TAU * 1000.0 * t).sin()
        })
        .collect();
    let mut simulated = wav(samples.clone());
    simulated.rate = 8_000;
    let mut reference = wav(samples);
    reference.rate = 8_000;
    let analysis = analyze(&simulated, &reference)?;
    let spectrum = analysis.spectrum.context("missing spectrum")?;
    let bands: Vec<(f64, f64)> = spectrum
        .bands
        .iter()
        .map(|band| (band.lo, band.hi))
        .collect();
    assert_eq!(
        bands,
        vec![
            (0.0, 300.0),
            (300.0, 1000.0),
            (1000.0, 3000.0),
            (3000.0, 4000.0)
        ],
        "wrong 8 kHz band table"
    );
    Ok(())
}

#[test]
fn sample_rate_mismatch_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let simulated = wav(vec![0.1; 100]);
    let mut reference = wav(vec![0.1; 100]);
    reference.rate = 44_100;
    let error = analyze(&simulated, &reference)
        .err()
        .context("accepted sample rate mismatch")?;
    assert!(
        error.to_string().contains("sample rate mismatch"),
        "wrong error: {error}"
    );
    Ok(())
}

fn wav_bytes(rate: u32, format: SampleFormat, samples: &[i32]) -> Vec<u8> {
    let bytes_per_sample = format.bytes();
    let payload_len = samples.len() * bytes_per_sample;
    let mut file = b"RIFF".to_vec();
    file.extend(
        u32::try_from(payload_len + 36)
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    file.extend_from_slice(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(rate.to_le_bytes());
    file.extend((rate * u32::try_from(bytes_per_sample).unwrap_or(0)).to_le_bytes());
    file.extend(u16::try_from(bytes_per_sample).unwrap_or(0).to_le_bytes());
    file.extend(
        match format {
            SampleFormat::Pcm16 => 16_u16,
            SampleFormat::Pcm32 => 32_u16,
        }
        .to_le_bytes(),
    );
    file.extend_from_slice(b"data");
    file.extend(u32::try_from(payload_len).unwrap_or(u32::MAX).to_le_bytes());
    for &sample in samples {
        match format {
            SampleFormat::Pcm16 => {
                file.extend(i16::try_from(sample).unwrap_or(0).to_le_bytes());
            }
            SampleFormat::Pcm32 => file.extend(sample.to_le_bytes()),
        }
    }
    file
}

#[test]
fn parses_pcm16_and_pcm32_mono_with_clipping_counts() -> Result<(), Box<dyn std::error::Error>> {
    let pcm16 = Wav::parse(&wav_bytes(48_000, SampleFormat::Pcm16, &[-32768, 0, 32767]))?;
    assert_eq!(pcm16.rate, 48_000, "wrong PCM16 rate");
    assert_eq!(pcm16.format, SampleFormat::Pcm16, "wrong PCM16 format");
    assert_eq!(pcm16.clipped, 2, "wrong PCM16 clipping count");
    assert_eq!(pcm16.samples.len(), 3, "wrong PCM16 sample count");
    assert!(
        (pcm16.mean()).abs() < 1e-4,
        "PCM16 mean should be near zero"
    );

    let pcm32 = Wav::parse(&wav_bytes(
        48_000,
        SampleFormat::Pcm32,
        &[i32::MIN, 0, i32::MAX],
    ))?;
    assert_eq!(pcm32.rate, 48_000, "wrong PCM32 rate");
    assert_eq!(pcm32.format, SampleFormat::Pcm32, "wrong PCM32 format");
    assert_eq!(pcm32.clipped, 2, "wrong PCM32 clipping count");
    assert_eq!(pcm32.samples.len(), 3, "wrong PCM32 sample count");
    Ok(())
}

#[test]
fn skips_unknown_chunks_and_odd_padding() -> Result<(), Box<dyn std::error::Error>> {
    let mut file = b"RIFF".to_vec();
    file.extend(0_u32.to_le_bytes());
    file.extend_from_slice(b"WAVEJUNK");
    file.extend(3_u32.to_le_bytes());
    file.extend_from_slice(b"abc\0");
    file.extend_from_slice(b"fmt ");
    file.extend(16_u32.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(48_000_u32.to_le_bytes());
    file.extend(96_000_u32.to_le_bytes());
    file.extend(2_u16.to_le_bytes());
    file.extend(16_u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend(4_u32.to_le_bytes());
    file.extend_from_slice(&[1_i16.to_le_bytes(), (-1_i16).to_le_bytes()].concat());
    let size = u32::try_from(file.len() - 8)?;
    file.get_mut(4..8)
        .context("missing RIFF size")?
        .copy_from_slice(&size.to_le_bytes());
    let wav = Wav::parse(&file)?;
    assert_eq!(wav.samples.len(), 2, "wrong sample count");
    Ok(())
}

#[test]
fn rejects_malformed_containers() -> Result<(), Box<dyn std::error::Error>> {
    let valid = wav_bytes(48_000, SampleFormat::Pcm16, &[0, 1, -1]);
    let mut wrong_size = valid.clone();
    wrong_size
        .get_mut(4..8)
        .context("missing RIFF size")?
        .copy_from_slice(&0_u32.to_le_bytes());
    let mut wrong_magic = valid.clone();
    wrong_magic
        .get_mut(..4)
        .context("missing RIFF magic")?
        .copy_from_slice(b"RIFX");
    let mut truncated_payload = valid;
    let _removed = truncated_payload.pop();
    let truncated_size = u32::try_from(truncated_payload.len() - 8)?;
    truncated_payload
        .get_mut(4..8)
        .context("missing RIFF size")?
        .copy_from_slice(&truncated_size.to_le_bytes());
    let mut odd_sample = wav_bytes(48_000, SampleFormat::Pcm16, &[0, 1]);
    odd_sample
        .get_mut(40..44)
        .context("missing data length")?
        .copy_from_slice(&3_u32.to_le_bytes());
    let mut truncated_chunk = b"RIFF".to_vec();
    truncated_chunk.extend(8_u32.to_le_bytes());
    truncated_chunk.extend_from_slice(b"WAVEJUNK");
    let mut missing_padding = b"RIFF".to_vec();
    missing_padding.extend(15_u32.to_le_bytes());
    missing_padding.extend_from_slice(b"WAVEJUNK");
    missing_padding.extend(3_u32.to_le_bytes());
    missing_padding.extend_from_slice(b"abc");
    let empty = wav_bytes(48_000, SampleFormat::Pcm16, &[]);
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("empty", Vec::new(), "missing WAV header"),
        ("short header", b"RIFF".to_vec(), "missing WAV header"),
        ("wrong RIFF size", wrong_size, "expected complete RIFF/WAVE"),
        ("wrong magic", wrong_magic, "expected complete RIFF/WAVE"),
        ("truncated chunk", truncated_chunk, "truncated WAV chunk"),
        (
            "truncated payload",
            truncated_payload,
            "truncated WAV payload",
        ),
        ("missing padding", missing_padding, "missing WAV padding"),
        (
            "empty audio",
            empty,
            "empty WAV audio (need at least one sample)",
        ),
        ("odd sample", odd_sample, "truncated WAV sample"),
    ];
    for (name, bytes, expected) in cases {
        let error = parse_error(&bytes)?;
        check(
            error == expected,
            format!("{name}: expected {expected:?}, got {error:?}"),
        )?;
    }
    Ok(())
}

#[test]
fn rejects_missing_duplicate_and_extended_chunks() -> Result<(), Box<dyn std::error::Error>> {
    let fmt = fmt_payload(48_000, 1, 1, 16, 96_000, 2);
    let pcm = [0_i16.to_le_bytes(), 1_i16.to_le_bytes()].concat();
    let mut short_fmt = fmt.clone();
    short_fmt.truncate(14);
    let mut extended_fmt = fmt.clone();
    extended_fmt.extend([0, 0]);
    let mut bad_extension = fmt.clone();
    bad_extension.extend([1, 0]);
    let mut long_extension = fmt.clone();
    long_extension.extend([0, 0, 0, 0]);
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "duplicate format",
            riff(&[(b"fmt ", &fmt), (b"fmt ", &fmt), (b"data", &pcm)])?,
            "duplicate WAV format",
        ),
        (
            "duplicate audio",
            riff(&[(b"fmt ", &fmt), (b"data", &pcm), (b"data", &pcm)])?,
            "duplicate WAV audio",
        ),
        (
            "missing format",
            riff(&[(b"data", &pcm)])?,
            "missing WAV format",
        ),
        (
            "missing audio",
            riff(&[(b"fmt ", &fmt)])?,
            "missing WAV audio",
        ),
        (
            "short format",
            riff(&[(b"fmt ", &short_fmt), (b"data", &pcm)])?,
            "short WAV format",
        ),
        (
            "bad format extension",
            riff(&[(b"fmt ", &bad_extension), (b"data", &pcm)])?,
            "unsupported WAV format extension",
        ),
        (
            "long format extension",
            riff(&[(b"fmt ", &long_extension), (b"data", &pcm)])?,
            "unsupported WAV format extension",
        ),
    ];
    for (name, bytes, expected) in cases {
        let error = parse_error(&bytes)?;
        check(
            error == expected,
            format!("{name}: expected {expected:?}, got {error:?}"),
        )?;
    }
    let extended = riff(&[(b"fmt ", &extended_fmt), (b"data", &pcm)])?;
    let parsed = Wav::parse(&extended)?;
    assert_eq!(parsed.samples.len(), 2, "18-byte fmt extension rejected");
    Ok(())
}

#[test]
fn rejects_unsupported_formats() -> Result<(), Box<dyn std::error::Error>> {
    let valid = wav_bytes(48_000, SampleFormat::Pcm16, &[0, 1, -1]);
    let mut stereo = valid.clone();
    stereo
        .get_mut(22..24)
        .context("missing channels")?
        .copy_from_slice(&2_u16.to_le_bytes());
    let mut float = valid.clone();
    float
        .get_mut(20..22)
        .context("missing format tag")?
        .copy_from_slice(&3_u16.to_le_bytes());
    let mut wide = valid.clone();
    wide.get_mut(34..36)
        .context("missing sample width")?
        .copy_from_slice(&24_u16.to_le_bytes());
    let high_rate = wav_bytes(96_000, SampleFormat::Pcm16, &[0, 1]);
    let mut wrong_block_align = valid.clone();
    wrong_block_align
        .get_mut(32..34)
        .context("missing block align")?
        .copy_from_slice(&4_u16.to_le_bytes());
    let mut wrong_byte_rate = valid;
    wrong_byte_rate
        .get_mut(28..32)
        .context("missing byte rate")?
        .copy_from_slice(&96_001_u32.to_le_bytes());
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("unsupported width", wide, "unsupported WAV sample width"),
        ("float tag", float, "expected integer PCM WAV"),
        ("stereo", stereo, "expected mono WAV"),
        (
            "high rate",
            high_rate,
            "unsupported WAV sample rate 96000 Hz",
        ),
        (
            "wrong block align",
            wrong_block_align,
            "wrong WAV block alignment",
        ),
        ("wrong byte rate", wrong_byte_rate, "wrong WAV byte rate"),
    ];
    for (name, bytes, expected) in cases {
        let error = parse_error(&bytes)?;
        check(
            error == expected,
            format!("{name}: expected {expected:?}, got {error:?}"),
        )?;
    }
    Ok(())
}

#[test]
fn rejects_oversized_wav() -> Result<(), Box<dyn std::error::Error>> {
    let oversized = vec![0_u8; usize::try_from(MAX_WAV_BYTES)? + 1];
    let error = Wav::parse(&oversized)
        .err()
        .context("accepted oversized WAV")?;
    assert!(error.to_string().contains("16 MiB"), "wrong error: {error}");
    Ok(())
}

#[test]
fn read_rejects_non_regular_and_oversized_files() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("read")?;
    let directory_error = Wav::read(&dir.0).err().context("accepted directory")?;
    let message = format!("{directory_error:#}");
    check(message.contains("not a regular file"), &message)?;
    check(
        message.contains(dir.0.display().to_string().as_str()),
        format!("missing path: {message}"),
    )?;

    let oversized = dir.path("oversized.wav");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&oversized)?;
    file.set_len(MAX_WAV_BYTES + 1)?;
    drop(file);
    let error = Wav::read(&oversized)
        .err()
        .context("accepted oversized WAV")?;
    let message = format!("{error:#}");
    check(message.contains("16 MiB"), &message)?;
    check(message.contains("oversized.wav"), &message)?;

    let limit_plus_one = dir.path("limit-plus-one.wav");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&limit_plus_one)?;
    file.set_len(MAX_WAV_BYTES + 1)?;
    drop(file);
    let mut file = File::open(&limit_plus_one)?;
    let error = wav::read_bounded(&mut file)
        .err()
        .context("accepted limit+1 WAV")?;
    check(error.to_string().contains("16 MiB"), error.to_string())?;

    let missing = dir.path("missing.wav");
    let error = Wav::read(&missing).err().context("accepted missing WAV")?;
    let message = format!("{error:#}");
    check(message.contains("read "), &message)?;
    check(message.contains("missing.wav"), &message)?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn read_rejects_fifo_without_blocking() -> Result<(), Box<dyn std::error::Error>> {
    use std::{sync::mpsc, time::Duration};
    let dir = TempDir::new("fifo")?;
    let fifo = dir.path("fifo.wav");
    let status = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    check(status.success(), format!("mkfifo failed: {status}"))?;
    let (sender, receiver) = mpsc::channel();
    let path = fifo;
    let handle = std::thread::spawn(move || {
        let result = Wav::read(&path)
            .map(|wav| wav.samples.len())
            .map_err(|error| format!("{error:#}"));
        drop(sender.send(result));
    });
    let result = receiver
        .recv_timeout(Duration::from_secs(2))
        .context("FIFO read blocked")?;
    let error = result.err().context("accepted FIFO")?;
    check(error.contains("not a regular file"), &error)?;
    check(error.contains("fifo.wav"), &error)?;
    handle.join().map_err(|_| "FIFO reader thread panicked")?;
    Ok(())
}

#[test]
fn report_renders_and_reads_wav_file() -> Result<(), Box<dyn std::error::Error>> {
    let samples: Vec<i32> = (0..1000)
        .map(|index| if index % 2 == 0 { 1000 } else { -1000 })
        .collect();
    let bytes = wav_bytes(48_000, SampleFormat::Pcm16, &samples);
    let dir = TempDir::new("report")?;
    let path = dir.path("input.wav");
    write_new(&path, &bytes)?;
    let simulated = Wav::read(&path)?;
    let analysis = analyze(&simulated, &simulated)?;
    let report = analysis.render()?;
    assert!(report.contains("Receive calibration"), "missing heading");
    assert!(report.contains("Guard:"), "missing guard");
    let path_text = path.display().to_string();
    check(!report.contains(path_text.as_str()), "report leaked path")?;
    check(report == analysis.render()?, "report is not deterministic")?;
    Ok(())
}

#[test]
fn cli_help_requires_sole_argument() -> Result<(), Box<dyn std::error::Error>> {
    for flag in ["--help", "-h"] {
        let (code, output) = run_cli(&[OsString::from(flag)])?;
        check(code == ExitCode::SUCCESS, format!("{flag} status"))?;
        check(
            output.contains("Usage: receive_calibration"),
            format!("missing usage: {output}"),
        )?;
        check(
            output.contains("Exit status: 0 guard pass"),
            format!("missing exit status: {output}"),
        )?;
    }
    let dir = TempDir::new("help-path")?;
    let bytes = wav_bytes(48_000, SampleFormat::Pcm16, &[0, 1, -1, 2]);
    let reference = dir.path("reference.wav");
    write_new(&reference, &bytes)?;
    let mut output = Vec::new();
    let error = cli::run(
        &[
            OsString::from("--help"),
            OsString::from(reference.as_os_str()),
        ],
        &mut output,
    )
    .err()
    .context("accepted missing --help path")?;
    let message = format!("{error:#}");
    check(message.contains("read --help"), &message)?;
    Ok(())
}

#[test]
fn cli_reports_argument_and_input_errors_with_paths() -> Result<(), Box<dyn std::error::Error>> {
    for args in [
        Vec::new(),
        vec![OsString::from("one.wav")],
        vec![OsString::from("a"); 3],
    ] {
        let error = cli_error(&args)?;
        check(error.contains("expected two WAV paths"), &error)?;
    }
    let dir = TempDir::new("cli-errors")?;
    let missing = dir.path("missing.wav");
    let error = cli_error(&paths_args(&[&missing, &missing]))?;
    check(error.contains("read "), &error)?;
    check(error.contains("missing.wav"), &error)?;
    check(error.contains("cannot read WAV metadata"), &error)?;

    let valid = dir.path("valid.wav");
    let samples = noise(1000)?;
    write_new(&valid, &wav_bytes(48_000, SampleFormat::Pcm16, &samples))?;
    let other_missing = dir.path("other-missing.wav");
    let error = cli_error(&paths_args(&[&valid, &other_missing]))?;
    check(error.contains("other-missing.wav"), &error)?;
    Ok(())
}

#[test]
fn cli_exit_status_and_path_free_report() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new("cli-status")?;
    let samples = noise(24_000)?;
    let bytes = wav_bytes(48_000, SampleFormat::Pcm16, &samples);
    let simulated = dir.path("simulated.wav");
    let reference = dir.path("reference.wav");
    write_new(&simulated, &bytes)?;
    write_new(&reference, &bytes)?;
    let args = paths_args(&[&simulated, &reference]);
    let (code, report) = run_cli(&args)?;
    check(code == ExitCode::SUCCESS, format!("pass status: {report}"))?;
    check(
        report.contains("Guard: PASS"),
        format!("missing PASS: {report}"),
    )?;
    check(!report.contains("simulated.wav"), "report leaked path")?;
    check(
        !report.contains(dir.0.display().to_string().as_str()),
        "report leaked directory",
    )?;
    let (_, repeated) = run_cli(&args)?;
    check(report == repeated, "report changed between runs")?;

    let mut clipped_samples = samples;
    *clipped_samples.first_mut().context("empty samples")? = i32::from(i16::MAX);
    *clipped_samples.get_mut(1).context("short samples")? = i32::from(i16::MIN);
    let clipped = dir.path("clipped.wav");
    write_new(
        &clipped,
        &wav_bytes(48_000, SampleFormat::Pcm16, &clipped_samples),
    )?;
    let (code, report) = run_cli(&paths_args(&[&clipped, &clipped]))?;
    check(
        code == ExitCode::from(2),
        format!("warning status: {report}"),
    )?;
    check(
        report.contains("Guard: WARN"),
        format!("missing WARN: {report}"),
    )?;
    check(report.contains("clipping"), "missing clipping warning")?;

    let silent = dir.path("silent.wav");
    write_new(
        &silent,
        &wav_bytes(48_000, SampleFormat::Pcm16, &vec![0; 24_000]),
    )?;
    let (code, report) = run_cli(&paths_args(&[&silent, &reference]))?;
    check(
        code == ExitCode::from(2),
        format!("failure status: {report}"),
    )?;
    check(
        report.contains("Guard: FAIL"),
        format!("missing FAIL: {report}"),
    )?;
    Ok(())
}

#[expect(
    clippy::cast_precision_loss,
    reason = "test signals are bounded by the synthetic durations"
)]
const fn count_f64(count: usize) -> f64 {
    count as f64
}
