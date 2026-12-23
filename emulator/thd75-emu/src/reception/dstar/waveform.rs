// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Test-only D-STAR DV header and slow data stimulus. The header uses the
//! open D-STAR convolutional FEC, interleaver, whitening and frame sync.
//! Slow data frames carry the standard AMBE silence voice frame and no
//! voice decoding is claimed.
//!
//! Independent reference vectors were derived from MMDVM:
//! - `MMDVM/DStarTX.cpp`
//! - `MMDVM/DStarRX.cpp`
//! - `MMDVM/DStarDefines.h`
//! - `MMDVM/DStarTX.h`

use super::{gmsk, header, slow};
use anyhow::{Context as _, Result};

#[cfg(test)]
mod fixture;
pub(crate) mod native;

pub(crate) const SAMPLE_RATE: u32 = gmsk::SAMPLE_RATE;
pub(crate) const SYMBOL_RATE: u32 = gmsk::SYMBOL_RATE;
pub(crate) const SAMPLES_PER_SYMBOL: usize = gmsk::SAMPLES_PER_SYMBOL;
pub(crate) const PREAMBLE_BYTES: usize = 16;
pub(crate) const SUPERFRAMES: usize = 1;

/// Convert LSB-first symbols to 48 kHz GMSK discriminator samples.
pub(crate) fn gmsk_discriminator(symbols: &[bool], magnitude: i16) -> Result<Vec<i16>> {
    gmsk::gmsk_discriminator(symbols, magnitude)
}

/// Return the requested number of silent discriminator samples.
pub(crate) fn silence(samples: usize) -> Vec<i16> {
    gmsk::silence(samples)
}

/// Encoder reference for one 41-byte D-STAR header variant.
#[derive(Debug)]
pub(crate) struct HeaderReference {
    /// Convolutionally encoded FEC bits, one byte per bit.
    pub(crate) coded: Vec<u8>,
    /// Interleaved FEC bits, one byte per bit.
    pub(crate) interleaved: Vec<u8>,
    /// Whitened header symbols, one byte per bit.
    pub(crate) symbols: Vec<u8>,
    /// Whitening mask applied to the interleaved bits.
    pub(crate) mask: Vec<u8>,
    /// Inverse interleave table mapping transmitted positions to coded indices.
    pub(crate) offsets: Vec<u16>,
}

impl HeaderReference {
    fn from_bytes(bytes: &[u8; header::HEADER_BYTES]) -> Result<Self> {
        let coded = header::convolutional_encode(bytes);
        let interleaved = header::interleave(&coded);
        let symbols = header::scramble(&interleaved);
        let mask = symbols
            .iter()
            .zip(&interleaved)
            .map(|(&symbol, &bit)| u8::from(symbol ^ bit))
            .collect();
        let mut offsets = vec![0_u16; header::FEC_BITS];
        for index in 0..header::FEC_BITS {
            let position = header::interleave_position(index);
            let slot = offsets
                .get_mut(position)
                .context("short inverse interleave table")?;
            *slot = u16::try_from(index)?;
        }
        Ok(Self {
            coded: coded.iter().map(|&bit| u8::from(bit)).collect(),
            interleaved: interleaved.iter().map(|&bit| u8::from(bit)).collect(),
            symbols: symbols.iter().map(|&bit| u8::from(bit)).collect(),
            mask,
            offsets,
        })
    }
}

/// A direct D-STAR DV call with no supplied speech.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectCall {
    source: String,
    suffix: String,
    text: Option<String>,
}

impl DirectCall {
    /// Create a direct call with no slow data text and no supplied speech.
    pub(crate) fn new(source: &str, suffix: &str) -> Result<Self> {
        let _ = header::direct_header(source, suffix)?;
        Ok(Self {
            source: source.to_owned(),
            suffix: suffix.to_owned(),
            text: None,
        })
    }

    /// Create a direct call with a 1–20 character slow data text.
    pub(crate) fn with_text(source: &str, suffix: &str, text: &str) -> Result<Self> {
        let _ = header::direct_header(source, suffix)?;
        drop(slow::text_slow_data(text)?);
        Ok(Self {
            source: source.to_owned(),
            suffix: suffix.to_owned(),
            text: Some(text.to_owned()),
        })
    }

