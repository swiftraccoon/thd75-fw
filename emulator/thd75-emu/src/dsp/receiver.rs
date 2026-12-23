// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Serial data and gate observations from the paired V1.03 receiver.

use crate::images;
use sha2::{Digest as _, Sha256};

/// Extract signed audio samples from the first word of each serial TX row.
///
/// V1.03 interleaves lanes 6, 8, 7 and 9 at `0x11818E80`. The final
/// floating-point conversion for lane 6 scales by 2³¹ before converting
/// to signed words. Keep all 32 bits, including quiet filter tails.
/// No gain, normalization or additional squelch is applied.
#[must_use]
pub fn serial_pcm(output: &[u32; 96]) -> [i32; 24] {
    let mut samples = [0; 24];
    for (sample, &[word, ..]) in samples.iter_mut().zip(output.as_chunks::<4>().0) {
        *sample = word.cast_signed();
    }
    samples
}

/// Incremental SHA-256 for long receiver traces. Use separate instances
/// for serial output and control events to compare them independently.
#[derive(Debug, Default)]
pub struct BlockDigest(Sha256);

impl BlockDigest {
    /// Include every serial TX word in little-endian order, including
    /// the three columns excluded from [mono playback](serial_pcm).
    pub fn update_tx(&mut self, output: &[u32; 96]) {
        for word in output {
            self.0.update(word.to_le_bytes());
        }
    }

    /// Include timing, gate, squelch and the command observation for one
    /// block. A wrapped command sequence of zero differs from no command.
    pub fn update_status(&mut self, block: &Block) {
        self.0.update(block.number.to_le_bytes());
        self.0.update(block.tick.to_le_bytes());
        self.0.update([
            u8::from(block.gate),
            u8::from(block.squelch),
            u8::from(block.command.is_some()),
            block.command.unwrap_or_default(),
        ]);
    }

    /// Return the lowercase hexadecimal digest of the accumulated data.
    #[must_use]
    pub fn finish(self) -> String {
        images::hex(&self.0.finalize())
    }
}

/// One [receiver step](super::Receiver::step). The serial port drains
/// the old buffer before the guest computes this block's new samples.
/// A closed gate and nonzero output can therefore occur together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// DSP audio blocks since Home. The interactive trace begins at +91.
    pub number: u32,
    /// ARM tick at the end of the block, starting at tick 110.
    pub tick: u32,
    /// The DSP permits band A's mix samples to survive the final clear.
    pub gate: bool,
    /// The DSP sees open squelch in the most recent ARM level word.
    pub squelch: bool,
    /// Sequence of the ARM command acknowledged on IRQ 29, if any.
    pub command: Option<u8>,
    /// Serial TX words drained by EDMA in order, 24 rows of four words.
    pub output: [u32; 96],
}

impl Block {
    pub(crate) const BLOCKS_PER_TICK: u32 = 20;

    /// Playback rate for [`Self::pcm`], in Hz. `McASP` divides the external
    /// 12.288 MHz clock by four and sends two 32-bit slots per row.
    /// Each 10 ms ARM tick therefore spans 20 banks of 24 rows.
    pub const PCM_RATE: u32 = Self::BLOCKS_PER_TICK * 24 * crate::rtc::TICKS_PER_SECOND;

    /// Signed 32-bit mono samples from serial TX column 0. See [`serial_pcm`].
    #[must_use]
    pub fn pcm(&self) -> [i32; 24] {
        serial_pcm(&self.output)
    }

    /// SHA-256 over all drained words in little-endian order. Timing and
    /// gate metadata are excluded. See [`crate::Radio::dsp_receiver`].
    #[must_use]
    pub fn digest(blocks: &[Self]) -> String {
        let mut hash = BlockDigest::default();
        for block in blocks {
            hash.update_tx(&block.output);
        }
        hash.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_preserves_drained_words_after_the_gate_closes() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut block = Block {
            number: 110,
            tick: 112,
            gate: false,
            squelch: true,
            command: Some(30),
            output: [0xdead_beef; 96],
        };
        let mut samples = [0_i32; 24];
        samples
            .get_mut(..6)
            .ok_or("short PCM sample buffer")?
            .copy_from_slice(&[i32::MIN, -1, 0, 1, 0x1234_5678, i32::MAX]);
        *samples.get_mut(23).ok_or("short PCM sample buffer")? = -123;
        for ([first, ..], value) in block.output.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
            *first = value.cast_unsigned();
        }
        assert_eq!(Block::PCM_RATE, 48_000);
        assert_eq!(block.pcm(), samples);
        let mut other = block.clone();
        *other.output.get_mut(95).ok_or("short TX output")? = 0;
        assert_eq!(block.pcm(), other.pcm());
        let mut hash = BlockDigest::default();
        hash.update_tx(&block.output);
        hash.update_tx(&other.output);
        assert_eq!(hash.finish(), Block::digest(&[block, other]));
        Ok(())
    }
}
