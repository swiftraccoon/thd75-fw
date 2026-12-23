// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A source is bound to the station, so both receivers follow the same
//! audio if they tune there. Only the desktop opens the output device.

use super::{Readings, Reply};
use crate::{
    Source,
    browser::{Browser, Kind},
    speaker::{DEFAULT_GAIN_DB, Speaker},
};
use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Color32, Ui};
use std::{f64::consts::TAU, fs::File, io::Read as _, path::PathBuf};
use thd75_emu::{DspMode, Radio, dsp};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Tone(u32, Tone),
    File(u32, PathBuf),
    Remove(u32),
    Listen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Low,
    High,
    Am,
    Lsb,
    Usb,
    Cw,
    CwOffset,
    Ctcss,
    Dcs,
}

impl Tone {
    fn samples(self) -> Vec<i16> {
        let rate = dsp::Block::PCM_RATE;
        let length = match self {
            Self::Ctcss => rate * 2, // 177 cycles of 88.5 Hz
            // 168 complete DCS words and 20,125 cycles of 700 Hz in 28.75 s.
            Self::Dcs => rate * 115 / 4,
            _ => rate / 100,
        };
        (0..length)
            .map(|i| {
                let phase = TAU * f64::from(i) / f64::from(rate);
                let af = (700.0 * phase).sin();
                let signal = match self {
                    Self::Low => 4096.0 * af,
                    Self::High => 4096.0 * (1100.0 * phase).sin(),
                    Self::Am => 8000.0 * 0.6_f64.mul_add(af, 1.0) * (10_800.0 * phase).sin(),
                    // Band B uses a 10.8 kHz IF. The receiver sets the
                    // beat frequency and the sign of the CW offset.
                    Self::Lsb => 4000.0 * (9600.0 * phase).sin(),
                    Self::Usb => 4000.0 * (12_000.0 * phase).sin(),
                    Self::Cw => 4000.0 * (10_800.0 * phase).sin(),
                    Self::CwOffset => 4000.0 * (11_000.0 * phase).sin(),
                    Self::Ctcss => 4096.0_f64.mul_add(af, 1024.0 * (88.5 * phase).sin()),
                    Self::Dcs => {
                        // V1.03 DSP offset 0x48e40, code 023. The serial
                        // input takes bit 0 first at 672/5 symbols per second.
                        let bit = i * 672 / (5 * rate) % 23;
                        let level = if 0x76_3813 & (1 << bit) == 0 {
                            1024.0
                        } else {
                            -1024.0
                        };
                        4096.0_f64.mul_add(af, level)
                    }
                };
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "all generators stay within ±12800"
                )]
                let sample = signal.round() as i16;
                sample
            })
            .collect()
    }
}

fn available(source: &Source) -> bool {
    source.dsp == DspMode::Firmware && !source.compare && !source.record && source.guide.is_none()
}

impl Action {
    pub(super) fn run(self, radio: &mut Radio, source: &Source) -> Result<Reply> {
        ensure!(
            available(source),
            "Audio needs a single live firmware session."
        );
        match self {
            Self::Listen => {
                ensure!(
                    radio.dsp_audio_sources().next().is_some(),
                    "Connect a station loop first."
                );
                // Render ahead on the existing guest. The desktop plays
                // the result only after all ten chunks have completed.
                let mut rendered = Vec::with_capacity(96_000);
                for _ in 0..10 {
                    radio.advance(20)?;
                    rendered.extend(radio.drain_dsp_audio());
                }
                return Ok(Reply::Audio(rendered));
            }
            Self::Remove(hz) => {
                radio.remove_dsp_audio(hz);
                return Ok(Reply::Notice("Audio removed. Carrier unchanged."));
            }
            Self::Tone(hz, tone) => radio.set_dsp_audio(hz, &tone.samples())?,
            Self::File(hz, path) => {
                ensure!(path.is_file(), "Choose a regular WAV file.");
                let mut wav = Vec::new();
                let input = File::open(path).context("Cannot open station audio")?;
                ensure!(input.metadata()?.is_file(), "Choose a regular WAV file.");
                let _bytes = input.take(dsp::MAX_WAV_BYTES + 1).read_to_end(&mut wav)?;
                let samples: Vec<_> = dsp::receiver_pcm16(&wav)?
                    .iter()
                    .copied()
                    .map(i16::from_le_bytes)
                    .collect();
                radio.set_dsp_audio(hz, &samples)?;
            }
        }
        Ok(Reply::Notice("Loop connected. Choose Done to resume."))
    }
}