    /// The 41-byte D-STAR header, including the little-endian PFCS.
    pub(crate) fn header_bytes(&self) -> Result<[u8; header::HEADER_BYTES]> {
        header::direct_header(&self.source, &self.suffix)
    }

    /// The 660 whitened header FEC symbols after the frame sync.
    pub(crate) fn header_symbols(&self) -> Result<[bool; header::FEC_BITS]> {
        let bytes = self.header_bytes()?;
        Ok(header::header_symbols(&bytes))
    }

    /// Encoder reference for the valid header.
    pub(crate) fn header_reference(&self) -> Result<HeaderReference> {
        HeaderReference::from_bytes(&self.header_bytes()?)
    }

    /// Encoder reference for the invalid-PFCS header variant.
    pub(crate) fn invalid_pfcs_header_reference(&self) -> Result<HeaderReference> {
        HeaderReference::from_bytes(&self.invalid_pfcs_header_bytes()?)
    }

    /// The 83-byte transmitted header block: four leading zero bits
    /// followed by the 660 whitened FEC symbols.
    pub(crate) fn header_block(&self) -> Result<[u8; header::BLOCK_BYTES]> {
        let symbols = self.header_symbols()?;
        Ok(header::header_block(&symbols))
    }

    /// Preamble, frame sync tail and header block symbols.
    pub(crate) fn header_symbols_with_sync(&self) -> Result<Vec<bool>> {
        let symbols = self.header_symbols()?;
        header::header_symbols_with_sync(&symbols, PREAMBLE_BYTES)
    }

    /// Preamble, frame sync and header block as 48 kHz discriminator samples.
    pub(crate) fn header_waveform(&self, magnitude: i16) -> Result<Vec<i16>> {
        let symbols = self.header_symbols_with_sync()?;
        gmsk_discriminator(&symbols, magnitude)
    }

    /// 12-byte DV frames for the requested number of 21-frame superframes.
    pub(crate) fn slow_data_frames(
        &self,
        superframes: usize,
    ) -> Result<Vec<[u8; slow::FRAME_BYTES]>> {
        slow::slow_data_frames(self.text.as_deref(), superframes)
    }

    /// LSB-first symbols for the slow data frames.
    pub(crate) fn slow_data_symbols(&self, superframes: usize) -> Result<Vec<bool>> {
        let frames = self.slow_data_frames(superframes)?;
        let mut bytes = Vec::with_capacity(frames.len() * slow::FRAME_BYTES);
        for frame in &frames {
            bytes.extend_from_slice(frame);
        }
        Ok(header::bytes_to_bits(&bytes))
    }

    /// Header, one slow data superframe and end sync symbols.
    pub(crate) fn waveform_symbols(&self) -> Result<Vec<bool>> {
        let header = self.header_symbols_with_sync()?;
        self.full_waveform_symbols(&header)
    }

    /// Header bytes with one stored PFCS bit flipped before FEC.
    pub(crate) fn invalid_pfcs_header_bytes(&self) -> Result<[u8; header::HEADER_BYTES]> {
        let mut bytes = self.header_bytes()?;
        header::corrupt_pfcs(&mut bytes);
        Ok(bytes)
    }

    /// Correct-FEC header symbols whose PFCS no longer matches.
    pub(crate) fn invalid_pfcs_header_symbols(&self) -> Result<[bool; header::FEC_BITS]> {
        let bytes = self.invalid_pfcs_header_bytes()?;
        Ok(header::header_symbols(&bytes))
    }

    /// Full header with a correct-FEC header carrying an invalid PFCS.
    pub(crate) fn invalid_pfcs_header_waveform(&self, magnitude: i16) -> Result<Vec<i16>> {
        let symbols = self.invalid_pfcs_header_symbols()?;
        let full = header::header_symbols_with_sync(&symbols, PREAMBLE_BYTES)?;
        gmsk_discriminator(&full, magnitude)
    }

