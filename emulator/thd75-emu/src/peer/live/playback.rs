// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Menu 300 playback through the live V1.03 ARM and DSP.

use std::f64::consts::TAU;
use std::{env, path::PathBuf};

use anyhow::{Context as _, Result, ensure};

use super::recording::{recording_wav, start_recording, stop_recording, tone_samples, wav_payload};
use crate::{DspMode, Images, Key, Radio, dsp};

const PLAYBACK_FLAG: u32 = 0x1183_3760;
const PLAYBACK_DESCRIPTOR: u32 = 0x1183_392c;
const TICKS_PER_SECOND: u16 = 100;
const CAPTURE_CHUNK_TICKS: u16 = 25;

fn record(radio: &mut Radio, clip: &[i16], ticks: u16) -> Result<()> {
    radio.set_signal(144_000_000, 128)?;
    radio.set_dsp_audio(144_000_000, clip)?;
    start_recording(radio)?;
    radio.advance(ticks)?;
    stop_recording(radio)?;
    radio.advance(250)?;
    Ok(())
}

fn start_playback(radio: &mut Radio) -> Result<()> {
    radio.select_menu("300")?;
    radio.press(Key::Enter)?;
    radio.press(Key::Enter)?;
    Ok(())
}

fn flush_audio(radio: &mut Radio) -> Result<()> {
    radio.set_dsp_audio(
        144_000_000,
        &vec![0; usize::try_from(dsp::Block::PCM_RATE)?],
    )?;
    radio.advance(100)?;
    drop(radio.drain_dsp_audio());
    Ok(())
}

fn capture_audio(radio: &mut Radio, ticks: u16) -> Result<Vec<i32>> {
    ensure!(ticks > 0, "expected nonzero capture duration");
    let mut samples = Vec::new();
    let mut remaining = ticks;
    while remaining > 0 {
        let step = remaining.min(CAPTURE_CHUNK_TICKS);
        radio.advance(step)?;
        samples.extend(radio.drain_dsp_audio());
        remaining -= step;
    }
    Ok(samples)
}

fn tone_power(samples: &[i32], hz: f64) -> Result<f64> {
    ensure!(!samples.is_empty(), "empty playback window");
    let rate = f64::from(dsp::Block::PCM_RATE);
    let count = f64::from(u32::try_from(samples.len())?);
    let (mut re, mut im) = (0.0, 0.0);
    for (index, &sample) in samples.iter().enumerate() {
        let i = f64::from(u32::try_from(index)?);
        let angle = TAU * hz * i / rate;
        let value = f64::from(sample);
        re = f64::mul_add(value, angle.cos(), re);
        im = f64::mul_add(value, angle.sin(), im);
    }
    Ok(f64::mul_add(im, im, re * re) / (count * count))
}

fn peak(samples: &[i32]) -> i32 {
    samples
        .iter()
        .map(|&sample| sample.saturating_abs())
        .max()
        .unwrap_or(0)
}

fn rms(samples: &[i32]) -> Result<f64> {
    ensure!(!samples.is_empty(), "empty playback window");
    let count = f64::from(u32::try_from(samples.len())?);
    let sum = samples.iter().try_fold(0.0, |sum, &sample| {
        let value = f64::from(sample);
        Ok::<f64, anyhow::Error>(f64::mul_add(value, value, sum))
    })?;
    Ok((sum / count).sqrt())
}

fn assert_tone(samples: &[i32], expected_hz: f64, others: &[f64]) -> Result<()> {
    let expected = tone_power(samples, expected_hz)?;
    for &other_hz in others {
        let other = tone_power(samples, other_hz)?;
        ensure!(
            expected > other * 100.0,
            "playback did not capture {expected_hz} Hz: {expected} vs {other_hz} Hz {other}"
        );
    }
    Ok(())
}

