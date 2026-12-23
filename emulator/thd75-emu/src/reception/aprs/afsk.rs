// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Deterministic AX.25 framing and Bell 202 AFSK modulation for native
//! DSP receive checks. The waveform is synthetic and independent of RF.

use anyhow::{Context as _, Result, ensure};

const FLAG: u8 = 0x7e;
const BAUD: u32 = 1200;
const MARK_HZ: f64 = 1200.0;
const SPACE_HZ: f64 = 2200.0;
const PREAMBLE_FLAGS: usize = 16;
const TAIL_FLAGS: usize = 2;
const AMPLITUDE: f64 = 8192.0;
// Four samples per bit keeps the 2200 Hz space tone below Nyquist and
// the 1200 Hz mark phase from landing on zero at every sample.
const MIN_SAMPLE_RATE: u32 = 4 * BAUD;

const fn crc(mut data: &[u8]) -> u16 {
    let mut crc = 0xffff;
    while let Some((&first, rest)) = data.split_first() {
        crc ^= first as u16;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ if crc & 1 == 0 { 0 } else { 0x8408 };
            bit += 1;
        }
        data = rest;
    }
    crc
}

/// Compute the AX.25 frame check sequence (`CRC-16/X.25`), low byte first.
#[must_use]
pub(crate) const fn fcs(data: &[u8]) -> [u8; 2] {
    (!crc(data)).to_le_bytes()
}

/// Append the two FCS bytes to a decoded AX.25 frame without flags.
#[must_use]
pub(crate) fn with_fcs(packet: &[u8]) -> Vec<u8> {
    let mut frame = packet.to_vec();
    frame.extend(fcs(packet));
    frame
}

fn push_byte_bits(bits: &mut Vec<bool>, byte: u8) {
    for shift in 0..8 {
        bits.push(byte >> shift & 1 != 0);
    }
}

/// Wrap a frame in flags and apply AX.25 bit stuffing. Bits are in
/// transmission order, least significant bit first.
#[must_use]
pub(crate) fn ax25_bits(frame: &[u8]) -> Vec<bool> {
    let mut bits = Vec::new();
    for _ in 0..PREAMBLE_FLAGS {
        push_byte_bits(&mut bits, FLAG);
    }
    let mut ones = 0_u8;
    for &byte in frame {
        for shift in 0..8 {
            let bit = byte >> shift & 1 != 0;
            bits.push(bit);
            if bit {
                ones += 1;
                if ones == 5 {
                    bits.push(false);
                    ones = 0;
                }
            } else {
                ones = 0;
            }
        }
    }
    for _ in 0..TAIL_FLAGS {
        push_byte_bits(&mut bits, FLAG);
    }
    bits
}