    /// Full waveform with a correct-FEC header carrying an invalid PFCS.
    pub(crate) fn invalid_pfcs_waveform(&self, magnitude: i16) -> Result<Vec<i16>> {
        let symbols = self.invalid_pfcs_header_symbols()?;
        let full = header::header_symbols_with_sync(&symbols, PREAMBLE_BYTES)?;
        let symbols = self.full_waveform_symbols(&full)?;
        gmsk_discriminator(&symbols, magnitude)
    }

    fn full_waveform_symbols(&self, header: &[bool]) -> Result<Vec<bool>> {
        let mut symbols = header.to_vec();
        symbols.extend(self.slow_data_symbols(SUPERFRAMES)?);
        symbols.extend(header::bytes_to_bits(&slow::end_sync_bytes()));
        Ok(symbols)
    }

    /// Header, one slow data superframe and end sync as 48 kHz GMSK
    /// discriminator samples.
    pub(crate) fn waveform(&self, magnitude: i16) -> Result<Vec<i16>> {
        let symbols = self.waveform_symbols()?;
        gmsk_discriminator(&symbols, magnitude)
    }

    /// Header symbols with one flipped encoded channel symbol after FEC.
    /// The underlying 41-byte header and its PFCS remain valid.
    pub(crate) fn damaged_header_symbols(&self) -> Result<[bool; header::FEC_BITS]> {
        let mut symbols = self.header_symbols()?;
        if let Some(slot) = symbols.first_mut() {
            *slot = !*slot;
        }
        Ok(symbols)
    }

    /// Damaged-header waveform with the same preamble and sync.
    pub(crate) fn damaged_header_waveform(&self, magnitude: i16) -> Result<Vec<i16>> {
        let symbols = self.damaged_header_symbols()?;
        let full = header::header_symbols_with_sync(&symbols, PREAMBLE_BYTES)?;
        gmsk_discriminator(&full, magnitude)
    }
}

#[cfg(test)]
mod tests {
    use super::super::check_sequence;
    use super::*;
    use anyhow::{Result, ensure};

    const GOLDEN_HEADER: &str =
        "0000004449524543542020444952454354202043514351435120204e3043414c4c20204437352027b0";
    const GOLDEN_HEADER_BLOCK: &str = concat!(
        "80d3bccd04c4bf8a0a0ad5cab10b17ebb520b6611f69906d73b92a2b3dc17c3a",
        "ff356086a58271893dd07a0f3a66ac8e3f6e79f6dfe1c8cddef9cee902bd36b5",
        "ea87b3722030959c00ad4608af74b7f19ae40b"
    );
    const GOLDEN_HEADER_SYMBOLS: &str = concat!(
        "00011100101100111101101100110010000000100011111111010101000101010000010100001010",
        "10110101001110001101110100001110100011010111101011010000010001101101100001101111",
        "10001001011000001001101101101100111010011101010101001101010010111100100000110011",
        "11100101110011111111101011000000011001100001101001010100000110001110100100011011",
        "11000000101101011110111100000101110001100110001101010111000111111100011101101001",
        "11100110111111111011100001110001001110110011011110111001111101110011100101110100",
        "00001011110101101100101011010101011111100001110011010100111000000100000011001010",
        "10010011100100000000101101010110001000010000111101010010111011101101100011110101",
        "10010010011111010000"
    );

