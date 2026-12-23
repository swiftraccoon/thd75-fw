// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Receive analysis in one-second windows. Indexing comes from `DATA_00E0`.
//! Sample timing, thresholds and waveform models are host choices.

use crate::{Radio, Tone};
use anyhow::{Context as _, Result, ensure};
use std::f64::consts::TAU;

mod monitor;
mod wav;
pub use monitor::{AudioGate, AudioSpan, MonitoredAudio};

/// Byte limit including RIFF headers and metadata. Read one extra byte
/// when loading an untrusted file so oversized inputs are rejected.
pub const MAX_WAV_BYTES: u64 = 16 * 1024 * 1024;

/// Borrow the little-endian signed PCM16 samples of a mono WAV
/// for [live DSP input](crate::Radio::dsp_input). A clip can be
/// shorter than the one-second window used for tone detection.
///
/// # Errors
///
/// Rejects malformed or empty audio, files above [`MAX_WAV_BYTES`],
/// and rates other than the emulator's [`super::Block::PCM_RATE`].
pub fn receiver_pcm16(data: &[u8]) -> Result<&[[u8; 2]]> {
    let (bytes, rate) = wav::read(data)?;
    ensure!(
        !bytes.is_empty() && rate == super::Block::PCM_RATE,
        "expected nonempty mono PCM16 at {} Hz",
        super::Block::PCM_RATE
    );
    Ok(bytes.as_chunks::<2>().0)
}

const RATE: u32 = 8000;
const CTCSS: usize = 0x48fe0;
const DCS: usize = 0x48e40;
const BITS: u32 = 23;
const PHASES: u32 = 8;

pub(super) struct Tables {
    ctcss: [u16; 50],
    dcs: [u32; 104],
}

// Each stock 23-bit DCS word divides by the same binary polynomial.
// Check parity too, since high-bit corruption leaves the label unchanged.
fn valid_dcs(mut word: u32) -> bool {
    if word >> BITS != 0 || word & 0xe00 != 0x800 {
        return false;
    }
    for bit in (11..BITS).rev() {
        if word & (1 << bit) != 0 {
            word ^= 0xc75 << (bit - 11);
        }
    }
    word == 0
}

impl Tables {
    pub(super) fn read(data: &[u8]) -> Result<Self> {
        let mut tables = Self {
            ctcss: [0; 50],
            dcs: [0; 104],
        };
        for (entry, offset) in tables.ctcss.iter_mut().zip((CTCSS..).step_by(2)) {
            *entry = u16::from_le_bytes(super::field(data, offset)?);
        }
        for (entry, offset) in tables.dcs.iter_mut().zip((DCS..).step_by(4)) {
            *entry = super::word(data, offset)?;
            ensure!(
                valid_dcs(*entry),
                "invalid V1.03 DCS word at DSP file offset {offset:#x}"
            );
        }
        ensure!(
            tables.ctcss.iter().all(|v| (600..=2600).contains(v))
                && tables.ctcss.windows(2).all(|w| matches!(w,[a,b] if a < b)),
            "invalid V1.03 CTCSS table"
        );
        ensure!(
            tables
                .dcs
                .windows(2)
                .all(|w| matches!(w,[a,b] if a & 511 < b & 511)),
            "invalid V1.03 DCS table"
        );
        Ok(tables)
    }

    // The first 20-byte label of each ARM pair. Include the location
    // and the expected value for each mismatch without printing raw
    // overlay bytes to the user's terminal.
    pub(super) fn label_mismatches(&self, firmware: &[u8]) -> Vec<String> {
        self.ctcss
            .iter()
            .map(|v| {
                format!(
                    "{}.{:<width$}Hz\0",
                    v / 10,
                    v % 10,
                    width = if *v < 1000 { 3 } else { 2 }
                )
            })
            .chain(self.dcs.iter().map(|v| format!("{:03o}\0", v & 511)))
            .zip((0x4ff8..).step_by(40))
            .enumerate()
            .filter_map(|(index, (label, at))| {
                if firmware
                    .get(at..)
                    .is_some_and(|s| s.starts_with(label.as_bytes()))
                {
                    return None;
                }
                let (family, slot) = if index < 50 {
                    ("CTCSS", index)
                } else {
                    ("DCS", index - 50)
                };
                let expected = label.trim_end_matches('\0');
                Some(format!(
                    "  {family} #{slot} expects {expected:?} at FIRMWARE +{at:#x}"
                ))
            })
            .collect()
    }