/// Modulate frame bits with Bell 202 AFSK: 1200 baud, NRZI (zero
/// toggles), mark 1200 Hz and space 2200 Hz.
///
/// # Errors
///
/// Rejects a sample rate that is not a multiple of 1200 or is below 4800.
pub(crate) fn bell202(bits: &[bool], sample_rate: u32) -> Result<Vec<i16>> {
    ensure!(
        sample_rate >= MIN_SAMPLE_RATE && sample_rate.is_multiple_of(BAUD),
        "sample rate must be a multiple of 1200 and at least 4800"
    );
    let samples_per_bit = usize::try_from(sample_rate / BAUD)?;
    let capacity = bits
        .len()
        .checked_mul(samples_per_bit)
        .context("AFSK waveform too long")?;
    let mut samples = Vec::with_capacity(capacity);
    let mut phase = 0.0_f64;
    let mut mark = true;
    for &bit in bits {
        if !bit {
            mark = !mark;
        }
        let hz = if mark { MARK_HZ } else { SPACE_HZ };
        let delta = std::f64::consts::TAU * hz / f64::from(sample_rate);
        for _ in 0..samples_per_bit {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a sine scaled to ±8192 fits signed PCM16"
            )]
            let sample = (phase.sin() * AMPLITUDE).round() as i16;
            samples.push(sample);
            phase += delta;
            if phase >= std::f64::consts::TAU {
                phase -= std::f64::consts::TAU;
            }
        }
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AprsReport;
    use crate::dsp::{Block, receiver_pcm16};
    use std::{
        env,
        fs::{self, OpenOptions},
        io::Write as _,
        path::{Path, PathBuf},
    };

    const FIXTURE_DIR_ENV: &str = "THD75_APRS_WAV_DIR";
    const WAV_HEADER_BYTES: usize = 44;

    fn shifted_call(call: &str) -> Result<Vec<u8>> {
        ensure!(
            (1..=6).contains(&call.len()),
            "expected a callsign of one to six characters"
        );
        Ok(format!("{call:<6}").bytes().map(|byte| byte << 1).collect())
    }

    fn wav(samples: &[i16], rate: u32) -> Result<Vec<u8>> {
        let data_len = u32::try_from(
            samples
                .len()
                .checked_mul(2)
                .context("WAV data length overflow")?,
        )?;
        let riff_len = data_len.checked_add(36).context("RIFF length overflow")?;
        let byte_rate = rate.checked_mul(2).context("WAV byte rate overflow")?;
        let mut bytes = Vec::with_capacity(
            usize::try_from(data_len)?
                .checked_add(WAV_HEADER_BYTES)
                .context("WAV length overflow")?,
        );
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&riff_len.to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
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

    fn assert_wav(name: &str, bytes: &[u8], samples: &[i16], rate: u32) -> Result<()> {
        let payload = samples
            .len()
            .checked_mul(2)
            .context("WAV data length overflow")?;
        let expected_len = WAV_HEADER_BYTES
            .checked_add(payload)
            .context("WAV length overflow")?;
        let byte_rate = rate.checked_mul(2).context("WAV byte rate overflow")?;
        assert_eq!(bytes.len(), expected_len, "{name}: WAV byte length");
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
        assert_eq!(u32_at(bytes, 24)?, rate, "{name}: sample rate");
        assert_eq!(u32_at(bytes, 28)?, byte_rate, "{name}: byte rate");
        assert_eq!(u16_at(bytes, 32)?, 2, "{name}: block align");
        assert_eq!(u16_at(bytes, 34)?, 16, "{name}: bits per sample");
        assert_eq!(
            bytes.get(36..40),
            Some(b"data".as_slice()),
            "{name}: data tag"
        );
        assert_eq!(
            u32_at(bytes, 40)?,
            u32::try_from(payload)?,
            "{name}: data size"
        );
        let pcm = receiver_pcm16(bytes)?;
        assert_eq!(pcm.len(), samples.len(), "{name}: PCM sample count");
        for (index, (actual, expected)) in pcm.iter().zip(samples).enumerate() {
            assert_eq!(
                i16::from_le_bytes(*actual),
                *expected,
                "{name}: sample {index}"
            );
        }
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

    struct FixtureWaves {
        n0call: Vec<i16>,
        k2abc: Vec<i16>,
        damaged: Vec<i16>,
        silence: Vec<i16>,
    }

    fn fixture_waves() -> Result<FixtureWaves> {
        let rate = Block::PCM_RATE;
        let samples_per_bit = usize::try_from(rate / BAUD)?;
        let n0call: AprsReport = "aprs:N0CALL:40100000:-76200000".parse()?;
        let k2abc: AprsReport = "aprs:K2ABC:move:40140000:-76150000:90:12".parse()?;
        let n0call_frame = n0call.ax25_frame();
        let k2abc_frame = k2abc.ax25_frame();
        let n0call_payload = n0call_frame
            .get(..n0call_frame.len() - 2)
            .context("short N0CALL frame")?;
        let k2abc_payload = k2abc_frame
            .get(..k2abc_frame.len() - 2)
            .context("short K2ABC frame")?;
        assert_eq!(n0call_payload.len(), 51, "N0CALL position payload length");
        assert_eq!(k2abc_payload.len(), 57, "K2ABC move payload length");
        assert_eq!(crc(&n0call_frame), 0xf0b8, "N0CALL FCS residue");
        assert_eq!(crc(&k2abc_frame), 0xf0b8, "K2ABC FCS residue");
        let destination = shifted_call("APK005")?;
        for (label, payload, source) in [
            ("N0CALL", n0call_payload, "N0CALL"),
            ("K2ABC", k2abc_payload, "K2ABC"),
        ] {
            let mut prefix = destination.clone();
            prefix.push(0x60);
            prefix.extend(shifted_call(source)?);
            prefix.push(0x61);
            prefix.extend([0x03, 0xf0]);
            assert_eq!(
                payload.get(..prefix.len()),
                Some(prefix.as_slice()),
                "{label} AX.25 destination, source, control and PID"
            );
        }

        let mut damaged_frame = n0call_frame.clone();
        let last = damaged_frame.last_mut().context("short damaged frame")?;
        *last ^= 1;
        assert_ne!(crc(&damaged_frame), 0xf0b8, "damaged FCS residue");
        assert_eq!(
            damaged_frame.get(..damaged_frame.len() - 1),
            n0call_frame.get(..n0call_frame.len() - 1),
            "damaged frame prefix"
        );

        let n0call_wave = n0call.afsk(rate)?;
        let k2abc_wave = k2abc.afsk(rate)?;
        let damaged_wave = AprsReport::bell202(&damaged_frame, rate)?;
        let silence = vec![0_i16; n0call_wave.len()];
        let n0call_bits = ax25_bits(&n0call_frame);
        let k2abc_bits = ax25_bits(&k2abc_frame);
        let damaged_bits = ax25_bits(&damaged_frame);
        for (label, wave, bits) in [
            ("N0CALL", &n0call_wave, &n0call_bits),
            ("K2ABC", &k2abc_wave, &k2abc_bits),
            ("damaged", &damaged_wave, &damaged_bits),
        ] {
            let expected = bits
                .len()
                .checked_mul(samples_per_bit)
                .context("waveform length overflow")?;
            assert_eq!(wave.len(), expected, "{label}: sample count");
            let peak = wave
                .iter()
                .map(|&sample| i32::from(sample).abs())
                .max()
                .context("empty waveform")?;
            assert!(f64::from(peak) <= AMPLITUDE, "{label}: magnitude bound");
            assert!(peak > 0, "{label}: silent waveform");
        }
        assert!(
            silence.iter().all(|&sample| sample == 0),
            "silence fixture is not zero"
        );
        assert_ne!(n0call_wave, k2abc_wave, "N0CALL and K2ABC waveforms match");
        assert_ne!(
            n0call_wave, damaged_wave,
            "damaged FCS waveform matches valid"
        );
        let first_diff = n0call_bits
            .iter()
            .zip(&damaged_bits)
            .position(|(valid, damaged)| valid != damaged)
            .context("damaged frame bits match valid")?;
        let split = first_diff
            .checked_mul(samples_per_bit)
            .context("split overflow")?;
        assert_eq!(
            n0call_wave.get(..split),
            damaged_wave.get(..split),
            "waveforms differ before damaged FCS bit"
        );
        assert_ne!(
            n0call_wave.get(split..),
            damaged_wave.get(split..),
            "waveforms match after damaged FCS bit"
        );
        Ok(FixtureWaves {
            n0call: n0call_wave,
            k2abc: k2abc_wave,
            damaged: damaged_wave,
            silence,
        })
    }

    #[test]
    fn aprs_bell202_wav_fixtures_round_trip_and_optional_export()
    -> Result<(), Box<dyn std::error::Error>> {
        let rate = Block::PCM_RATE;
        let waves = fixture_waves()?;
        let wav_n0call = wav(&waves.n0call, rate)?;
        let wav_k2abc = wav(&waves.k2abc, rate)?;
        let wav_damaged = wav(&waves.damaged, rate)?;
        let wav_silence = wav(&waves.silence, rate)?;
        assert_wav("N0CALL", &wav_n0call, &waves.n0call, rate)?;
        assert_wav("K2ABC", &wav_k2abc, &waves.k2abc, rate)?;
        assert_wav("damaged", &wav_damaged, &waves.damaged, rate)?;
        assert_wav("silence", &wav_silence, &waves.silence, rate)?;
        assert_ne!(wav_n0call, wav_k2abc, "N0CALL and K2ABC WAVs match");
        assert_ne!(wav_n0call, wav_damaged, "damaged FCS WAV matches valid");
        assert_ne!(wav_n0call, wav_silence, "silence WAV matches valid");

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
                    ("n0call-position-valid.wav", &wav_n0call),
                    ("k2abc-move-valid.wav", &wav_k2abc),
                    ("n0call-position-damaged-fcs.wav", &wav_damaged),
                    ("silence.wav", &wav_silence),
                ],
            )?;
        }
        Ok(())
    }

    #[test]
    fn fcs_matches_the_standard_check_value() -> Result<(), Box<dyn std::error::Error>> {
        let check = fcs(b"123456789");
        let check = check.first_chunk::<2>().context("short FCS")?;
        assert_eq!(*check, [0x6e, 0x90], "CRC-16/X.25 check value");
        assert_eq!(
            crc(&with_fcs(b"123456789")),
            0xf0b8,
            "appended FCS leaves the standard residue"
        );
        Ok(())
    }

    #[test]
    fn corrupted_fcs_breaks_the_residue() -> Result<(), Box<dyn std::error::Error>> {
        let mut frame = with_fcs(b"123456789");
        let last = frame.last_mut().context("missing FCS byte")?;
        *last ^= 1;
        assert_ne!(
            crc(&frame),
            0xf0b8,
            "a corrupted FCS must not leave the standard residue",
        );
        Ok(())
    }

    #[test]
    fn bit_stuffing_inserts_a_zero_after_five_ones() -> Result<(), Box<dyn std::error::Error>> {
        let frame = [0xff_u8];
        let bits = ax25_bits(&frame);
        let prefix = PREAMBLE_FLAGS * 8;
        let body = bits
            .get(prefix..prefix + 9)
            .context("missing stuffed body")?;
        assert_eq!(
            body,
            [true, true, true, true, true, false, true, true, true],
            "five ones are followed by a stuffed zero"
        );
        assert_eq!(
            bits.len(),
            (PREAMBLE_FLAGS + TAIL_FLAGS) * 8 + 9,
            "one stuffed bit added to eight data bits"
        );
        Ok(())
    }

    fn crossings(samples: &[i16]) -> usize {
        samples
            .windows(2)
            .filter(|pair| {
                pair.first().is_some_and(|&a| a < 0) != pair.get(1).is_some_and(|&b| b < 0)
            })
            .count()
    }

    #[test]
    fn bell202_uses_forty_samples_per_bit_at_48_khz() -> Result<(), Box<dyn std::error::Error>> {
        let bits = [true, false, true];
        let samples = bell202(&bits, 48_000)?;
        assert_eq!(samples.len(), 120, "three bits at 1200 baud");
        let mark = bell202(&[true; 20], 48_000)?;
        let space = bell202(
            &std::iter::once(false).chain([true; 19]).collect::<Vec<_>>(),
            48_000,
        )?;
        assert_eq!(mark.len(), 800, "twenty mark bits");
        assert_eq!(crossings(&mark), 39, "1200 Hz over twenty bits");
        assert_eq!(crossings(&space), 73, "2200 Hz over twenty bits");
        let mark_4800 = bell202(&[true; 20], 4_800)?;
        let space_4800 = bell202(
            &std::iter::once(false).chain([true; 19]).collect::<Vec<_>>(),
            4_800,
        )?;
        assert_eq!(mark_4800.len(), 80, "twenty mark bits at 4800 Hz");
        assert_eq!(
            crossings(&mark_4800),
            39,
            "1200 Hz over twenty bits at 4800 Hz"
        );
        assert_eq!(
            crossings(&space_4800),
            72,
            "2200 Hz over twenty bits at 4800 Hz"
        );
        assert!(
            mark_4800.iter().any(|&sample| sample != 0),
            "mark at 4800 Hz is silent"
        );
        assert!(
            space_4800.iter().any(|&sample| sample != 0),
            "space at 4800 Hz is silent"
        );
        assert!(bell202(&bits, 0).is_err(), "rate must be nonzero");
        assert!(
            bell202(&bits, 1_200).is_err(),
            "rate 1200 aliases the mark tone"
        );
        assert!(
            bell202(&bits, 2_400).is_err(),
            "rate 2400 aliases the space tone"
        );
        assert!(bell202(&bits, 3_600).is_err(), "rate below 4800");
        assert!(bell202(&bits, 44_100).is_err(), "rate must divide by 1200");
        Ok(())
    }
}
