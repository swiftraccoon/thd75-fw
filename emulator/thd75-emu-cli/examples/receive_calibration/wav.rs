// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Minimal RIFF/WAVE reader for mono PCM16 and PCM32 calibration inputs.
//! It accepts the emulator's PCM32 exports and common PCM16 references.

use anyhow::{Context as _, Result, ensure};
use std::{
    fs::{self, File},
    io::Read as _,
    path::Path,
};
use thd75_emu::dsp::MAX_WAV_BYTES;

/// Sample representation of a supported WAV file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleFormat {
    Pcm16,
    Pcm32,
}

impl SampleFormat {
    pub(crate) const fn bytes(self) -> usize {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm32 => 4,
        }
    }

    pub(crate) const fn full_scale(self) -> f64 {
        match self {
            Self::Pcm16 => 32_768.0,
            Self::Pcm32 => 2_147_483_648.0,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Pcm16 => "PCM16",
            Self::Pcm32 => "PCM32",
        }
    }

    const fn from_bits(bits: u16) -> Option<Self> {
        match bits {
            16 => Some(Self::Pcm16),
            32 => Some(Self::Pcm32),
            _ => None,
        }
    }
}

/// Decoded mono audio normalized to full scale.
#[derive(Debug, Clone)]
pub(crate) struct Wav {
    pub(crate) rate: u32,
    pub(crate) format: SampleFormat,
    pub(crate) samples: Vec<f64>,
    pub(crate) clipped: usize,
}

impl Wav {
    /// Read a bounded WAV file from disk.
    ///
    /// Requires a regular file no larger than [`MAX_WAV_BYTES`]. A FIFO or
    /// oversized file present at the first metadata check is rejected before
    /// open. The opened handle is checked again and the read is capped at
    /// [`MAX_WAV_BYTES`] plus one byte. A path replaced by a FIFO after the
    /// first metadata check can still block in `open`, while a replaced
    /// regular file remains read-bounded.
    pub(crate) fn read(path: &Path) -> Result<Self> {
        Self::read_inner(path).with_context(|| format!("read {}", path.display()))
    }

    fn read_inner(path: &Path) -> Result<Self> {
        let metadata = fs::metadata(path).context("cannot read WAV metadata")?;
        ensure!(metadata.is_file(), "WAV path is not a regular file");
        ensure!(metadata.len() <= MAX_WAV_BYTES, "WAV exceeds 16 MiB");
        let mut file = File::open(path).context("cannot open WAV file")?;
        let metadata = file.metadata().context("cannot read WAV metadata")?;
        ensure!(metadata.is_file(), "WAV path is not a regular file");
        ensure!(metadata.len() <= MAX_WAV_BYTES, "WAV exceeds 16 MiB");
        let data = read_bounded(&mut file).context("cannot read WAV file")?;
        Self::parse(&data)
    }

    /// Parse a complete RIFF/WAVE file with mono PCM16 or PCM32 audio.
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        ensure!(
            u64::try_from(data.len())? <= MAX_WAV_BYTES,
            "WAV exceeds 16 MiB"
        );
        let (header, mut rest) = data
            .split_first_chunk::<12>()
            .context("missing WAV header")?;
        ensure!(
            header.get(..4) == Some(b"RIFF".as_slice())
                && header.get(8..) == Some(b"WAVE".as_slice())
                && usize::try_from(le_u32(header.get(4..8).context("missing RIFF size")?)?)?
                    == data.len() - 8,
            "expected complete RIFF/WAVE"
        );
        let mut format = None;
        let mut audio = None;
        while !rest.is_empty() {
            let (chunk, after) = rest
                .split_first_chunk::<8>()
                .context("truncated WAV chunk")?;
            let id = chunk.get(..4).context("missing WAV chunk id")?;
            let length =
                usize::try_from(le_u32(chunk.get(4..).context("missing WAV chunk length")?)?)?;
            let payload = after.get(..length).context("truncated WAV payload")?;
            rest = after
                .get(length.next_multiple_of(2)..)
                .context("missing WAV padding")?;
            match id {
                b"fmt " => ensure!(format.replace(payload).is_none(), "duplicate WAV format"),
                b"data" => ensure!(audio.replace(payload).is_none(), "duplicate WAV audio"),
                _ => {}
            }
        }
        let format = format.context("missing WAV format")?;
        let (rate, sample_format) = parse_format(format)?;
        let payload = audio.context("missing WAV audio")?;
        ensure!(
            !payload.is_empty(),
            "empty WAV audio (need at least one sample)"
        );
        ensure!(
            payload.len().is_multiple_of(sample_format.bytes()),
            "truncated WAV sample"
        );
        let (samples, clipped) = decode_samples(payload, sample_format);
        Ok(Self {
            rate,
            format: sample_format,
            samples,
            clipped,
        })
    }

    /// Arithmetic mean in full-scale units.
    pub(crate) fn mean(&self) -> f64 {
        self.samples.iter().sum::<f64>() / count_f64(self.samples.len())
    }

    /// Samples with the mean removed.
    pub(crate) fn dc_removed(&self) -> Vec<f64> {
        let mean = self.mean();
        self.samples.iter().map(|sample| sample - mean).collect()
    }
}