    fn detect(&self, samples: &[f64], rate: u32) -> Result<Tone> {
        let n = f64::from(rate);
        let dc = samples.iter().sum::<f64>() / n;
        let centered = samples.iter().map(|s| s - dc).collect::<Vec<_>>();
        let energy = centered.iter().map(|s| s * s).sum::<f64>();
        if energy < n * 16.0_f64.powi(2) {
            return Ok(Tone::Off);
        }
        if let Some(index) = self.detect_dcs(&centered, rate, energy) {
            return Ok(Tone::Dcs(index.try_into()?));
        }
        let window = centered
            .iter()
            .zip(0..rate)
            .map(|(s, i)| s * (1.0 - (TAU * f64::from(i) / n).cos()))
            .collect::<Vec<_>>();
        let mut best = (0, 0.0);
        let mut second: f64 = 0.0;
        for (index, &frequency) in self.ctcss.iter().enumerate() {
            let power = goertzel(&window, n, f64::from(frequency) / 10.0);
            if power > best.1 {
                second = best.1;
                best = (index, power);
            } else {
                second = second.max(power);
            }
        }
        // Compare neighboring bins as well as the code list. A strong
        // off-grid sine must not open the nearest tone gate.
        let hz = f64::from(*self.ctcss.get(best.0).context("missing tone")?) / 10.0;
        if best.1 * 2.0 >= n * energy * 0.01
            && best.1 > 3.0 * second
            && best.1 > goertzel(&window, n, hz - 1.0)
            && best.1 > goertzel(&window, n, hz + 1.0)
        {
            return Ok(Tone::Ctcss(best.0.try_into()?));
        }
        Ok(Tone::Off)
    }

    fn detect_dcs(&self, samples: &[f64], rate: u32, energy: f64) -> Option<usize> {
        // Integrate once into 8 bins per bit. Try every bit phase,
        // require a complete cyclic match and reject weak correlations.
        let mut bins = [0.0; (BITS * PHASES) as usize];
        for (value, i) in samples.iter().zip(0..rate) {
            let bin = phase(i, rate);
            *bins.get_mut(bin as usize)? += value;
        }
        for _ in 0..PHASES {
            let mut strength = 0.0;
            let mut symbol = 0;
            for (slot, group) in bins.as_chunks::<{ PHASES as usize }>().0.iter().enumerate() {
                let bit = group.iter().sum::<f64>();
                strength += bit.abs();
                symbol |= u32::from(bit > 0.0) << slot;
            }
            if strength * strength >= energy * f64::from(rate) * 0.5 {
                for _ in 0..BITS {
                    if let Some(i) = self.dcs.iter().position(|&v| v == symbol) {
                        return Some(i);
                    }
                    symbol = (symbol >> 1) | ((symbol & 1) << (BITS - 1));
                }
            }
            bins.rotate_left(1);
        }
        None
    }
}

// Normal polarity, low bit first, ideal 134.4 symbols per second.
// At 48 kHz the numerator stays below 517 million.
const fn phase(i: u32, rate: u32) -> u32 {
    (i * 1344 * PHASES / (10 * rate)) % (BITS * PHASES)
}

fn goertzel(samples: &[f64], rate: f64, hz: f64) -> f64 {
    let coeff = 2.0 * (TAU * hz / rate).cos();
    let (mut prev, mut prior) = (0.0, 0.0);
    for value in samples {
        (prev, prior) = (coeff.mul_add(prev, value - prior), prev);
    }
    prev.mul_add(prev, prior * coeff.mul_add(-prev, prior))
}

