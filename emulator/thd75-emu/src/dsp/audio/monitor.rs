// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Host-side audio gating over actual guest receiver states. Feed one
//! simulated tick at a time so changes during a clip remain audible.

use super::{MAX_WAV_BYTES, RATE, Tables, wav};
use crate::{DstarReport, Radio, Station, TICKS_PER_SECOND, Tone, machine::num, panel};
use anyhow::{Context as _, Result, ensure};

const FRAME_BYTES: usize = 320;

mod archive;

/// The first receiver condition that muted a span, or an open gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioGate {
    /// The selected receiver is tuned elsewhere.
    Away,
    /// The simulated station is absent or the guest squelch is closed.
    Squelch,
    /// A tone request is blocked or has no affirmative response yet.
    Tone,
    /// The displayed mode is outside analog FM or the DV call ended.
    Mode,
    /// Unmodified PCM passes through.
    Open,
}

/// Consecutive audio samples sharing a detector result and guest gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioSpan {
    /// Zero-based, inclusive sample offset in the original recording.
    pub start: u32,
    /// Exclusive sample offset.
    pub end: u32,
    /// Host detector result for analog and `None` for decoded DV.
    pub tone: Option<Tone>,
    /// Why the samples passed through or were muted.
    pub gate: AudioGate,
}

/// A local receive interval. See [`Radio::monitor_wav`] and
/// [`DstarReport::monitor_pcm`] for examples. PCM remains on the host.
#[derive(Debug)]
pub struct MonitoredAudio {
    /// Sample rate in Hz.
    pub rate: u32,
    /// Total number of mono samples, including silence.
    pub samples: u32,
    /// Number of guest timer ticks advanced during the interval.
    pub ticks: u32,
    /// Ordered runs covering every sample, including muted runs.
    pub spans: Vec<AudioSpan>,
    /// Complete PCM16 mono WAV bytes, with all source metadata removed.
    pub wav: Vec<u8>,
}

impl MonitoredAudio {
    fn new(rate: u32, pcm: &[u8]) -> Result<Self> {
        let size = u32::try_from(pcm.len())?;
        let mut wav = Vec::with_capacity(44 + pcm.len());
        wav.extend(b"RIFF");
        wav.extend((size + 36).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend(rate.to_le_bytes());
        wav.extend((2 * rate).to_le_bytes());
        wav.extend(b"\x02\0\x10\0data");
        wav.extend(size.to_le_bytes());
        wav.extend(pcm);
        Ok(Self {
            rate,
            samples: size / 2,
            ticks: 0,
            spans: Vec::new(),
            wav,
        })
    }

    fn record(&mut self, start: u32, end: u32, gate: AudioGate, tone: Option<Tone>) -> Result<()> {
        if gate != AudioGate::Open {
            let bytes = |sample: u32| usize::try_from(44 + 2 * sample);
            self.wav
                .get_mut(bytes(start)?..bytes(end)?)
                .context("audio position outside WAV output")?
                .fill(0);
        }
        if let Some(previous) = self.spans.last_mut()
            && previous.gate == gate
            && previous.tone == tone
        {
            previous.end = end;
        } else {
            self.spans.push(AudioSpan {
                start,
                end,
                tone,
                gate,
            });
        }
        Ok(())
    }

    fn render(
        &mut self,
        radio: &mut Radio,
        band: u8,
        hz: u32,
        tone: Option<Tone>,
        limit: u32,
    ) -> Result<()> {
        // Absolute sample boundaries avoid rounding drift at rates such as
        // 11,025 Hz. One 16 MiB mono clip fits in 8,388,608 samples.
        let mut start = self.ticks * self.rate / TICKS_PER_SECOND;
        while start < limit {
            radio.advance(1)?;
            self.ticks += 1;
            let end = (self.ticks * self.rate / TICKS_PER_SECOND).min(limit);
            let gate = radio.audio_gate(band, hz, tone.is_some())?;
            self.record(start, end, gate, tone)?;
            start = end;
        }
        Ok(())
    }
}

impl Radio {
    // The DV path requires a header already accepted by the guest. The
    // analog path also checks the mode nibble used by dstar_ready().
    fn audio_gate(&self, band: u8, hz: u32, analog: bool) -> Result<AudioGate> {
        let choose = |[a, b]: [u32; 2]| if band == 0 { a } else { b };
        if choose(self.receiver_frequencies()?) != hz {
            return Ok(AudioGate::Away);
        }
        let [a, b] = self.squelch_open()?;
        if !self.signals().contains_key(&hz) || !(if band == 0 { a } else { b }) {
            return Ok(AudioGate::Squelch);
        }
        if analog {
            let tuning = panel::TUNING + 40 * u64::from(band);
            if num(&self.cpu, tuning + 9, 1)? >> 4 != 0 {
                return Ok(AudioGate::Mode);
            }
            let [a, b] = self.dsp_tone_requests()?;
            if (if band == 0 { a } else { b }).0 != 0 {
                let [a, b] = self.tone_matches()?;
                if (if band == 0 { a } else { b }) != Some(true) {
                    return Ok(AudioGate::Tone);
                }
            }
        } else if !self.dv_call_active(band)? {
            return Ok(AudioGate::Mode);
        }
        Ok(AudioGate::Open)
    }