/// Read at most [`MAX_WAV_BYTES`] plus one byte so oversized input is
/// rejected without reading the whole file.
pub(crate) fn read_bounded(file: &mut File) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let _read = file
        .by_ref()
        .take(MAX_WAV_BYTES + 1)
        .read_to_end(&mut data)?;
    ensure!(
        u64::try_from(data.len())? <= MAX_WAV_BYTES,
        "WAV exceeds 16 MiB"
    );
    Ok(data)
}

fn parse_format(format: &[u8]) -> Result<(u32, SampleFormat)> {
    let fmt = format.first_chunk::<16>().context("short WAV format")?;
    ensure!(
        format.len() == 16 || (format.len() == 18 && format.get(16..) == Some([0, 0].as_slice())),
        "unsupported WAV format extension"
    );
    let tag = le_u16(fmt.get(..2).context("missing WAV format tag")?)?;
    let channels = le_u16(fmt.get(2..4).context("missing WAV channels")?)?;
    let rate = le_u32(fmt.get(4..8).context("missing WAV sample rate")?)?;
    let byte_rate = le_u32(fmt.get(8..12).context("missing WAV byte rate")?)?;
    let block_align = le_u16(fmt.get(12..14).context("missing WAV block align")?)?;
    let bits = le_u16(fmt.get(14..16).context("missing WAV sample width")?)?;
    let sample_format = SampleFormat::from_bits(bits).context("unsupported WAV sample width")?;
    ensure!(tag == 1, "expected integer PCM WAV");
    ensure!(channels == 1, "expected mono WAV");
    ensure!(
        (8000..=48000).contains(&rate),
        "unsupported WAV sample rate {rate} Hz"
    );
    ensure!(
        block_align == u16::try_from(sample_format.bytes())?,
        "wrong WAV block alignment"
    );
    ensure!(
        byte_rate
            == rate
                .checked_mul(u32::from(block_align))
                .context("WAV byte rate overflow")?,
        "wrong WAV byte rate"
    );
    Ok((rate, sample_format))
}

fn decode_samples(payload: &[u8], format: SampleFormat) -> (Vec<f64>, usize) {
    match format {
        SampleFormat::Pcm16 => {
            let mut clipped = 0;
            let samples = payload
                .as_chunks::<2>()
                .0
                .iter()
                .map(|bytes| {
                    let value = i16::from_le_bytes(*bytes);
                    if matches!(value, i16::MIN | i16::MAX) {
                        clipped += 1;
                    }
                    f64::from(value) / 32_768.0
                })
                .collect();
            (samples, clipped)
        }
        SampleFormat::Pcm32 => {
            let mut clipped = 0;
            let samples = payload
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| {
                    let value = i32::from_le_bytes(*bytes);
                    if matches!(value, i32::MIN | i32::MAX) {
                        clipped += 1;
                    }
                    f64::from(value) / 2_147_483_648.0
                })
                .collect();
            (samples, clipped)
        }
    }
}

fn le_u16(bytes: &[u8]) -> Result<u16> {
    Ok(u16::from_le_bytes(
        *bytes.first_chunk::<2>().context("missing WAV u16")?,
    ))
}

fn le_u32(bytes: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        *bytes.first_chunk::<4>().context("missing WAV u32")?,
    ))
}

#[expect(
    clippy::cast_precision_loss,
    reason = "WAV sample counts are bounded by the 16 MiB input limit"
)]
const fn count_f64(count: usize) -> f64 {
    count as f64
}
