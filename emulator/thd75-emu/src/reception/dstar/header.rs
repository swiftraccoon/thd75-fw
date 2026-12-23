// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR DV header fields, convolutional FEC, interleaving, whitening
//! and frame sync for test-only stimulus.

use super::super::DstarReport;
use anyhow::{Result, ensure};

pub(super) const HEADER_BYTES: usize = 41;
const INPUT_BITS: usize = 330;
pub(super) const FEC_BITS: usize = 660;
pub(super) const BLOCK_BYTES: usize = 83;

// D-STAR frame sync in transmission order, LSB-first within each byte.
// The first four bits are the tail of the 0xAA preamble and the last four
// bits are the leading zero padding of the 83-byte header block.
const FRAME_SYNC_BYTES: [u8; 3] = [0xAA, 0x6E, 0x0A];
// Sync bits 4..20, sent between the preamble and the header block.
const FRAME_SYNC_TAIL: [u8; 2] = [0xEA, 0xA6];

// 31-bit LFSR, polynomial x^31 + x + 1, output LSB-first. The 660-bit
// header FEC block is whitened with this sequence.
const SCRAMBLER_SEED: u32 = 0x4093_4F70;

pub(super) fn direct_header(source: &str, suffix: &str) -> Result<[u8; HEADER_BYTES]> {
    let report = DstarReport::new('A', source, suffix, "test")?;
    let bytes = report.header();
    ensure!(bytes.len() == HEADER_BYTES, "D-STAR header is not 41 bytes");
    let mut header = [0_u8; HEADER_BYTES];
    for (slot, &byte) in header.iter_mut().zip(&bytes) {
        *slot = byte;
    }
    Ok(header)
}

/// Flip one stored PFCS bit before FEC so the header remains a valid
/// codeword while the checksum no longer matches the header fields.
pub(super) fn corrupt_pfcs(header: &mut [u8; HEADER_BYTES]) {
    if let Some(byte) = header.get_mut(HEADER_BYTES - 2) {
        *byte ^= 1;
    }
}

pub(super) fn bytes_to_bits(bytes: &[u8]) -> Vec<bool> {
    let mut bits = Vec::with_capacity(bytes.len() * 8);
    for &byte in bytes {
        for shift in 0..8 {
            bits.push((byte >> shift) & 1 != 0);
        }
    }
    bits
}

pub(super) fn convolutional_encode(header: &[u8; HEADER_BYTES]) -> [bool; FEC_BITS] {
    let mut input = [false; INPUT_BITS];
    let mut slots = input.iter_mut();
    for &byte in header {
        for shift in 0..8 {
            if let Some(slot) = slots.next() {
                *slot = (byte >> shift) & 1 != 0;
            }
        }
    }
    let mut coded = [false; FEC_BITS];
    let mut d1 = false;
    let mut d2 = false;
    for (index, &d) in input.iter().enumerate() {
        let g0 = d ^ d2;
        let g1 = d ^ d1 ^ d2;
        d2 = d1;
        d1 = d;
        if let Some(slot) = coded.get_mut(index * 2) {
            *slot = g1;
        }
        if let Some(slot) = coded.get_mut(index * 2 + 1) {
            *slot = g0;
        }
    }
    coded
}

pub(super) const fn interleave_position(index: usize) -> usize {
    let column = index % 24;
    let row = index / 24;
    let offset = if column < 12 {
        28 * column
    } else {
        336 + 27 * (column - 12)
    };
    offset + row
}

pub(super) fn interleave(bits: &[bool; FEC_BITS]) -> [bool; FEC_BITS] {
    let mut out = [false; FEC_BITS];
    for (index, &bit) in bits.iter().enumerate() {
        if let Some(slot) = out.get_mut(interleave_position(index)) {
            *slot = bit;
        }
    }
    out
}

pub(super) fn scramble(bits: &[bool; FEC_BITS]) -> [bool; FEC_BITS] {
    let mut out = [false; FEC_BITS];
    let mut state = SCRAMBLER_SEED;
    for (index, &bit) in bits.iter().enumerate() {
        let mask = state & 1 != 0;
        let feedback = (state & 1) ^ ((state >> 1) & 1);
        state = (state >> 1) | (feedback << 30);
        if let Some(slot) = out.get_mut(index) {
            *slot = bit ^ mask;
        }
    }
    out
}

pub(super) fn header_symbols(header: &[u8; HEADER_BYTES]) -> [bool; FEC_BITS] {
    let coded = convolutional_encode(header);
    let interleaved = interleave(&coded);
    scramble(&interleaved)
}

pub(super) fn header_block(symbols: &[bool; FEC_BITS]) -> [u8; BLOCK_BYTES] {
    let mut block = [0_u8; BLOCK_BYTES];
    for (index, &bit) in symbols.iter().enumerate() {
        if bit {
            let position = index + 4;
            let byte = position / 8;
            let shift = position % 8;
            if let Some(slot) = block.get_mut(byte) {
                *slot |= 1_u8 << shift;
            }
        }
    }
    block
}

pub(super) fn frame_sync_bits() -> [bool; 24] {
    let mut bits = [false; 24];
    let mut slots = bits.iter_mut();
    for &byte in &FRAME_SYNC_BYTES {
        for shift in 0..8 {
            if let Some(slot) = slots.next() {
                *slot = (byte >> shift) & 1 != 0;
            }
        }
    }
    bits
}

pub(super) fn header_symbols_with_sync(
    symbols: &[bool; FEC_BITS],
    preamble_bytes: usize,
) -> Result<Vec<bool>> {
    ensure!(preamble_bytes > 0, "need at least one preamble byte");
    let block = header_block(symbols);
    let mut out =
        Vec::with_capacity(preamble_bytes * 8 + FRAME_SYNC_TAIL.len() * 8 + BLOCK_BYTES * 8);
    for _ in 0..preamble_bytes {
        for shift in 0..8 {
            out.push((0xAA_u8 >> shift) & 1 != 0);
        }
    }
    out.extend(bytes_to_bits(&FRAME_SYNC_TAIL));
    out.extend(bytes_to_bits(&block));
    Ok(out)
}