pub(crate) struct Manager {
    speaker: Option<Speaker>,
    error: Option<String>,
    gain: f32,
    browser: Option<(u32, Browser)>,
    path: PathBuf,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            speaker: None,
            error: None,
            gain: DEFAULT_GAIN_DB,
            browser: None,
            path: PathBuf::new(),
        }
    }
}

impl Manager {
    pub(super) const fn enabled(&self) -> bool {
        self.speaker.is_some()
    }

    pub(super) fn listen(&self, samples: &[i32]) {
        if let Some(output) = &self.speaker {
            output.push_preview(samples);
        }
    }

    pub(crate) fn close(&mut self) {
        *self = Self::default();
    }

    pub(super) fn cancel_picker(&mut self) {
        self.browser = None;
    }

    pub(crate) fn push(&self, pcm: &[i32]) {
        if let Some(output) = &self.speaker {
            output.push(pcm);
        }
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        if let Some(output) = &self.speaker {
            output.set_paused(paused);
        }
    }

    fn output(&mut self, ui: &mut Ui) {
        let _row = ui.horizontal(|ui| {
            let mut enabled = self.speaker.is_some();
            if ui.checkbox(&mut enabled, "Enable speaker").changed() {
                self.error = None;
                self.speaker = if enabled {
                    match Speaker::open() {
                        Ok(output) => Some(output),
                        Err(e) => {
                            self.error = Some(format!("{e:#}"));
                            None
                        }
                    }
                } else {
                    None
                };
            }
            let _slider = ui.add(
                egui::Slider::new(&mut self.gain, 0.0..=90.0)
                    .text("Gain")
                    .suffix(" dB"),
            );
        });
        if let Some(output) = &self.speaker {
            output.set_paused(true);
            output.set_gain_db(self.gain);
            match output.status() {
                Ok(s) => {
                    if s.buffered_ms > 0 {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    let state = if s.prebuffering {
                        "Buffering"
                    } else {
                        "Playing"
                    };
                    let _status = ui.monospace(format!(
                        "{state}   {} ms queued   {} underruns   {} overruns",
                        s.buffered_ms, s.underruns, s.overruns
                    ));
                }
                Err(e) => {
                    self.error = Some(format!("{e:#}"));
                    self.speaker = None;
                }
            }
        }
        if let Some(error) = &self.error {
            let _error = ui.colored_label(Color32::LIGHT_RED, error);
        }
    }

    pub(super) fn draw(
        &mut self,
        ui: &mut Ui,
        source: &Source,
        readings: Option<&Readings>,
    ) -> Option<super::Action> {
        if !available(source) {
            let _note = ui.label("Use one radio with DSP firmware, without recording or replay.");
            return None;
        }
        if let Some((hz, picker)) = &mut self.browser {
            ui.set_max_height(380.0);
            let path = picker.draw(ui)?;
            let frequency = *hz;
            self.browser = None;
            self.path = path?;
            return Some(super::Action::Audio(Action::File(
                frequency,
                self.path.clone(),
            )));
        }
        let rx = readings?;
        self.output(ui);
        let _note = ui.weak("Start with low system volume. Live audio plays at 1× speed only. Slower hosts may pause to refill the buffer.");
        let _separator = ui.separator();
        let _title = ui.strong("Station audio");
        let _help = ui.label("Set the mode on the radio. Add a carrier here and choose a loop. WAV input accepts mono 48 kHz PCM16 up to 16 MiB.");
        let mut next = None;
        for (band, hz) in ['A', 'B'].into_iter().zip(rx.frequencies) {
            let carrier = rx.signals.iter().any(|&(f, _)| f == hz);
            let _line = ui.horizontal(|ui| {
                let _band = ui.monospace(format!("{band}  {:.6} MHz", f64::from(hz) / 1e6));
                if !carrier {
                    if ui.button("Add carrier").clicked() {
                        next = Some(super::Action::Signal(hz, 128));
                    }
                    return;
                }
                for (label, tone) in [
                    ("FM 700", Tone::Low),
                    ("FM 1100", Tone::High),
                    ("FM + 88.5", Tone::Ctcss),
                    ("DCS 023", Tone::Dcs),
                ] {
                    if ui.button(label).clicked() {
                        next = Some(super::Action::Audio(Action::Tone(hz, tone)));
                    }
                }
                if ui.button("WAV…").clicked() {
                    self.browser = Some((hz, Browser::new(Kind::Audio, &self.path)));
                }
            });
            if band == 'B' && carrier {
                let _modes = ui.horizontal(|ui| {
                    let _label = ui.monospace("B  10.8 kHz IF");
                    for (label, tone) in [
                        ("AM 700", Tone::Am),
                        ("LSB 1200", Tone::Lsb),
                        ("USB 1200", Tone::Usb),
                        ("CW pitch", Tone::Cw),
                        ("CW +200", Tone::CwOffset),
                    ] {
                        if ui.button(label).clicked() {
                            next = Some(super::Action::Audio(Action::Tone(hz, tone)));
                        }
                    }
                });
            }
        }
        for &hz in &rx.clips {
            let _row = ui.horizontal(|ui| {
                let _label = ui.monospace(format!("Loop   {:.6} MHz", f64::from(hz) / 1e6));
                if ui.button("Remove").clicked() {
                    next = Some(super::Action::Audio(Action::Remove(hz)));
                }
            });
        }
        let _row = ui.horizontal(|ui| {
            let active = !rx.clips.is_empty()
                && self
                    .speaker
                    .as_ref()
                    .and_then(|speaker| speaker.status().ok())
                    .is_some_and(|status| status.buffered_ms < 500);
            if ui
                .add_enabled(active, egui::Button::new("Listen for 2 s"))
                .on_hover_text(
                    "Advance 200 guest ticks and play the completed audio at normal speed.",
                )
                .clicked()
            {
                next = Some(super::Action::Audio(Action::Listen));
            }
            let _note = ui.weak(
                "Buffers two seconds before playback. Advances the radio while Tools is open.",
            );
        });
        let _note =
            ui.weak("Two loops maximum. Tuning away silences a station. Reset clears both loops.");
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thd75_emu::PanelKey;

    fn check(
        condition: bool,
        message: impl Into<String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into().into())
        }
    }