    fn hex_nibble(byte: u8) -> Result<u8> {
        match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            b'A'..=b'F' => Ok(byte - b'A' + 10),
            _ => anyhow::bail!("invalid hex digit"),
        }
    }

    fn decode_hex(hex: &str) -> Result<Vec<u8>> {
        ensure!(hex.len().is_multiple_of(2), "hex length must be even");
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        for pair in hex.as_bytes().as_chunks::<2>().0 {
            let [high, low] = *pair;
            bytes.push((hex_nibble(high)? << 4) | hex_nibble(low)?);
        }
        Ok(bytes)
    }

    fn bits_to_string(bits: &[bool]) -> String {
        bits.iter()
            .map(|&bit| if bit { '1' } else { '0' })
            .collect()
    }

    #[test]
    fn golden_direct_header_and_symbols_match_mmdvm_reference()
    -> Result<(), Box<dyn std::error::Error>> {
        let call = DirectCall::new("N0CALL", "D75")?;
        let header = call.header_bytes()?;
        assert_eq!(
            header.as_slice(),
            decode_hex(GOLDEN_HEADER)?.as_slice(),
            "header bytes"
        );
        assert_eq!(
            check_sequence(header.get(..39).context("short header")?).as_slice(),
            header.get(39..).context("short CRC")?,
            "PFCS"
        );
        let symbols = call.header_symbols()?;
        assert_eq!(
            bits_to_string(&symbols),
            GOLDEN_HEADER_SYMBOLS,
            "header symbols"
        );
        let block = call.header_block()?;
        assert_eq!(
            block.as_slice(),
            decode_hex(GOLDEN_HEADER_BLOCK)?.as_slice(),
            "header block"
        );
        Ok(())
    }

    #[test]
    fn frame_sync_and_bit_order_match_protocol() -> Result<(), Box<dyn std::error::Error>> {
        let call = DirectCall::new("N0CALL", "D75")?;
        let symbols = call.header_symbols_with_sync()?;
        let preamble = header::bytes_to_bits(&[0xAA]);
        assert_eq!(
            symbols.get(..8).context("short preamble")?,
            preamble.as_slice(),
            "preamble"
        );
        let sync = header::frame_sync_bits();
        assert_eq!(
            bits_to_string(&sync),
            "010101010111011001010000",
            "frame sync literal"
        );
        let start = PREAMBLE_BYTES * 8 - 4;
        let found = symbols
            .get(start..start + sync.len())
            .context("short sync window")?;
        assert_eq!(found, sync.as_slice(), "frame sync");
        let preamble_tail = symbols
            .get(start - 4..start)
            .context("short preamble tail")?;
        assert_eq!(
            preamble_tail,
            sync.get(..4).context("short sync head")?,
            "preamble tail"
        );
        let block = call.header_block()?;
        let block_head = header::bytes_to_bits(&block);
        assert_eq!(
            block_head.get(..4).context("short block head")?,
            sync.get(20..).context("short sync tail")?,
            "block padding"
        );
        Ok(())
    }

    #[test]
    fn slow_data_text_round_trip_and_data_sync() -> Result<(), Box<dyn std::error::Error>> {
        let text = "Hello from the lab!";
        let call = DirectCall::with_text("N0CALL", "D75", text)?;
        let frames = call.slow_data_frames(1)?;
        assert_eq!(
            frames.len(),
            slow::FRAMES_PER_SUPERFRAME,
            "superframe length"
        );
        assert_eq!(
            slow::SILENCE_VOICE,
            [0x9E, 0x8D, 0x32, 0x88, 0x26, 0x1A, 0x3F, 0x61, 0xE8],
            "silence voice literal"
        );
        assert_eq!(slow::DATA_SYNC, [0x55, 0x2D, 0x16], "data sync literal");
        let first = frames.first().context("missing first frame")?;
        assert_eq!(
            first.as_slice(),
            &[
                0x9E, 0x8D, 0x32, 0x88, 0x26, 0x1A, 0x3F, 0x61, 0xE8, 0x55, 0x2D, 0x16
            ],
            "first frame literal"
        );
        let second = frames.get(1).context("missing first text frame")?;
        assert_eq!(
            second.as_slice(),
            &[
                0x9E, 0x8D, 0x32, 0x88, 0x26, 0x1A, 0x3F, 0x61, 0xE8, 0x30, 0x07, 0xF6
            ],
            "first text frame literal"
        );
        let padding = frames.get(9).context("missing padding frame")?;
        assert_eq!(
            padding.as_slice(),
            &[
                0x9E, 0x8D, 0x32, 0x88, 0x26, 0x1A, 0x3F, 0x61, 0xE8, 0x70, 0x4F, 0x93
            ],
            "padding frame literal"
        );
        assert_eq!(
            first.get(9..12).context("short sync frame")?,
            slow::DATA_SYNC.as_slice(),
            "data sync"
        );
        for frame in &frames {
            assert_eq!(
                frame.get(..9).context("short voice")?,
                slow::SILENCE_VOICE.as_slice(),
                "silence voice"
            );
        }
        let mut decoded = [b' '; 20];
        let mut seen = 0_u8;
        for pair in 0..4 {
            let first_index = pair * 2 + 1;
            let second_index = first_index + 1;
            let first = frames.get(first_index).context("missing text frame")?;
            let second = frames.get(second_index).context("missing text frame")?;
            let first_slow: [u8; 3] = first.get(9..12).context("short slow data")?.try_into()?;
            let second_slow: [u8; 3] = second.get(9..12).context("short slow data")?.try_into()?;
            let [tag, first_a, first_b] = slow::scramble_slow(first_slow);
            let [second_a, second_b, second_c] = slow::scramble_slow(second_slow);
            assert!((0x40..=0x43).contains(&tag), "bad text tag");
            let index = usize::from(tag - 0x40);
            let offset = index * 5;
            let block = [first_a, first_b, second_a, second_b, second_c];
            for (slot, byte) in decoded
                .get_mut(offset..offset + 5)
                .context("bad text slot")?
                .iter_mut()
                .zip(block)
            {
                *slot = byte;
            }
            seen |= 1_u8 << index;
        }
        assert_eq!(seen, 0x0F, "all text blocks");
        assert_eq!(std::str::from_utf8(&decoded)?.trim(), text, "decoded text");
        let sync_bits = header::bytes_to_bits(&slow::DATA_SYNC);
        let frame_bits = header::bytes_to_bits(first);
        assert_eq!(
            frame_bits.get(72..96).context("short data sync bits")?,
            sync_bits.as_slice(),
            "data sync bits"
        );
        Ok(())
    }

    #[test]
    fn gmsk_discriminator_shape_and_magnitude() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            SAMPLE_RATE / SYMBOL_RATE,
            u32::try_from(SAMPLES_PER_SYMBOL)?,
            "sample rate"
        );
        let symbols = [false; 40]
            .into_iter()
            .chain([true; 40])
            .collect::<Vec<_>>();
        let samples = gmsk_discriminator(&symbols, 1200)?;
        assert_eq!(
            samples.len(),
            symbols.len() * SAMPLES_PER_SYMBOL,
            "sample count"
        );
        assert!(
            samples
                .iter()
                .all(|&sample| i32::from(sample).abs() <= 1200),
            "magnitude bound"
        );
        let positive = samples
            .get(15 * SAMPLES_PER_SYMBOL..20 * SAMPLES_PER_SYMBOL)
            .context("short positive run")?;
        assert!(
            positive.iter().all(|&sample| sample > 0),
            "bit zero should be positive"
        );
        let negative = samples
            .get(55 * SAMPLES_PER_SYMBOL..60 * SAMPLES_PER_SYMBOL)
            .context("short negative run")?;
        assert!(
            negative.iter().all(|&sample| sample < 0),
            "bit one should be negative"
        );
        let peak = samples
            .iter()
            .map(|&sample| i32::from(sample).abs())
            .max()
            .context("empty samples")?;
        assert!(peak > 1000, "peak should approach magnitude");
        let zero = gmsk_discriminator(&symbols, 0)?;
        assert!(zero.iter().all(|&sample| sample == 0), "zero magnitude");
        assert!(
            gmsk_discriminator(&symbols, -1).is_err(),
            "negative magnitude"
        );
        let silence = silence(480);
        assert_eq!(silence.len(), 480, "silence length");
        assert!(silence.iter().all(|&sample| sample == 0), "silence samples");
        Ok(())
    }

    #[test]
    fn damaged_header_and_crc_control() -> Result<(), Box<dyn std::error::Error>> {
        let call = DirectCall::new("N0CALL", "D75")?;
        let valid = call.header_symbols()?;
        let damaged = call.damaged_header_symbols()?;
        let differences = valid
            .iter()
            .zip(&damaged)
            .filter(|(left, right)| left != right)
            .count();
        assert_eq!(differences, 1, "one damaged symbol");
        let valid_wave = call.header_waveform(1000)?;
        let damaged_wave = call.damaged_header_waveform(1000)?;
        assert_eq!(
            valid_wave.len(),
            damaged_wave.len(),
            "damaged waveform length"
        );
        assert_ne!(valid_wave, damaged_wave, "damaged waveform differs");
        let header = call.header_bytes()?;
        let mut corrupted = header;
        if let Some(slot) = corrupted.get_mut(27) {
            *slot ^= 1;
        }
        let expected = check_sequence(corrupted.get(..39).context("short header")?);
        let stored = corrupted.get(39..).context("short CRC")?;
        assert_ne!(
            expected.as_slice(),
            stored,
            "CRC should detect a changed byte"
        );
        Ok(())
    }

    #[test]
    fn waveform_contains_header_slow_data_and_end_sync() -> Result<(), Box<dyn std::error::Error>> {
        let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
        let symbols = call.waveform_symbols()?;
        let header_symbols = call.header_symbols_with_sync()?;
        let slow_symbols = call.slow_data_symbols(SUPERFRAMES)?;
        let end_bytes = slow::end_sync_bytes();
        assert_eq!(
            end_bytes.len(),
            slow::END_SYNC.len() * slow::END_SYNC_REPEATS,
            "end sync length"
        );
        assert_eq!(
            end_bytes
                .get(..slow::END_SYNC.len())
                .context("short end sync")?,
            &[0x55, 0x55, 0x55, 0x55, 0xC8, 0x7A],
            "end sync literal"
        );
        let end_symbols = header::bytes_to_bits(&end_bytes);
        assert_eq!(
            symbols.len(),
            header_symbols.len() + slow_symbols.len() + end_symbols.len(),
            "waveform symbol length"
        );
        assert_eq!(
            symbols
                .get(..header_symbols.len())
                .context("short header symbols")?,
            header_symbols.as_slice(),
            "header prefix"
        );
        assert_eq!(
            symbols
                .get(header_symbols.len()..header_symbols.len() + slow_symbols.len())
                .context("short slow symbols")?,
            slow_symbols.as_slice(),
            "slow data middle"
        );
        assert_eq!(
            symbols
                .get(header_symbols.len() + slow_symbols.len()..)
                .context("short end symbols")?,
            end_symbols.as_slice(),
            "end sync suffix"
        );
        let samples = call.waveform(1000)?;
        assert_eq!(
            samples.len(),
            symbols.len() * SAMPLES_PER_SYMBOL,
            "waveform sample count"
        );
        let header_samples = call.header_waveform(1000)?;
        assert_eq!(header_symbols.len(), 808, "header symbol count");
        assert_eq!(header_samples.len(), 8080, "header sample count");
        assert_eq!(
            header_samples.len(),
            header_symbols.len() * SAMPLES_PER_SYMBOL,
            "header waveform covers every symbol"
        );
        let block_bits = header::bytes_to_bits(&call.header_block()?);
        assert_eq!(
            block_bits.len(),
            header::BLOCK_BYTES * 8,
            "header block bit count"
        );
        assert_eq!(
            header_symbols
                .get(header_symbols.len() - block_bits.len()..)
                .context("short header block tail")?,
            block_bits.as_slice(),
            "header block tail"
        );
        let fec_bits = call.header_symbols()?;
        assert_eq!(
            header_symbols
                .get(header_symbols.len() - header::FEC_BITS..)
                .context("short FEC tail")?,
            fec_bits.as_slice(),
            "all FEC tail bits"
        );
        let voice_bits = header::bytes_to_bits(&slow::SILENCE_VOICE);
        assert_eq!(
            slow_symbols
                .get(..voice_bits.len())
                .context("short voice bits")?,
            voice_bits.as_slice(),
            "first voice bits"
        );
        assert_eq!(
            symbols
                .get(header_symbols.len()..header_symbols.len() + 1)
                .context("short first voice symbol")?,
            voice_bits.get(..1).context("short first voice bit")?,
            "first voice symbol follows the header"
        );
        let no_text = DirectCall::new("N0CALL", "D75")?;
        assert!(!no_text.waveform(800)?.is_empty(), "no-text waveform");
        Ok(())
    }

    #[test]
    fn invalid_pfcs_header_is_correct_fec_with_bad_checksum()
    -> Result<(), Box<dyn std::error::Error>> {
        let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
        let valid = call.header_bytes()?;
        let invalid = call.invalid_pfcs_header_bytes()?;
        assert_eq!(
            valid.get(..39).context("short valid header")?,
            invalid.get(..39).context("short invalid header")?,
            "only PFCS bytes should differ"
        );
        let differences: Vec<_> = valid
            .iter()
            .zip(&invalid)
            .enumerate()
            .filter(|(_, (left, right))| left != right)
            .collect();
        assert_eq!(differences.len(), 1, "one stored PFCS byte changed");
        let &(index, (left, right)) = differences.first().context("missing PFCS change")?;
        assert!(
            matches!(index, 39 | 40),
            "changed byte {index} is outside PFCS"
        );
        assert_eq!(
            (*left ^ *right).count_ones(),
            1,
            "exactly one PFCS bit should change"
        );
        assert_eq!(
            check_sequence(valid.get(..39).context("short valid fields")?).as_slice(),
            valid.get(39..).context("short valid PFCS")?,
            "valid PFCS"
        );
        assert_ne!(
            check_sequence(invalid.get(..39).context("short invalid fields")?).as_slice(),
            invalid.get(39..).context("short invalid PFCS")?,
            "invalid PFCS should fail the checksum"
        );
        let valid_symbols = call.header_symbols()?;
        let invalid_symbols = call.invalid_pfcs_header_symbols()?;
        assert_eq!(
            invalid_symbols,
            header::header_symbols(&invalid),
            "invalid header should still use the normal FEC"
        );
        let symbol_differences = valid_symbols
            .iter()
            .zip(&invalid_symbols)
            .filter(|(left, right)| left != right)
            .count();
        assert!(
            symbol_differences > 1,
            "CRC bit should affect multiple FEC symbols"
        );
        let damaged = call.damaged_header_symbols()?;
        let damaged_differences = valid_symbols
            .iter()
            .zip(&damaged)
            .filter(|(left, right)| left != right)
            .count();
        assert_eq!(
            damaged_differences, 1,
            "existing damaged fixture is one correctable symbol"
        );
        let valid_wave = call.waveform(1200)?;
        let invalid_wave = call.invalid_pfcs_waveform(1200)?;
        assert_eq!(
            valid_wave.len(),
            invalid_wave.len(),
            "invalid PFCS waveform length"
        );
        assert_ne!(valid_wave, invalid_wave, "invalid PFCS waveform differs");
        assert_eq!(
            valid_wave.get(..1200).context("short valid preamble")?,
            invalid_wave.get(..1200).context("short invalid preamble")?,
            "preamble prefix should match"
        );
        let valid_header_wave = call.header_waveform(1200)?;
        let invalid_header_wave = call.invalid_pfcs_header_waveform(1200)?;
        assert_eq!(
            valid_header_wave.len(),
            8080,
            "valid header waveform length"
        );
        assert_eq!(
            invalid_header_wave.len(),
            8080,
            "invalid PFCS header waveform length"
        );
        assert_eq!(
            valid_header_wave
                .get(..1200)
                .context("short valid header preamble")?,
            invalid_header_wave
                .get(..1200)
                .context("short invalid header preamble")?,
            "header preamble prefix should match"
        );
        assert_ne!(
            valid_header_wave, invalid_header_wave,
            "invalid PFCS header waveform matches valid"
        );
        Ok(())
    }

    #[test]
    fn direct_call_validation() -> Result<(), Box<dyn std::error::Error>> {
        let _error = DirectCall::new("n0call", "D75")
            .err()
            .context("lowercase source")?;
        let _error = DirectCall::new("N0CALL", "TOOLONG")
            .err()
            .context("long suffix")?;
        let _error = DirectCall::with_text("N0CALL", "D75", "")
            .err()
            .context("empty text")?;
        let _error = DirectCall::with_text("N0CALL", "D75", " leading")
            .err()
            .context("leading space")?;
        Ok(())
    }
}