impl Radio {
    /// Look up a raw station tone index in the current DSP image.
    /// Returns a frequency in Hz, a three-digit octal DCS code or "off".
    ///
    /// ```no_run
    /// # fn demo(radio:&thd75_emu::Radio) -> anyhow::Result<()> {
    /// let ctcss = radio.test_ctcss(885)?;
    /// assert_eq!(radio.tone_label(ctcss)?, "88.5 Hz");
    /// let dcs = radio.test_dcs(0o023)?;
    /// assert_eq!(radio.tone_label(dcs)?, "023");
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects unsupported indices and malformed tone tables.
    pub fn tone_label(&self, tone: Tone) -> Result<String> {
        let tables = Tables::read(&self.images.dsp)?;
        Ok(match tone {
            Tone::Off => "off".into(),
            Tone::Ctcss(i) => {
                let freq = tables
                    .ctcss
                    .get(usize::from(i))
                    .context("unknown CTCSS index")?;
                format!("{}.{} Hz", freq / 10, freq % 10)
            }
            Tone::Dcs(i) => {
                let code = tables
                    .dcs
                    .get(usize::from(i))
                    .context("unknown DCS index")?;
                format!("{:03o}", code & 511)
            }
        })
    }

    /// Detect a synthesized sine in tenths of a Hz, using the DSP image
    /// as the frequency reference. Returns [no tone](Tone::Off) for an
    /// off-grid sine. No time elapses in the guest. See [`Self::tone_label`].
    ///
    /// # Errors
    ///
    /// Requires 60.0 through 260.0 Hz and well-formed tone tables.
    pub fn test_ctcss(&self, tenths: u16) -> Result<Tone> {
        ensure!(
            (600..=2600).contains(&tenths),
            "expected 600–2600 tenths of a Hz"
        );
        let step = TAU * f64::from(tenths) / (10.0 * f64::from(RATE));
        let samples = (0..RATE)
            .map(|i| (step * f64::from(i)).sin() * 8192.0)
            .collect::<Vec<_>>();
        Tables::read(&self.images.dsp)?.detect(&samples, RATE)
    }

    /// Generate a repeating DCS word from the DSP image and analyze its
    /// ideal two-level baseband waveform. Pass the **numeric** code,
    /// for example `0o023` for table index zero. See [`Self::tone_label`].
    ///
    /// # Errors
    ///
    /// Rejects absent codes or invalid tone tables.
    pub fn test_dcs(&self, code: u16) -> Result<Tone> {
        let tables = Tables::read(&self.images.dsp)?;
        let word = tables
            .dcs
            .iter()
            .find(|&&v| v & 511 == u32::from(code))
            .context("unknown DCS code")?;
        let samples = (0..RATE)
            .map(|i| {
                if word & (1 << (phase(i, RATE) / PHASES)) == 0 {
                    -8192.0
                } else {
                    8192.0
                }
            })
            .collect::<Vec<_>>();
        tables.detect(&samples, RATE)
    }