    #[test]
    fn generators_repeat_at_the_serial_rate() -> Result<(), Box<dyn std::error::Error>> {
        for tone in [Tone::Low, Tone::High, Tone::Am, Tone::Ctcss] {
            let samples = tone.samples();
            check(
                samples.len() == if tone == Tone::Ctcss { 96_000 } else { 480 },
                format!("wrong length for {tone:?}"),
            )?;
            check(
                samples.first() == Some(&0),
                format!("wrong first sample for {tone:?}"),
            )?;
            check(
                samples.iter().any(|&x| x > 4000),
                format!("weak positive {tone:?}"),
            )?;
            check(
                samples.iter().any(|&x| x < -4000),
                format!("weak negative {tone:?}"),
            )?;
        }
        Ok(())
    }

    #[test]
    fn band_b_tones_repeat_on_whole_if_cycles() -> Result<(), Box<dyn std::error::Error>> {
        for (tone, cycles) in [
            (Tone::Lsb, 96),
            (Tone::Usb, 120),
            (Tone::Cw, 108),
            (Tone::CwOffset, 110),
        ] {
            let samples = tone.samples();
            check(samples.len() == 480, format!("wrong length for {tone:?}"))?;
            let crossings = samples
                .windows(2)
                .filter(|pair| matches!(pair, [a, b] if *a <= 0 && *b > 0))
                .count();
            check(
                crossings == cycles,
                format!("wrong crossings for {tone:?}: {crossings}"),
            )?;
        }
        Ok(())
    }

