// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Stream the drained mono samples to a new RIFF WAV. Playback gain is
//! optional and never changes the guest or the raw serial trace digest.

use super::{Block, Plan, Radio, Transmit};
use anyhow::{Context as _, Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};
use thd75_emu::dsp::{receiver_pcm16, serial_pcm};

const HALF_SCALE: u32 = 1 << 30;

impl Plan {
    // PCM32, 24 mono samples per block. RIFF's 32-bit length field
    // must also hold the 36 bytes between the RIFF and data payloads.
    pub(in crate::dsp) fn wave_size(&self) -> Result<u32> {
        let count: u32 = self.0.iter().map(|phase| phase.count).sum();
        count
            .checked_mul(96)
            .filter(|&bytes| bytes <= u32::MAX - 36)
            .context("DSP recording exceeds the RIFF size limit")
    }

    pub(in crate::dsp) fn wave(
        &self,
        radio: &Radio,
        destination: &Path,
        normalize: bool,
    ) -> Result<()> {
        record(destination, self.wave_size()?, normalize, |wav| {
            self.run(radio, "", None, |block| wav.append(&block.output))
        })
    }
}

// Place the signed input in the high half of one serial word. The other
// five channels and unused rows of the last block stay silent.
fn input_block(band: char, samples: &[[u8; 2]]) -> [u32; 144] {
    let mut input = [0; 144];
    for (row, &[lo, hi]) in input.as_chunks_mut::<6>().0.iter_mut().zip(samples) {
        let lane = if band == 'A' {
            &mut row[0]
        } else {
            &mut row[3]
        };
        *lane = u32::from_le_bytes([0, 0, lo, hi]);
    }
    input
}

// Pad to the next complete row group, then request a fixed tail. This
// observes both DMA banks and part of the filter decay without resetting
// the current receiver or trying to guess when its output will be silent.
pub(in crate::dsp) fn live(
    radio: &mut Radio,
    band: char,
    input: &[u8],
    destination: &Path,
) -> Result<()> {
    const TAIL: u32 = 32;
    let samples = receiver_pcm16(input)?;
    let count = u32::try_from(samples.len())?;
    let blocks = count.div_ceil(24);
    let padding = blocks * 24 - count;
    let mut tx = Transmit::default();
    record(destination, (blocks + TAIL) * 96, true, |wav| {
        let tail = std::iter::repeat_n(&[][..], usize::try_from(TAIL)?);
        for chunk in samples.chunks(24).chain(tail) {
            let output = radio.dsp_input(&input_block(band, chunk))?;
            tx.update(&output);
            wav.append(&output)?;
        }
        Ok(())
    })?;
    eprintln!(
        "Live DSP band {band}  {count} input samples  {padding} padded  {blocks} blocks + {TAIL} tail  {}",
        tx.finish()
    );
    Ok(())
}

struct Recording<'a> {
    file: BufWriter<&'a mut File>,
    peak: u32,
    energy: f64,
    written: u32,
}

impl Recording<'_> {
    fn append(&mut self, output: &[u32; 96]) -> Result<()> {
        let mut bytes = [0; 96];
        for (target, sample) in bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(serial_pcm(output))
        {
            self.peak = self.peak.max(sample.unsigned_abs());
            let level = f64::from(sample);
            self.energy = level.mul_add(level, self.energy);
            *target = sample.to_le_bytes();
        }
        self.file.write_all(&bytes)?;
        self.written += 96;
        Ok(())
    }
}

fn record(
    destination: &Path,
    size: u32,
    normalize: bool,
    render: impl FnOnce(&mut Recording<'_>) -> Result<()>,
) -> Result<()> {
    let rate = Block::PCM_RATE;
    let mut peak = 0;
    let mut energy = 0.0;
    crate::save_with(destination, normalize, |file| {
        let mut output = BufWriter::new(&mut *file);
        output.write_all(b"RIFF")?;
        output.write_all(&(size + 36).to_le_bytes())?;
        output.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
        output.write_all(&rate.to_le_bytes())?;
        output.write_all(&(4 * rate).to_le_bytes())?;
        output.write_all(b"\x04\0\x20\0data")?;
        output.write_all(&size.to_le_bytes())?;
        let mut wav = Recording {
            file: output,
            peak: 0,
            energy: 0.0,
            written: 0,
        };
        render(&mut wav)?;
        ensure!(wav.written == size, "incorrect WAV payload size");
        wav.file.flush()?;
        peak = wav.peak;
        energy = wav.energy;
        drop(wav);
        if normalize {
            scale(file, size, peak)?;
        }
        Ok(())
    })?;
    let samples = size / 4;
    let level = if peak == 0 {
        "silent".to_owned()
    } else {
        let rms = (energy / f64::from(samples)).sqrt();
        let db = 20.0 * (rms / f64::from(1_u32 << 31)).log10();
        format!("raw RMS {db:.2} dBFS")
    };
    eprintln!(
        "Serial TX column 0  {samples} mono PCM32 samples at {rate} Hz (modeled)  raw peak {peak}  {level}"
    );
    if normalize {
        let target = if peak == 0 { 0 } else { HALF_SCALE };
        eprintln!("Normalized playback  output peak {target}");
    }
    Ok(())
}

// Use one gain for the entire recording, including the delayed DMA tail.
// Adjust the file through the original handle in fixed-size chunks so no
// second execution, temporary file or full recording in memory is needed.
fn scale(file: &mut (impl Read + Write + Seek), mut size: u32, peak: u32) -> Result<()> {
    if peak == 0 || peak == HALF_SCALE {
        return Ok(());
    }
    let mut buffer = [0; 8192];
    let mut offset = 44;
    while size != 0 {
        let count = size.min(u32::try_from(buffer.len())?);
        let bytes = buffer
            .get_mut(..usize::try_from(count)?)
            .context("invalid WAV chunk")?;
        let _ = file.seek(SeekFrom::Start(offset))?;
        file.read_exact(bytes)?;
        for word in bytes.as_chunks_mut::<4>().0 {
            let sample = i64::from(i32::from_le_bytes(*word));
            let scaled = sample * i64::from(HALF_SCALE) / i64::from(peak);
            *word = i32::try_from(scaled)?.to_le_bytes();
        }
        let _ = file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)?;
        offset += u64::from(count);
        size -= count;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn check(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    #[test]
    fn input_places_signed_words_in_one_column_and_pads_the_rest()
    -> Result<(), Box<dyn std::error::Error>> {
        let samples = [i16::MIN, 1, -1].map(i16::to_le_bytes);
        let mut expected = [0; 144];
        expected[0] = 0x8000_0000;
        expected[6] = 0x0001_0000;
        expected[12] = 0xffff_0000;
        check(
            input_block('A', &samples) == expected,
            "column A input block mismatch",
        )?;
        expected.rotate_right(3);
        check(
            input_block('B', &samples) == expected,
            "column B input block mismatch",
        )?;
        Ok(())
    }

    #[test]
    fn playback_handles_silence_and_full_negative_range() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut file = Cursor::new([0; 44 + 96]);
        scale(&mut file, 96, 0)?;
        assert_eq!(file.get_ref(), &[0; 44 + 96]);
        file.get_mut()[44..48].copy_from_slice(&i32::MIN.to_le_bytes());
        scale(&mut file, 96, i32::MIN.unsigned_abs())?;
        assert_eq!(&file.get_ref()[44..48], &(i32::MIN / 2).to_le_bytes());
        Ok(())
    }
}