    /// Feed a complete demodulated mono WAV as an exact-frequency
    /// station and monitor guest band A or B. Supply the carrier in Hz
    /// and its nonzero raw strength. Each second uses the same detector
    /// as [`Self::analyze_wav`]. The last fraction is zero padded for
    /// detection only. The station stays active after playback.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio, wav:&[u8]) -> anyhow::Result<()> {
    /// let output = radio.monitor_wav('A', 144_000_000, 128, wav)?;
    /// assert!(output.wav.starts_with(b"RIFF"));
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Requires reply mode, a valid receiver, a supported recording and
    /// no competing scheduled changes on this frequency during playback.
    /// An execution failure may leave time and station state advanced.
    pub fn monitor_wav(
        &mut self,
        band: char,
        hz: u32,
        level: u8,
        wav: &[u8],
    ) -> Result<MonitoredAudio> {
        ensure!(matches!(band, 'A' | 'B'), "expected band A or B");
        ensure!(
            hz != 0 && level != 0,
            "expected positive carrier frequency and level"
        );
        let (pcm, rate) = wav::pcm(wav)?;
        let tables = Tables::read(&self.images.dsp)?;
        let mut output = MonitoredAudio::new(rate, pcm)?;
        let ticks = (output.samples * TICKS_PER_SECOND).div_ceil(rate);
        ensure!(
            self.signal_schedule()
                .iter()
                .all(|&(at, freq, _)| freq != hz || at > ticks),
            "scheduled signal would replace the WAV station"
        );
        let width = usize::try_from(rate)?;
        let mut position = 0;
        for block in pcm.chunks(width * 2) {
            let mut samples = wav::samples(block);
            position += u32::try_from(samples.len())?;
            samples.resize(width, 0.0);
            let tone = tables.detect(&samples, rate)?;
            self.stage_station(Station {
                name: "Audio".into(),
                hz,
                level,
                tone,
            })?;
            output.render(self, u8::from(band == 'B'), hz, Some(tone), position)?;
        }
        Ok(output)
    }
}

impl DstarReport {
    /// Hold a DIRECT call open for one local PCM16LE clip at 8 kHz.
    /// Each 160-sample frame advances two 10 ms ticks. The guest reads
    /// the decoded header and short text, handles timed squelch changes,
    /// then closes the call and writes RX History. A separate decoder
    /// must supply the samples. No compressed voice enters the guest.
    ///
    /// ```no_run
    /// # fn demo(radio:&mut thd75_emu::Radio, pcm:&[u8]) -> anyhow::Result<()> {
    /// use thd75_emu::{DstarReport, PanelKey};
    /// radio.tap(PanelKey::Mode)?;
    /// radio.set_signal(144_000_000, 128)?;
    /// let call = DstarReport::new('A', "N0CALL", "D75", "Audio check")?;
    /// let result = call.monitor_pcm(radio, pcm)?;
    /// assert_eq!(result.rate, 8000);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Rejects empty, oversized (above 16 MiB) or partial input, RIFF
    /// and Stargazer containers, and unavailable receivers. Guest failures
    /// can occur after accepting the call or advancing the clock.
    pub fn monitor_pcm(&self, radio: &mut Radio, pcm: &[u8]) -> Result<MonitoredAudio> {
        ensure!(
            !pcm.is_empty()
                && u64::try_from(pcm.len())? <= MAX_WAV_BYTES
                && pcm.len().is_multiple_of(FRAME_BYTES)
                && !pcm.starts_with(b"RIFF")
                && !pcm.starts_with(b"STGZAMBE"),
            "expected whole 320-byte decoded voice frames in raw 8 kHz PCM16LE"
        );
        self.decoded(radio, pcm)
    }