    #[test]
    fn dcs_loop_contains_whole_words_at_134_4_baud() -> Result<(), Box<dyn std::error::Error>> {
        let audio = Tone::Low.samples();
        let mixed = Tone::Dcs.samples();
        check(mixed.len() == 1_380_000, "wrong DCS loop length")?;
        // 2,500 samples span exactly seven symbols at 48 kHz. Subtract
        // the repeating 700 Hz tone and check every symbol boundary.
        for (i, (sample, af)) in mixed.iter().zip(audio.iter().cycle()).enumerate() {
            let bit = i * 7 / 2500 % 23;
            let expected = if 0x76_3813 & (1 << bit) == 0 {
                1024
            } else {
                -1024
            };
            check(
                sample - af == expected,
                format!("sample {i}: expected {expected}, got {}", sample - af),
            )?;
        }
        Ok(())
    }

    // The last tenth of a second spans exactly 70 cycles of the AF
    // tone. Test the actual DSP output without opening an audio device.
    fn check_audio(samples: &[i32]) {
        let mut energy = 0.0;
        let (mut sine, mut cosine) = (0.0, 0.0);
        assert!(samples.len() >= 4800, "short audio capture");
        for (i, &value) in (0..4800).zip(samples.iter().rev()) {
            let (s, c) = (TAU * 700.0 * f64::from(i) / 48_000.0).sin_cos();
            let v = f64::from(value);
            sine = v.mul_add(s, sine);
            cosine = v.mul_add(c, cosine);
            energy = v.mul_add(v, energy);
        }
        let fraction = 2.0 * sine.mul_add(sine, cosine * cosine) / (4800.0 * energy);
        assert!(fraction > 0.95, "700 Hz energy fraction {fraction}");
    }

    // Drive the same file action as the picker with one period of
    // the built-in test loop. The guest should hear identical audio.
    fn load_test_wav(radio: &mut Radio, source: &Source, hz: u32) -> Result<()> {
        let samples: Vec<_> = Tone::Low
            .samples()
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let len = u32::try_from(samples.len())?;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((len + 36).to_le_bytes());
        bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        bytes.extend(dsp::Block::PCM_RATE.to_le_bytes());
        bytes.extend((2 * dsp::Block::PCM_RATE).to_le_bytes());
        bytes.extend(b"\x02\0\x10\0data");
        bytes.extend(len.to_le_bytes());
        bytes.extend(samples);
        let file = crate::capture::save_numbered(&std::env::temp_dir(), &bytes, "wav")?;
        let reply = Action::File(hz, file.clone()).run(radio, source);
        std::fs::remove_file(file)?;
        let _reply = reply?;
        Ok(())
    }

