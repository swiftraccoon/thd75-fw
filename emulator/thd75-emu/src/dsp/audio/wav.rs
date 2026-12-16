// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The sample window is bounded independently of the RIFF container.

use anyhow::{Context as _, Result, ensure};

fn size(data: &[u8]) -> Result<usize> {
    Ok(usize::try_from(u32::from_le_bytes(
        *data.first_chunk().context("missing WAV length")?,
    ))?)
}

pub(super) fn decode(data: &[u8]) -> Result<(Vec<f64>, u32)> {
    let (audio, rate) = pcm(data)?;
    let second = audio
        .get(..usize::try_from(rate)? * 2)
        .context("short sample window")?;
    Ok((samples(second), rate))
}

pub(super) fn samples(bytes: &[u8]) -> Vec<f64> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&s| f64::from(i16::from_le_bytes(s)))
        .collect()
}

pub(super) fn pcm(data: &[u8]) -> Result<(&[u8], u32)> {
    let (payload, rate) = read(data)?;
    ensure!(
        payload.len() >= usize::try_from(rate)? * 2,
        "expected at least one second of audio"
    );
    Ok((payload, rate))
}

pub(super) fn read(data: &[u8]) -> Result<(&[u8], u32)> {
    ensure!(
        u64::try_from(data.len())? <= super::MAX_WAV_BYTES,
        "WAV exceeds 16 MiB"
    );
    let (header, mut chunks) = data
        .split_first_chunk::<12>()
        .context("missing WAV header")?;
    ensure!(
        &header[..4] == b"RIFF" && &header[8..] == b"WAVE" && size(&header[4..])? == data.len() - 8,
        "expected complete RIFF/WAVE"
    );
    let mut format = None;
    let mut audio = None;
    while !chunks.is_empty() {
        let (chunk, rest) = chunks
            .split_first_chunk::<8>()
            .context("truncated WAV chunk")?;
        let len = size(&chunk[4..])?;
        let bytes = rest.get(..len).context("truncated WAV payload")?;
        match &chunk[..4] {
            b"fmt " => ensure!(format.replace(bytes).is_none(), "duplicate WAV format"),
            b"data" => ensure!(audio.replace(bytes).is_none(), "duplicate WAV audio"),
            _ => {}
        }
        chunks = rest
            .get(len.next_multiple_of(2)..)
            .context("missing WAV padding")?;
    }
    let format = format.context("missing WAV format")?;
    let fmt = format.first_chunk::<16>().context("short WAV format")?;
    let rate = size(&fmt[4..])?;
    ensure!(
        (format.len() == 16 || (format.len() == 18 && format.get(16..) == Some(&[0, 0])))
            && fmt[..4] == [1, 0, 1, 0]
            && fmt[12..] == [2, 0, 16, 0]
            && (8000..=48000).contains(&rate)
            && size(&fmt[8..])? == rate * 2,
        "expected mono PCM16 at 8–48 kHz"
    );
    let payload = audio.context("missing WAV audio")?;
    ensure!(payload.len().is_multiple_of(2), "truncated WAV sample");
    Ok((payload, u32::try_from(rate)?))
}