    /// Classify the first second of demodulated, mono PCM16 audio.
    /// The station level is independent and remains caller supplied.
    /// The host detector does not modify the guest.
    ///
    /// ```no_run
    /// # fn receive(radio:&mut thd75_emu::Radio, wav:&[u8]) -> anyhow::Result<()> {
    /// use thd75_emu::Station;
    /// let tone = radio.analyze_wav(wav)?;
    /// radio.set_station(Station {hz:144_000_000, level:128, tone, name:"Clip".into()})?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires a complete RIFF/WAVE file up to [`MAX_WAV_BYTES`] at
    /// 8–48 kHz, at least one second of audio and valid DSP tone tables.
    pub fn analyze_wav(&self, data: &[u8]) -> Result<Tone> {
        let (samples, rate) = wav::decode(data)?;
        Tables::read(&self.images.dsp)?.detect(&samples, rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn wave(rate: u32, samples: impl Iterator<Item = i16>) -> Result<Vec<u8>> {
        let pcm = samples.flat_map(i16::to_le_bytes).collect::<Vec<_>>();
        let mut file = b"RIFF\0\0\0\0WAVEJUNK\x01\0\0\0X\0fmt \x10\0\0\0\x01\0\x01\0".to_vec();
        file.extend(rate.to_le_bytes());
        file.extend((2 * rate).to_le_bytes());
        file.extend(b"\x02\0\x10\0data");
        file.extend(u32::try_from(pcm.len())?.to_le_bytes());
        file.extend(pcm);
        let size = u32::try_from(file.len() - 8)?;
        file.get_mut(4..8)
            .context("missing RIFF size")?
            .copy_from_slice(&size.to_le_bytes());
        Ok(file)
    }

    #[test]
    fn receiver_pcm16_requires_the_modeled_rate_but_accepts_short_inputs()
    -> Result<(), Box<dyn std::error::Error>> {
        let samples = [i16::MIN, 1, -1];
        let input = wave(48_000, samples.into_iter())?;
        assert_eq!(receiver_pcm16(&input)?, samples.map(i16::to_le_bytes));
        for invalid in [
            wave(8_000, samples.into_iter())?,
            wave(48_000, std::iter::empty())?,
            wave(24_000, samples.into_iter())?,
        ] {
            assert!(
                receiver_pcm16(&invalid).is_err(),
                "accepted invalid recording"
            );
        }
        Ok(())
    }

    #[test]
    fn dcs_parity_covers_the_entire_word() -> Result<(), Box<dyn std::error::Error>> {
        let code = 0x76_3813_u32;
        assert!(valid_dcs(code), "DCS 023 failed validation");
        for bit in 0..32 {
            let mask = 1_u32.checked_shl(bit).ok_or("DCS bit shift overflow")?;
            assert!(!valid_dcs(code ^ mask), "missed DCS error in bit {bit}");
        }
        Ok(())
    }

    #[test]
    fn reject_short_and_unsupported_wave_files() -> Result<(), Box<dyn std::error::Error>> {
        for (rate, length) in [(8000, 7999), (7999, 8000), (48001, 48001)] {
            assert!(
                wav::decode(&wave(rate, std::iter::repeat_n(1, length))?).is_err(),
                "accepted {rate} Hz, {length} samples"
            );
        }
        let input = wave(8000, std::iter::repeat_n(0, 8000))?;
        for (offset, value) in [
            (0, 0),
            (4, 0),
            (16, 0xff),
            (30, 3),
            (32, 2),
            (38, 0),
            (42, 4),
            (44, 24),
            (50, 0),
        ] {
            let mut invalid = input.clone();
            *invalid.get_mut(offset).context("short fixture")? = value;
            assert!(
                wav::decode(&invalid).is_err(),
                "accepted invalid WAV byte at {offset}"
            );
        }
        Ok(())
    }

    #[test]
    fn first_second_handles_dc_noise_and_arbitrary_phase() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut table = Tables {
            ctcss: [1000; 50],
            dcs: [0x76_3813; 104],
        };
        table.ctcss[8] = 885;
        table.ctcss[9] = 915;
        for rate in [8000_u32, 44100, 48000] {
            // Independently synthesize a phase shifted 88.5 Hz square
            // wave with DC, higher harmonics and a 1 kHz interferer.
            let pcm = (0..2 * rate).map(|i| {
                if i >= rate {
                    return 0;
                }
                let sign = if (177 * i + rate / 3) / rate % 2 == 0 {
                    1
                } else {
                    -1
                };
                let noise = if (2000 * i / rate) % 2 == 0 { 1 } else { -1 };
                3000 + sign * 1000 + noise * 3000
            });
            let (samples, actual) = wav::decode(&wave(rate, pcm)?)?;
            assert_eq!(actual, rate);
            assert_eq!(table.detect(&samples, rate)?, Tone::Ctcss(8));
            assert_eq!(table.detect(&vec![9000.0; rate as usize], rate)?, Tone::Off);
            let dcs = (0..rate).map(|i| {
                let index = ((i + 137) * 672 / (rate * 5)) % 23;
                if 0x76_3813 & (1 << index) == 0 {
                    -1000
                } else {
                    1000
                }
            });
            let (samples, actual) = wav::decode(&wave(rate, dcs)?)?;
            assert_eq!(table.detect(&samples, actual)?, Tone::Dcs(0));
        }
        Ok(())
    }
}
