// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR DV slow data framing, text encoding and end sync for test-only
//! stimulus. Voice bytes use the standard AMBE silence frame; no voice
//! decoding is claimed.

use anyhow::{Result, ensure};

pub(super) const SLOW_BYTES: usize = 3;
pub(super) const FRAME_BYTES: usize = 12;
pub(super) const FRAMES_PER_SUPERFRAME: usize = 21;

// Standard AMBE silence frame carried in the nine voice bytes of each
// 20 ms DV frame.
pub(super) const SILENCE_VOICE: [u8; 9] = [0x9E, 0x8D, 0x32, 0x88, 0x26, 0x1A, 0x3F, 0x61, 0xE8];
// Slow data sync in the first frame of each 21-frame superframe.
pub(super) const DATA_SYNC: [u8; SLOW_BYTES] = [0x55, 0x2D, 0x16];
// Slow data whitening applied to the three slow data bytes of every
// frame except the sync frame.
const SLOW_MASK_0: u8 = 0x70;
const SLOW_MASK_1: u8 = 0x4F;
const SLOW_MASK_2: u8 = 0x93;
pub(super) const END_SYNC: [u8; 6] = [0x55, 0x55, 0x55, 0x55, 0xC8, 0x7A];
pub(super) const END_SYNC_REPEATS: usize = 3;

pub(super) const fn scramble_slow([a, b, c]: [u8; SLOW_BYTES]) -> [u8; SLOW_BYTES] {
    [a ^ SLOW_MASK_0, b ^ SLOW_MASK_1, c ^ SLOW_MASK_2]
}

pub(super) fn text_slow_data(text: &str) -> Result<Vec<[u8; SLOW_BYTES]>> {
    ensure!(
        (1..=20).contains(&text.len())
            && text.trim() == text
            && text.bytes().all(|byte| (32..=126).contains(&byte)),
        "use 1–20 printable ASCII characters without surrounding spaces"
    );
    let mut padded = [b' '; 20];
    for (slot, &byte) in padded.iter_mut().zip(text.as_bytes()) {
        *slot = byte;
    }
    let mut triples = Vec::with_capacity(8);
    for (index, block) in padded.as_chunks::<5>().0.iter().enumerate() {
        let mut raw = [0_u8; 6];
        if let Some(slot) = raw.first_mut() {
            *slot = 0x40 + u8::try_from(index)?;
        }
        for (slot, &byte) in raw.iter_mut().skip(1).zip(block) {
            *slot = byte;
        }
        for chunk in raw.as_chunks::<3>().0 {
            let mut payload = [0_u8; SLOW_BYTES];
            for (slot, &byte) in payload.iter_mut().zip(chunk) {
                *slot = byte;
            }
            triples.push(scramble_slow(payload));
        }
    }
    Ok(triples)
}

pub(super) fn slow_data_frames(
    text: Option<&str>,
    superframes: usize,
) -> Result<Vec<[u8; FRAME_BYTES]>> {
    ensure!(superframes > 0, "need at least one superframe");
    let triples = match text {
        Some(text) => text_slow_data(text)?,
        None => Vec::new(),
    };
    let padding = scramble_slow([0; SLOW_BYTES]);
    let mut frames = Vec::with_capacity(superframes * FRAMES_PER_SUPERFRAME);
    for _ in 0..superframes {
        for frame_index in 0..FRAMES_PER_SUPERFRAME {
            let slow = if frame_index == 0 {
                DATA_SYNC
            } else {
                triples.get(frame_index - 1).copied().unwrap_or(padding)
            };
            let mut frame = [0_u8; FRAME_BYTES];
            for (slot, &byte) in frame
                .iter_mut()
                .zip(SILENCE_VOICE.iter().chain(slow.iter()))
            {
                *slot = byte;
            }
            frames.push(frame);
        }
    }
    Ok(frames)
}

pub(super) fn end_sync_bytes() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(END_SYNC.len() * END_SYNC_REPEATS);
    for _ in 0..END_SYNC_REPEATS {
        bytes.extend_from_slice(&END_SYNC);
    }
    bytes
}
