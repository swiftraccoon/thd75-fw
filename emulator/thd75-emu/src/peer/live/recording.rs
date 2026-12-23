// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Menu 301 recording through the live V1.03 ARM and DSP.

use std::f64::consts::TAU;
use std::{env, path::PathBuf};

use anyhow::{Context as _, Result, ensure};

use crate::reception::native::Band;
use crate::{DspMode, Images, Key, Radio, dsp};

const RECORDING_RATE: u32 = 16_000;
const RECORDING_FOLDER: &str = "/KENWOOD/TH-D75/REC";

pub(super) fn start_recording(radio: &mut Radio) -> Result<()> {
    radio.select_menu("301")?;
    for key in [Key::Enter, Key::Down, Key::Enter, Key::Menu] {
        radio.press(key)?;
    }
    Ok(())
}

pub(super) fn stop_recording(radio: &mut Radio) -> Result<()> {
    radio.select_menu("301")?;
    for key in [Key::Enter, Key::Up, Key::Enter, Key::Menu] {
        radio.press(key)?;
    }
    Ok(())
}

fn select_band(radio: &mut Radio, band: Band) -> Result<()> {
    radio.select_menu("302")?;
    let keys: &[Key] = match band {
        Band::A => &[Key::Enter, Key::Enter, Key::Menu],
        Band::B => &[Key::Enter, Key::Down, Key::Enter, Key::Menu],
    };
    for &key in keys {
        radio.press(key)?;
    }
    Ok(())
}

fn record(radio: &mut Radio, band: Band) -> Result<Vec<u8>> {
    select_band(radio, band)?;
    start_recording(radio)?;
    radio.advance(210)?;
    ensure!(
        radio.dsp_memory(0x1183_391c, 1)? == 1,
        "{} recording did not start",
        band.name()
    );
    stop_recording(radio)?;
    ensure!(
        radio.dsp_memory(0x1183_391c, 1)? == 3,
        "{} recording did not stop",
        band.name()
    );
    recording_wav(radio)
}

pub(super) fn recording_wav(radio: &Radio) -> Result<Vec<u8>> {
    let entries = radio.sd_entries(RECORDING_FOLDER)?;
    let entry = entries
        .iter()
        .find(|entry| !entry.directory)
        .context("missing recording file")?;
    radio.sd_read(&format!("{RECORDING_FOLDER}/{}", entry.name))
}

pub(super) fn tone_samples(hz: f64) -> Vec<i16> {
    (0..dsp::Block::PCM_RATE)
        .map(|i| {
            let phase = TAU * hz * f64::from(i) / f64::from(dsp::Block::PCM_RATE);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a 12,000 amplitude test tone fits signed PCM16"
            )]
            let sample = (12_000.0 * phase.sin()).round() as i16;
            sample
        })
        .collect()
}

fn tone_power(samples: &[[u8; 2]], hz: f64) -> Result<f64> {
    let count = f64::from(u32::try_from(samples.len())?);
    let (mut re, mut im) = (0.0, 0.0);
    for (index, &sample) in samples.iter().enumerate() {
        let i = f64::from(u32::try_from(index)?);
        let angle = TAU * hz * i / f64::from(RECORDING_RATE);
        let value = f64::from(i16::from_le_bytes(sample));
        re = f64::mul_add(value, angle.cos(), re);
        im = f64::mul_add(value, angle.sin(), im);
    }
    Ok(f64::mul_add(im, im, re * re) / (count * count))
}

fn le_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let field = bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.first_chunk::<4>())
        .copied()
        .context("short WAV header field")?;
    Ok(u32::from_le_bytes(field))
}

fn has_bytes(bytes: &[u8], offset: usize, expected: &[u8]) -> bool {
    bytes.get(offset..offset + expected.len()) == Some(expected)
}

pub(super) fn wav_payload(wav: &[u8]) -> Result<&[u8]> {
    let (header, payload) = wav
        .split_first_chunk::<44>()
        .context("short recording WAV")?;
    ensure!(
        has_bytes(header, 0, b"RIFF")
            && has_bytes(header, 8, b"WAVE")
            && has_bytes(header, 12, b"fmt ")
            && le_u32(header, 4)? == u32::try_from(wav.len() - 8)?,
        "unexpected recording WAV container"
    );
    ensure!(
        le_u32(header, 16)? == 16
            && has_bytes(header, 20, &[1, 0])
            && has_bytes(header, 22, &[1, 0])
            && le_u32(header, 24)? == RECORDING_RATE
            && le_u32(header, 28)? == RECORDING_RATE * 2
            && has_bytes(header, 32, &[2, 0])
            && has_bytes(header, 34, &[16, 0])
            && has_bytes(header, 36, b"data")
            && le_u32(header, 40)? == u32::try_from(payload.len())?,
        "unexpected recording WAV format"
    );
    Ok(payload)
}

fn assert_tone_half(
    half: &[u8],
    index: usize,
    expected_hz: f64,
    other_hz: f64,
    band: Band,
) -> Result<()> {
    let samples = half.as_chunks::<2>().0;
    let expected_samples = usize::try_from(dsp::RECORDING_BUFFER_BYTES)? / 2;
    ensure!(
        samples.len() == expected_samples,
        "{} half {index} has {} samples, expected {expected_samples}",
        band.name(),
        samples.len()
    );
    let expected = tone_power(samples, expected_hz)?;
    let other = tone_power(samples, other_hz)?;
    ensure!(
        expected > other * 1000.0,
        "{} half {index} did not capture {expected_hz} Hz: {expected} vs {other}",
        band.name()
    );
    Ok(())
}

