// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Reproducible D-STAR header WAV fixtures for the offline CLI demo.

use super::{DirectCall, SAMPLE_RATE, header};
use crate::dsp::receiver_pcm16;
use anyhow::{Context as _, Result};
use std::{
    env,
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
};

const FIXTURE_DIR_ENV: &str = "THD75_DSTAR_WAV_DIR";
const SAMPLES_PER_BLOCK: usize = 24;
const SAMPLES: usize = 8080;
const MAGNITUDE: i16 = 1200;
const WAV_HEADER_BYTES: usize = 44;

fn header_samples(call: &DirectCall, damaged: bool) -> Result<Vec<i16>> {
    if damaged {
        call.invalid_pfcs_header_waveform(MAGNITUDE)
    } else {
        call.header_waveform(MAGNITUDE)
    }
}

fn wav(samples: &[i16]) -> Result<Vec<u8>> {
    let data_len = u32::try_from(
        samples
            .len()
            .checked_mul(2)
            .context("WAV data length overflow")?,
    )?;
    let riff_len = data_len.checked_add(36).context("RIFF length overflow")?;
    let mut bytes = Vec::with_capacity(usize::try_from(data_len)? + WAV_HEADER_BYTES);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_len.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for &sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(bytes)
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16> {
    let field = bytes
        .get(offset..offset + 2)
        .and_then(|slice| slice.first_chunk::<2>())
        .copied()
        .context("short WAV field")?;
    Ok(u16::from_le_bytes(field))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32> {
    let field = bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.first_chunk::<4>())
        .copied()
        .context("short WAV field")?;
    Ok(u32::from_le_bytes(field))
}

fn assert_wav(name: &str, bytes: &[u8], samples: &[i16]) -> Result<()> {
    assert_eq!(
        bytes.len(),
        WAV_HEADER_BYTES + SAMPLES * 2,
        "{name}: WAV byte length"
    );
    assert_eq!(bytes.get(..4), Some(b"RIFF".as_slice()), "{name}: RIFF tag");
    assert_eq!(
        u32_at(bytes, 4)?,
        u32::try_from(bytes.len() - 8)?,
        "{name}: RIFF size"
    );
    assert_eq!(
        bytes.get(8..16),
        Some(b"WAVEfmt ".as_slice()),
        "{name}: WAVE format tag"
    );
    assert_eq!(u32_at(bytes, 16)?, 16, "{name}: fmt size");
    assert_eq!(u16_at(bytes, 20)?, 1, "{name}: PCM format");
    assert_eq!(u16_at(bytes, 22)?, 1, "{name}: mono channels");
    assert_eq!(u32_at(bytes, 24)?, SAMPLE_RATE, "{name}: sample rate");
    assert_eq!(u32_at(bytes, 28)?, SAMPLE_RATE * 2, "{name}: byte rate");
    assert_eq!(u16_at(bytes, 32)?, 2, "{name}: block align");
    assert_eq!(u16_at(bytes, 34)?, 16, "{name}: bits per sample");
    assert_eq!(
        bytes.get(36..40),
        Some(b"data".as_slice()),
        "{name}: data tag"
    );
    assert_eq!(
        u32_at(bytes, 40)?,
        u32::try_from(SAMPLES * 2)?,
        "{name}: data size"
    );
    let pcm = receiver_pcm16(bytes)?;
    assert_eq!(pcm.len(), SAMPLES, "{name}: PCM sample count");
    for (index, (actual, expected)) in pcm.iter().zip(samples).enumerate() {
        assert_eq!(
            i16::from_le_bytes(*actual),
            *expected,
            "{name}: sample {index}"
        );
    }
    Ok(())
}

fn assert_header(label: &str, header: &[u8; header::HEADER_BYTES], source: &str, suffix: &str) {
    let padded = format!("{source:<8}{suffix:<4}");
    assert_eq!(
        header.get(27..39),
        Some(padded.as_bytes()),
        "{label}: callsign field"
    );
}

fn assert_damaged_pfcs(
    valid: &[u8; header::HEADER_BYTES],
    damaged: &[u8; header::HEADER_BYTES],
) -> Result<()> {
    assert_eq!(
        valid.get(..39),
        damaged.get(..39),
        "damaged PFCS changed header fields"
    );
    let [valid_low, valid_high] = valid
        .get(39..41)
        .and_then(|slice| slice.first_chunk::<2>())
        .copied()
        .context("short valid PFCS")?;
    let [damaged_low, damaged_high] = damaged
        .get(39..41)
        .and_then(|slice| slice.first_chunk::<2>())
        .copied()
        .context("short damaged PFCS")?;
    assert_eq!(
        [damaged_low, damaged_high],
        [valid_low ^ 1, valid_high],
        "damaged PFCS bit"
    );
    Ok(())
}

fn assert_full_header(a_call: &DirectCall, b_call: &DirectCall) -> Result<()> {
    let header_len = a_call.header_waveform(MAGNITUDE)?.len();
    assert_eq!(header_len, SAMPLES, "header waveform length");
    assert_eq!(header_len, 8080, "full header sample count");
    assert_eq!(
        header_len.div_ceil(SAMPLES_PER_BLOCK),
        337,
        "padded header blocks"
    );
    let header_symbols = a_call.header_symbols_with_sync()?;
    assert_eq!(header_symbols.len(), 808, "header symbol count");
    assert_eq!(
        header_len,
        header_symbols.len() * super::SAMPLES_PER_SYMBOL,
        "header waveform covers every symbol"
    );
    let a_symbols = a_call.waveform_symbols()?;
    assert_eq!(
        a_symbols
            .get(..header_symbols.len())
            .context("short A valid header symbols")?,
        header_symbols.as_slice(),
        "A valid fixture is not the full header symbol prefix"
    );
    let b_symbols = b_call.waveform_symbols()?;
    let b_header_symbols = b_call.header_symbols_with_sync()?;
    assert_eq!(
        b_symbols
            .get(..b_header_symbols.len())
            .context("short B valid header symbols")?,
        b_header_symbols.as_slice(),
        "B valid fixture is not the full header symbol prefix"
    );
    Ok(())
}

fn export(dir: &Path, files: &[(&str, &[u8])]) -> Result<()> {
    fs::create_dir(dir)
        .with_context(|| format!("create new fixture directory {}", dir.display()))?;
    for &(name, bytes) in files {
        let path = dir.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| format!("create {}", path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}

#[test]
fn dstar_header_wav_fixtures_round_trip_and_optional_export()
-> Result<(), Box<dyn std::error::Error>> {
    let a_call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let b_call = DirectCall::with_text("W1AW", "", "Hello from the lab!")?;
    let a_valid = header_samples(&a_call, false)?;
    let a_damaged = header_samples(&a_call, true)?;
    let b_valid = header_samples(&b_call, false)?;
    let silence = vec![0_i16; SAMPLES];

    let a_header = a_call.header_bytes()?;
    let b_header = b_call.header_bytes()?;
    let damaged_header = a_call.invalid_pfcs_header_bytes()?;
    assert_header("A valid", &a_header, "N0CALL", "D75");
    assert_header("B valid", &b_header, "W1AW", "");
    assert_header("A damaged", &damaged_header, "N0CALL", "D75");
    assert_damaged_pfcs(&a_header, &damaged_header)?;
    assert_full_header(&a_call, &b_call)?;

    for (label, samples) in [
        ("A valid", &a_valid),
        ("A damaged", &a_damaged),
        ("B valid", &b_valid),
    ] {
        assert_eq!(samples.len(), SAMPLES, "{label}: sample count");
        let peak = samples
            .iter()
            .map(|&sample| i32::from(sample).abs())
            .max()
            .context("empty fixture")?;
        assert!(peak <= i32::from(MAGNITUDE), "{label}: magnitude bound");
        assert!(peak > 1000, "{label}: peak too low");
    }
    assert!(
        silence.iter().all(|&sample| sample == 0),
        "silence fixture is not zero"
    );
    assert_ne!(a_valid, a_damaged, "damaged PFCS waveform matches valid");
    assert_ne!(a_valid, b_valid, "band B waveform matches band A");
    assert_eq!(
        a_valid.get(..1200),
        a_damaged.get(..1200),
        "valid and damaged preambles differ"
    );

    let wav_a = wav(&a_valid)?;
    let wav_b = wav(&b_valid)?;
    let wav_damaged = wav(&a_damaged)?;
    let wav_silence = wav(&silence)?;
    assert_wav("A valid", &wav_a, &a_valid)?;
    assert_wav("A damaged", &wav_damaged, &a_damaged)?;
    assert_wav("B valid", &wav_b, &b_valid)?;
    assert_wav("silence", &wav_silence, &silence)?;

    if let Some(dir) = env::var_os(FIXTURE_DIR_ENV) {
        let dir = PathBuf::from(dir);
        assert!(!dir.as_os_str().is_empty(), "empty {FIXTURE_DIR_ENV}");
        assert!(
            !dir.exists(),
            "fixture directory already exists: {}",
            dir.display()
        );
        export(
            &dir,
            &[
                ("n0call-d75-a-valid-8080.wav", &wav_a),
                ("n0call-d75-a-damaged-pfcs-8080.wav", &wav_damaged),
                ("w1aw-b-valid-8080.wav", &wav_b),
                ("silence-8080.wav", &wav_silence),
            ],
        )?;
    }
    Ok(())
}