fn assert_dominant_tone(samples: &[i32], tones: &[f64]) -> Result<f64> {
    let mut powers = Vec::with_capacity(tones.len());
    for &hz in tones {
        powers.push((hz, tone_power(samples, hz)?));
    }
    powers.sort_by(|left, right| right.1.total_cmp(&left.1));
    let (hz, power) = powers.first().copied().context("missing playback tones")?;
    let next = powers.get(1).map_or(0.0, |&(_, value)| value);
    ensure!(
        power > 0.0 && power > next * 10.0,
        "playback had no dominant tone: {powers:?}"
    );
    Ok(hz)
}

fn max_tone_power(samples: &[i32], tones: &[f64]) -> Result<f64> {
    tones
        .iter()
        .try_fold(0.0_f64, |max, &hz| Ok(max.max(tone_power(samples, hz)?)))
}

fn assert_silent(samples: &[i32], label: &str) -> Result<()> {
    ensure!(!samples.is_empty(), "{label} playback window was empty");
    let peak = peak(samples);
    ensure!(peak == 0, "{label} playback was not silent: peak {peak}");
    Ok(())
}

fn assert_quiet(samples: &[i32], tones: &[f64], label: &str) -> Result<()> {
    ensure!(
        (9_600..=24_000).contains(&samples.len()),
        "{label} playback window had {} samples",
        samples.len()
    );
    let peak = peak(samples);
    let rms = rms(samples)?;
    // The guest start and stop transitions leave at most 4 LSB peak and
    // 0.32 RMS in the 0.2 s first-buffer window. Keep a clear margin
    // while rejecting any audible tone.
    ensure!(
        peak <= 8 && rms <= 1.0,
        "{label} playback was not quiet: peak {peak} rms {rms}"
    );
    let power = max_tone_power(samples, tones)?;
    ensure!(power < 1.0, "{label} playback contained tone power {power}");
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn playback_menu300_natural_end_plays_distinct_tones_and_silence()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut outputs = Vec::new();
    for (hz, other, silent) in [
        (700.0, 1200.0, false),
        (1200.0, 700.0, false),
        (0.0, 0.0, true),
    ] {
        let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
        let clip = if silent {
            vec![0; 2 * usize::try_from(dsp::Block::PCM_RATE)?]
        } else {
            let mut clip = tone_samples(hz);
            clip.extend(tone_samples(hz));
            clip
        };
        record(&mut radio, &clip, 210)?;
        flush_audio(&mut radio)?;
        start_playback(&mut radio)?;
        radio.advance(210)?;
        let output = radio.drain_dsp_audio();
        assert!(!output.is_empty(), "no playback output for {hz} Hz");
        if silent {
            assert_silent(&output, "silent")?;
        } else {
            assert_tone(&output, hz, &[other])?;
        }
        assert_eq!(
            radio.dsp_memory(PLAYBACK_FLAG, 1)?,
            0,
            "playback flag still set for {hz} Hz"
        );
        assert_eq!(
            radio.dsp_memory(PLAYBACK_DESCRIPTOR, 4)?,
            u64::from(dsp::PLAYBACK),
            "playback descriptor did not reset for {hz} Hz"
        );
        radio.press(Key::Enter)?;
        radio.advance(1)?;
        assert_eq!(
            radio.dsp_memory(PLAYBACK_FLAG, 1)?,
            1,
            "natural end replay did not start for {hz} Hz"
        );
        outputs.push(output);
    }
    let first = outputs.first().context("missing first playback output")?;
    let second = outputs.get(1).context("missing second playback output")?;
    let third = outputs.get(2).context("missing third playback output")?;
    assert!(
        first != second && second != third && first != third,
        "playback outputs were not distinct"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn playback_menu300_distinct_seconds_and_final_sync() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
    let tones = [700.0, 1000.0, 1300.0, 1600.0];
    let mut clip = Vec::new();
    for hz in tones {
        clip.extend(tone_samples(hz));
    }
    record(&mut radio, &clip, 410)?;
    let wav = recording_wav(&radio)?;
    let payload = wav_payload(&wav)?;
    assert_eq!(
        payload.len(),
        4 * usize::try_from(dsp::PLAYBACK_BUFFER_BYTES)?,
        "expected four playback buffers"
    );
    flush_audio(&mut radio)?;
    start_playback(&mut radio)?;
    let samples_per_second = usize::try_from(dsp::Block::PCM_RATE)?;
    let max_samples = samples_per_second + 24;
    for (index, &hz) in tones.iter().enumerate() {
        let output = capture_audio(&mut radio, TICKS_PER_SECOND)?;
        assert!(
            (samples_per_second..=max_samples).contains(&output.len()),
            "playback second {index} length {}",
            output.len()
        );
        if index == 0 {
            // The first 25 ticks contain the playback start transition.
            // Measured peak 4 LSB and RMS 0.288 with 106 nonzero samples.
            let setup = output.get(..12_000).context("short first playback setup")?;
            assert_quiet(setup, &tones, "first playback setup")?;
            let quiet = output
                .get(12_000..)
                .context("short first playback second")?;
            assert!(
                (36_000..=36_024).contains(&quiet.len()),
                "first playback quiet window length {}",
                quiet.len()
            );
            assert_silent(quiet, "first playback quiet window")?;
        } else {
            let others: Vec<f64> = tones
                .iter()
                .enumerate()
                .filter(|&(other_index, _)| other_index != index)
                .map(|(_, &other)| other)
                .collect();
            assert_tone(&output, hz, &others)?;
        }
    }
    assert_eq!(
        radio.dsp_memory(PLAYBACK_FLAG, 1)?,
        0,
        "natural end left the playback flag set"
    );
    assert_eq!(
        radio.dsp_memory(PLAYBACK_DESCRIPTOR, 4)?,
        u64::from(dsp::PLAYBACK),
        "natural end did not reset the playback descriptor"
    );
    // The WAV payload starts at file offset 0x2c. The ARM's first read
    // starts at file offset 0x24 and includes the 8-byte "data" chunk
    // header, so the fourth payload chunk starts at
    // 3 * PLAYBACK_BUFFER_BYTES - 8.
    let buffer_bytes = usize::try_from(dsp::PLAYBACK_BUFFER_BYTES)?;
    let final_chunk = 3 * buffer_bytes - 8;
    let last_frame = final_chunk + buffer_bytes - 16;
    let second_ddr = dsp::PLAYBACK + dsp::PLAYBACK_BUFFER_BYTES;
    let frame_offset = u32::try_from(buffer_bytes - 16)?;
    let arm_address = u64::from(second_ddr) + u64::from(frame_offset);
    let arm_low = radio.cpu.mem_read_as_vec(arm_address, 8)?;
    let arm_high = radio.cpu.mem_read_as_vec(arm_address + 8, 8)?;
    let dsp_low = radio.dsp_memory(second_ddr + frame_offset, 8)?;
    let dsp_high = radio.dsp_memory(second_ddr + frame_offset + 8, 8)?;
    let wav_low = payload
        .get(last_frame..last_frame + 8)
        .context("short final playback payload")?;
    let wav_high = payload
        .get(last_frame + 8..last_frame + 16)
        .context("short final playback payload")?;
    assert_eq!(
        dsp_low.to_le_bytes().as_slice(),
        arm_low.as_slice(),
        "final playback frame low half mismatch: DSP {dsp_low:#x} ARM {arm_low:02x?}"
    );
    assert_eq!(
        dsp_high.to_le_bytes().as_slice(),
        arm_high.as_slice(),
        "final playback frame high half mismatch: DSP {dsp_high:#x} ARM {arm_high:02x?}"
    );
    assert_eq!(
        arm_low.as_slice(),
        wav_low,
        "ARM final frame low half {arm_low:02x?} != WAV {wav_low:02x?}"
    );
    assert_eq!(
        arm_high.as_slice(),
        wav_high,
        "ARM final frame high half {arm_high:02x?} != WAV {wav_high:02x?}"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn playback_menu300_manual_stop_and_replay() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
    let tones = [700.0, 1000.0, 1300.0, 1600.0];
    let mut clip = Vec::new();
    for hz in tones {
        clip.extend(tone_samples(hz));
    }
    record(&mut radio, &clip, 410)?;
    flush_audio(&mut radio)?;

    // Manual stop during the first buffer reaches block +419 in a fresh
    // session: 18 startup blocks, 400 playback blocks and one stop block.
    start_playback(&mut radio)?;
    let playback_start = radio.dsp_blocks().context("missing DSP blocks")?;
    radio.advance(20)?;
    radio.press(Key::Enter)?;
    assert_eq!(
        radio.dsp_blocks(),
        Some(playback_start + 401),
        "manual stop block count"
    );
    let first = radio.drain_dsp_audio();
    assert!(
        (9_600..=9_648).contains(&first.len()),
        "first-buffer manual stop length {}",
        first.len()
    );
    assert_quiet(&first, &tones, "first-buffer manual stop")?;
    let first_tone_power = max_tone_power(&first, &tones)?;

    // Replay and stop during the second buffer; the guest reports [3, 1].
    radio.press(Key::Enter)?;
    let mut first_second = capture_audio(&mut radio, 1)?;
    assert_eq!(
        radio.dsp_memory(PLAYBACK_FLAG, 1)?,
        1,
        "manual stop replay did not start"
    );
    first_second.extend(capture_audio(&mut radio, TICKS_PER_SECOND - 1)?);
    assert!(
        (48_000..=48_024).contains(&first_second.len()),
        "first replay second length {}",
        first_second.len()
    );
    // The full 1 s replay window, including the first half, is exact zeros.
    assert_silent(&first_second, "first replay second")?;
    let second = capture_audio(&mut radio, 80)?;
    assert!(
        (38_400..=38_424).contains(&second.len()),
        "second replay window length {}",
        second.len()
    );
    let dominant = assert_dominant_tone(&second, &tones)?;
    let second_power = tone_power(&second, dominant)?;
    assert!(
        first_tone_power * 1000.0 < second_power,
        "first-buffer manual stop was not quiet: {first_tone_power} vs {second_power}"
    );
    radio.press(Key::Enter)?;
    assert_ne!(
        radio.dsp_memory(PLAYBACK_FLAG, 1)?,
        1,
        "second-buffer manual stop left the playback flag at play"
    );
    Ok(())
}

#[test]
fn silence_helpers_reject_empty_and_audible_windows() -> Result<(), Box<dyn std::error::Error>> {
    assert!(
        assert_silent(&[], "empty").is_err(),
        "accepted empty window"
    );
    let zeros = vec![0; 24_000];
    assert_silent(&zeros, "zeros")?;
    let mut single = vec![0; 24_000];
    if let Some(sample) = single.first_mut() {
        *sample = 1;
    }
    assert!(
        assert_silent(&single, "single sample").is_err(),
        "accepted one nonzero sample"
    );
    let tone: Vec<i32> = tone_samples(700.0)
        .into_iter()
        .take(24_000)
        .map(i32::from)
        .collect();
    assert!(
        assert_silent(&tone, "700 Hz").is_err(),
        "accepted audible 700 Hz window"
    );
    assert!(
        assert_quiet(&tone, &[700.0, 1000.0, 1300.0, 1600.0], "700 Hz").is_err(),
        "accepted audible 700 Hz quiet window"
    );
    let second_second: Vec<i32> = tone_samples(1000.0)
        .into_iter()
        .take(24_000)
        .map(i32::from)
        .collect();
    let old_first_power = tone_power(&tone, 1000.0)?;
    let second_power = tone_power(&second_second, 1000.0)?;
    assert!(
        old_first_power * 1000.0 < second_power,
        "old 1000 Hz check should miss a 700 Hz first window"
    );
    let mut residual = vec![0; 9_648];
    if let Some(sample) = residual.first_mut() {
        *sample = 4;
    }
    if let Some(sample) = residual.get_mut(1) {
        *sample = -4;
    }
    assert_quiet(
        &residual,
        &[700.0, 1000.0, 1300.0, 1600.0],
        "transition residual",
    )?;
    Ok(())
}