fn assert_tone_halves(payload: &[u8], expected_hz: f64, other_hz: f64, band: Band) -> Result<()> {
    let buffer_bytes = usize::try_from(dsp::RECORDING_BUFFER_BYTES)?;
    let (first, second) = payload
        .split_at_checked(buffer_bytes)
        .context("short recording payload")?;
    assert_tone_half(first, 0, expected_hz, other_hz, band)?;
    assert_tone_half(second, 1, expected_hz, other_hz, band)
}

fn assert_silent_half(half: &[u8], index: usize, band: Band) -> Result<()> {
    let samples = half.as_chunks::<2>().0;
    let expected_samples = usize::try_from(dsp::RECORDING_BUFFER_BYTES)? / 2;
    ensure!(
        samples.len() == expected_samples,
        "{} half {index} has {} samples, expected {expected_samples}",
        band.name(),
        samples.len()
    );
    ensure!(
        samples.iter().all(|&sample| sample == [0, 0]),
        "{} half {index} was not silent",
        band.name()
    );
    Ok(())
}

fn assert_silent_halves(payload: &[u8], band: Band) -> Result<()> {
    let buffer_bytes = usize::try_from(dsp::RECORDING_BUFFER_BYTES)?;
    let (first, second) = payload
        .split_at_checked(buffer_bytes)
        .context("short recording payload")?;
    assert_silent_half(first, 0, band)?;
    assert_silent_half(second, 1, band)
}

fn assert_arm_halves(radio: &Radio, payload: &[u8], band: Band) -> Result<()> {
    let buffer_bytes = usize::try_from(dsp::RECORDING_BUFFER_BYTES)?;
    let (first, second) = payload
        .split_at_checked(buffer_bytes)
        .context("short recording payload")?;
    let arm0 = radio
        .cpu
        .mem_read_as_vec(u64::from(dsp::RECORDING_DDR), buffer_bytes)?;
    let arm1 = radio.cpu.mem_read_as_vec(
        u64::from(dsp::RECORDING_DDR + dsp::RECORDING_BUFFER_BYTES),
        buffer_bytes,
    )?;
    ensure!(
        first == arm0.as_slice(),
        "{} first recording half did not match ARM buffer 0",
        band.name()
    );
    ensure!(
        second == arm1.as_slice(),
        "{} second recording half did not match ARM buffer 1",
        band.name()
    );
    Ok(())
}

fn check_payload_len(payload: &[u8], band: Band) -> Result<()> {
    ensure!(
        payload.len() == usize::try_from(dsp::RECORDING_BYTES)?,
        "{} expected two recording buffers, got {} bytes",
        band.name(),
        payload.len()
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn recording_band_select_captures_the_selected_channel() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let [tone_a, tone_b] = [tone_samples(700.0), tone_samples(1200.0)];
    for (band, expected_hz, other_hz) in [(Band::A, 700.0, 1200.0), (Band::B, 1200.0, 700.0)] {
        let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
        radio.set_signal(144_000_000, 128)?;
        radio.set_signal(430_000_000, 128)?;
        radio.set_dsp_audio(144_000_000, &tone_a)?;
        radio.set_dsp_audio(430_000_000, &tone_b)?;
        let wav = record(&mut radio, band)?;
        let payload = wav_payload(&wav)?;
        check_payload_len(payload, band)?;
        assert_tone_halves(payload, expected_hz, other_hz, band)?;
        assert_arm_halves(&radio, payload, band)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn recording_silence_writes_zero_halves_matching_arm() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    for band in [Band::A, Band::B] {
        let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
        radio.set_signal(144_000_000, 128)?;
        radio.set_signal(430_000_000, 128)?;
        let wav = record(&mut radio, band)?;
        let payload = wav_payload(&wav)?;
        check_payload_len(payload, band)?;
        assert_silent_halves(payload, band)?;
        assert_arm_halves(&radio, payload, band)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn recording_exports_only_complete_buffers() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    for (ticks, expected_buffers) in [(50_u16, 0_usize), (150, 1), (250, 2)] {
        let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
        radio.set_signal(144_000_000, 128)?;
        radio.set_dsp_audio(144_000_000, &tone_samples(700.0))?;
        start_recording(&mut radio)?;
        radio.advance(ticks)?;
        stop_recording(&mut radio)?;
        radio.advance(250)?;
        let entries = radio.sd_entries(RECORDING_FOLDER)?;
        let files: Vec<_> = entries.iter().filter(|entry| !entry.directory).collect();
        if expected_buffers == 0 {
            assert!(
                files.is_empty(),
                "expected no complete recording for {ticks} ticks, got {}",
                files.len()
            );
        } else {
            assert_eq!(files.len(), 1, "expected one recording for {ticks} ticks");
            let wav = recording_wav(&radio)?;
            let payload = wav_payload(&wav)?;
            assert_eq!(
                payload.len(),
                expected_buffers * usize::try_from(dsp::RECORDING_BUFFER_BYTES)?,
                "unexpected recording payload for {ticks} ticks"
            );
        }
    }
    Ok(())
}