    fn decoded(&self, radio: &mut Radio, pcm: &[u8]) -> Result<MonitoredAudio> {
        self.during_call(radio, |radio, band| {
            let [a, b] = radio.receiver_frequencies()?;
            let hz = if band == 0 { a } else { b };
            let mut output = MonitoredAudio::new(RATE, pcm)?;
            output.render(radio, band, hz, None, output.samples)?;
            Ok(output)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DspMode, PanelKey};
    use std::{env, path::PathBuf};

    pub(super) fn stock() -> Result<Radio> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        Radio::open(&dir, boot.as_deref(), None, DspMode::Reply, None)
    }

    fn tones(rate: u32, count: u32) -> Result<Vec<u8>> {
        let pcm = (0..count).map(|sample| {
            let cycles = if sample < rate { 177 } else { 183 };
            if (cycles * sample / rate).is_multiple_of(2) {
                8192
            } else {
                -8192
            }
        });
        super::super::tests::wave(rate, pcm)
    }

    #[test]
    fn export_strips_metadata_and_silences_only_muted_samples()
    -> Result<(), Box<dyn std::error::Error>> {
        let clip = tones(11_025, 11_025)?;
        let (pcm, rate) = wav::pcm(&clip)?;
        let mut output = MonitoredAudio::new(rate, pcm)?;
        output.record(0, 110, AudioGate::Squelch, Some(Tone::Off))?;
        output.record(110, 220, AudioGate::Squelch, Some(Tone::Off))?;
        output.record(220, 11_025, AudioGate::Open, Some(Tone::Off))?;
        assert_eq!(output.spans.len(), 2);
        assert_eq!(output.spans.first().context("missing span")?.end, 220);
        assert_eq!(output.wav.len(), 44 + pcm.len());
        let (actual, hz) = wav::pcm(&output.wav)?;
        assert_eq!(hz, rate);
        assert_eq!(actual.get(..440), Some(&[0u8; 440][..]));
        assert_eq!(actual.get(440..), pcm.get(440..));
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn analog_clock_tracks_tone_changes_and_partial_seconds()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut radio = stock()?;
        radio.tap(PanelKey::Digit(8))?;
        radio.tap(PanelKey::Digit(8))?;
        let clip = tones(11_025, 22_052)?;
        radio.schedule_signal(150, 144_000_000, 0)?;
        let before = radio.telemetry();
        assert!(
            radio.monitor_wav('A', 144_000_000, 128, &clip).is_err(),
            "overwrote scheduled station"
        );
        assert_eq!(before, radio.telemetry());
        radio.cancel_schedule();
        let out = radio.monitor_wav('A', 144_000_000, 128, &clip)?;
        assert_eq!(out.samples, 22_052);
        assert_eq!(out.ticks, 201);
        assert_eq!(radio.telemetry().ticks - before.ticks, 201);
        assert!(
            out.spans
                .iter()
                .any(|span| span.gate == AudioGate::Open && span.tone == Some(Tone::Ctcss(8))),
            "{:?}",
            out.spans
        );
        assert!(
            out.spans
                .iter()
                .any(|span| span.gate == AudioGate::Tone && span.tone == Some(Tone::Ctcss(9))),
            "{:?}",
            out.spans
        );
        let (audio, rate) = wav::pcm(&out.wav)?;
        let (original, _) = wav::pcm(&clip)?;
        assert_eq!(rate, 11_025);
        assert_eq!(audio.get(8_000..20_000), original.get(8_000..20_000));
        assert!(
            audio
                .get(24_000..)
                .context("truncated output")?
                .iter()
                .all(|&b| b == 0),
            "blocked input leaked"
        );
        assert_eq!(out.spans.last().context("missing span")?.end, 22_052);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dv_audio_advances_the_active_call_then_saves_history()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut radio = stock()?;
        radio.tap(PanelKey::Ab)?;
        radio.tap(PanelKey::Mode)?;
        radio.set_signal(430_000_000, 128)?;
        let report = DstarReport::new('B', "N0CALL", "D75", "Test")?;
        let pcm = vec![0x19; 60 * FRAME_BYTES];
        radio.schedule_signal(55, 430_000_000, 0)?;
        let before = radio.telemetry();
        // A 48-record Stargazer archive is exactly two raw PCM frames
        // long. Reject it before sending a DIRECT header to the guest.
        let mut archive = b"STGZAMBE\x01\x00\x0d\x00".to_vec();
        archive.resize(16 + 48 * 13, 0);
        assert_eq!(archive.len(), 2 * FRAME_BYTES);
        for invalid in [&[][..], &[0; 321], &[0; 319], archive.as_slice()] {
            assert!(
                report.monitor_pcm(&mut radio, invalid).is_err(),
                "accepted invalid raw DV audio"
            );
        }
        assert_eq!(before, radio.telemetry());
        let output = report.monitor_pcm(&mut radio, &pcm)?;
        assert_eq!(output.ticks, 120);
        assert_eq!(radio.telemetry().ticks - before.ticks, 120);
        assert_eq!(radio.telemetry().dsp_replies - before.dsp_replies, 4);
        assert_eq!(
            output.spans.first().context("no open span")?.gate,
            AudioGate::Open,
            "{:?}",
            output.spans
        );
        assert_eq!(
            output.spans.last().context("no muted span")?.gate,
            AudioGate::Squelch
        );
        let (audio, rate) = wav::pcm(&output.wav)?;
        assert_eq!(rate, RATE);
        assert_eq!(audio.get(..6400), pcm.get(..6400));
        assert!(
            audio
                .get(9600..)
                .context("short audio")?
                .iter()
                .all(|&v| v == 0),
            "missing carrier leaked audio"
        );
        assert_eq!(radio.cpu.mem_read_as_vec(0xc0c2_0008, 12)?, b"N0CALL  D75 ");
        assert_eq!(radio.cpu.mem_read_as_vec(0xc0c2_0032, 4)?, b"Test");
        Ok(())
    }
}