    #[test]
    #[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
    fn band_b_presets_reach_the_firmware_receiver() -> Result<(), Box<dyn std::error::Error>> {
        let (mut source, _) =
            crate::parse(["stock", "--boot-input", "8"].into_iter().map(Into::into))?;
        source.directory = std::env::var_os("THD75_SECTIONS")
            .context("set THD75_SECTIONS")?
            .into();
        source.boot = std::env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = source.open_radio()?;
        radio.tap(PanelKey::Ab)?;
        radio.tune(162_425)?;
        radio.tap(PanelKey::Mode)?; // DV
        radio.advance(10)?;
        let hz = 162_425_000;
        radio.set_signal(hz, 128)?;
        for (tone, beat) in [
            (Tone::Am, 700),
            (Tone::Lsb, 1200),
            (Tone::Usb, 1200),
            (Tone::Cw, 800),
            (Tone::CwOffset, 1000),
        ] {
            if tone != Tone::CwOffset {
                radio.tap(PanelKey::Mode)?;
                radio.advance(10)?;
            }
            let _reply = Action::Tone(hz, tone).run(&mut radio, &source)?;
            radio.advance(35)?;
            // The final 40 ms should contain the demodulated beat.
            let samples = radio.drain_dsp_audio();
            let mut power = 0.0;
            let (mut s, mut c) = (0.0, 0.0);
            assert!(samples.len() >= 1920);
            for (i, &sample) in (0..).zip(samples.iter().rev().take(1920)) {
                let x = f64::from(sample);
                let phase = TAU * f64::from(i * beat) / f64::from(dsp::Block::PCM_RATE);
                s = x.mul_add(phase.sin(), s);
                c = x.mul_add(phase.cos(), c);
                power = x.mul_add(x, power);
            }
            let fraction = s.mul_add(s, c * c) / (960.0 * power);
            assert!(fraction > 0.95, "{tone:?} {beat} Hz fraction {fraction}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
    fn station_loops_follow_tuning_rewind_and_tone_squelch()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut source, _) = crate::parse(std::iter::once("stock".into()))?;
        source.directory = std::env::var_os("THD75_SECTIONS")
            .context("set THD75_SECTIONS")?
            .into();
        source.boot = std::env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = source.open_radio()?;
        let [a, b] = radio.receiver_frequencies()?;
        assert!(radio.set_dsp_audio(a, &[]).is_err(), "empty clip");
        assert!(radio.set_dsp_audio(0, &[1]).is_err(), "missing frequency");
        assert!(
            Action::File(a, source.directory.clone())
                .run(&mut radio, &source)
                .is_err()
        );
        load_test_wav(&mut radio, &source, a)?;
        let _reply = Action::Tone(b, Tone::High).run(&mut radio, &source)?;
        assert!(radio.set_dsp_audio(a + 1, &[1]).is_err(), "third station");
        radio.advance(10)?;
        let muted = radio.drain_dsp_audio();
        assert_eq!(muted, vec![0; 4800]);
        radio.set_signal(a, 128)?;
        radio.advance(5)?;
        let saved = radio.snapshot()?;
        let playing = radio.drain_dsp_audio();
        assert!(playing.iter().any(|&x| x != 0), "silent FM");
        radio.advance(5)?;
        let block = radio.drain_dsp_audio();
        radio.tune(145_500)?;
        radio.advance(15)?;
        let silent = radio.drain_dsp_audio();
        assert!(
            silent.iter().rev().take(480).all(|&x| x == 0),
            "audio after retune"
        );
        radio.rewind(&saved)?;
        assert!(radio.drain_dsp_audio().is_empty(), "replayed old samples");
        let _reply = Action::Tone(a, Tone::Low).run(&mut radio, &source)?;
        radio.advance(5)?;
        assert_eq!(radio.drain_dsp_audio(), block);
        for _ in 0..2 {
            radio.tap(PanelKey::Digit(8))?;
        }
        radio.advance(30)?;
        assert_eq!(radio.tone_matches()?, [Some(false), None]);
        let muted = radio.drain_dsp_audio();
        assert!(
            muted.iter().rev().take(480).all(|&x| x == 0),
            "audio while tone gate closed"
        );
        let _reply = Action::Tone(a, Tone::Ctcss).run(&mut radio, &source)?;
        radio.advance(55)?;
        assert_eq!(radio.tone_matches()?, [Some(true), None]);
        let full = radio.drain_dsp_audio();
        assert_eq!(full.len(), 24_000);
        check_audio(&full);
        radio.tap(PanelKey::Digit(8))?;
        assert_eq!(radio.dsp_tone_requests()?[0], (2, 0));
        let _reply = Action::Tone(a, Tone::Dcs).run(&mut radio, &source)?;
        radio.advance(55)?;
        assert_eq!(radio.tone_matches()?, [Some(true), None]);
        let coded = radio.drain_dsp_audio();
        check_audio(&coded);
        let tick = radio.telemetry().ticks;
        let Reply::Audio(preview) = Action::Listen.run(&mut radio, &source)? else {
            return Err("missing audio preview".into());
        };
        assert_eq!(preview.len(), 96_000);
        assert_eq!(radio.telemetry().ticks, tick + 200);
        check_audio(&preview);
        let _reply = Action::Remove(a).run(&mut radio, &source)?;
        assert_eq!(radio.dsp_audio_sources().collect::<Vec<_>>(), [b]);
        radio.set_signal(b, 128)?;
        radio.advance(10)?;
        let audio = radio.drain_dsp_audio();
        assert!(audio.iter().rev().take(480).any(|&x| x != 0), "silent B");
        assert_eq!(radio.telemetry().dsp_timeouts, 0);
        Ok(())
    }
}
