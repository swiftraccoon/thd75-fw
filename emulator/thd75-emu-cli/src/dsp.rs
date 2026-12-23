// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Local DSP diagnostics, receive tones and other peripheral inputs.

use anyhow::{Context as _, Result, ensure};
use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use thd75_emu::{DspMode, DstarReport, Radio, Station, Tone, dsp};

mod run;

pub(super) const USAGE: &str =
    "DSP: dsp-info  dsp-handshake  dsp-stream  dsp-receive  dsp-continuous
     dsp-run:off=60,off-hit=30,on=58,hit=32
     --dsp-wav off=60,off-hit=30,on=58,hit=32 <new.wav>  (serial column 0, mono PCM32 at 48 kHz)
     --dsp-wav-normalized hit=240,hit=240 <new.wav>  (scale the entire clip to half peak range)
     on=N or off=N sets the carrier for N half-millisecond blocks. Use hit=N or off-hit=N
     to add an impulse to the first block with the carrier on or off.
     --firmware-dsp signal-hz:144000000:128 --dsp-audio A <input.wav> <new.wav>
     A or B, mono 48 kHz PCM16 input, normalized PCM32 output. Uses the current carrier.
     tone-hz:HZ:LEVEL:DECIHZ  dcs:HZ:LEVEL:OCTAL
     audio:HZ:LEVEL:PATH  (direct CLI only, first second of mono PCM16 WAV)
     --monitor-wav A:HZ:LEVEL <input.wav> <new.wav>  (A or B, complete clip)
     --monitor-dv dstar:A:SOURCE:SUFFIX:TEXT <decoded.s16> <new.wav>
     --monitor-archive dstar:A:SOURCE:SUFFIX:FALLBACK <archive.ambe> <decoded.wav> <new.wav>
     power-input:VBAT:CHG_TH:VDCIN  expect:power:VBAT:CHG_TH:VDCIN
     rtc:YYYY-MM-DDTHH:MM:SS  expect:rtc:YYYY-MM-DDTHH:MM:SS";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    Probe(Probe),
    Wave {
        plan: run::Plan,
        output: PathBuf,
        normalize: bool,
    },
    Rtc(String),
    Power([u8; 3]),
    Receive(u32, u8, Input),
    Monitor(Box<Monitor>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Probe {
    Fixed(dsp::Probe),
    Run(run::Plan),
}

impl Probe {
    // Comparisons retain the whole report even when a long custom run
    // prints just its opening and closing phases on the terminal.
    pub(super) fn trace(&self, radio: &Radio, heading: &str) -> Result<String> {
        match self {
            Self::Fixed(probe) => {
                let report = probe.run(radio)?;
                eprintln!("{heading}{report}");
                Ok(report)
            }
            Self::Run(plan) => plan.trace(radio, heading),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Monitor {
    mode: Mode,
    input: PathBuf,
    output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Live(char),
    Analog(char, u32, u8),
    Digital(DstarReport),
    Archive(DstarReport, PathBuf),
}

pub(super) fn validate(options: &super::Options) -> Result<()> {
    let mut outputs = BTreeSet::new();
    for step in &options.actions {
        let output = match step {
            super::Action::Dsp(Action::Monitor(monitor)) => {
                if matches!(monitor.mode, Mode::Live(_)) {
                    ensure!(
                        options.dsp == DspMode::Firmware,
                        "--dsp-audio requires --firmware-dsp"
                    );
                } else {
                    ensure!(
                        options.dsp == DspMode::Reply
                            && options.export.is_none()
                            && options.copy_profile.is_none(),
                        "monitor audio on a single receiver with --reply and no transfers"
                    );
                }
                let archive_conflict = match &monitor.mode {
                    Mode::Archive(_, path) => super::same_path(path, &monitor.output)?,
                    _ => false,
                };
                ensure!(
                    !super::same_path(&monitor.input, &monitor.output)? && !archive_conflict,
                    "use different paths for monitor input and output"
                );
                &monitor.output
            }
            super::Action::Dsp(Action::Wave { output, .. }) => output,
            _ => continue,
        };
        ensure!(
            options.compare.is_none() && options.reference.is_none(),
            "export WAV audio from a single receiver"
        );
        ensure!(
            !super::same_optional(options.png.as_deref(), output)?
                && !super::same_optional(options.bmp.as_deref(), output)?
                && !super::same_optional(options.profile.as_deref(), output)?
                && !super::same_optional(options.export.as_deref(), output)?
                && !super::same_optional(options.copy_profile.as_deref(), output)?
                && options.sd.is_none()
                && outputs.insert(super::normalized_path(output)?),
            "use a different new path for each WAV export and run SD transfers separately"
        );
        ensure!(
            !output.try_exists()?,
            "output already exists: {}",
            output.display()
        );
    }
    Ok(())
}

fn read_recording(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        path.is_file(),
        "expected a regular audio file at {}",
        path.display()
    );
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "expected a regular audio file");
    let mut bytes = Vec::new();
    let _ = file.take(dsp::MAX_WAV_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Monitor {
    fn apply(&self, radio: &mut Radio) -> Result<()> {
        let bytes = read_recording(&self.input)?;
        let result = match &self.mode {
            Mode::Live(band) => return run::live(radio, *band, &bytes, &self.output),
            Mode::Analog(band, hz, level) => radio.monitor_wav(*band, *hz, *level, &bytes)?,
            Mode::Digital(report) => report.monitor_pcm(radio, &bytes)?,
            Mode::Archive(report, path) => {
                let (output, recovered) =
                    report.monitor_archive(radio, &read_recording(path)?, &bytes)?;
                eprintln!(
                    "DV text from {}",
                    if recovered { "slow data" } else { "fallback" }
                );
                output
            }
        };
        super::save(&self.output, &result.wav)?;
        eprintln!(
            "Monitor {} Hz, {} samples, {} ticks",
            result.rate, result.samples, result.ticks
        );
        for span in &result.spans {
            let tone = span.tone.map_or_else(|| "DV".into(), |t| t.to_string());
            eprintln!(
                "  samples {}..{}  {tone}  {:?}",
                span.start, span.end, span.gate
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Input {
    Ctcss(u16),
    Dcs(u16),
    Wave(PathBuf),
}

pub(super) fn power(text: &str) -> Result<[u8; 3]> {
    let (battery, rest) = text.split_once(':').context("expected VBAT:CHG_TH:VDCIN")?;
    let (temp, dc) = rest.split_once(':').context("expected CHG_TH:VDCIN")?;
    Ok([battery.parse()?, temp.parse()?, dc.parse()?])
}

impl Action {
    pub(super) fn wave(op: &str, spec: &Path, output: PathBuf) -> Result<Self> {
        let plan = run::Plan::parse(spec.to_str().context("invalid DSP run parameters")?)?;
        let _size = plan.wave_size()?;
        Ok(Self::Wave {
            plan,
            output,
            normalize: op == "--dsp-wav-normalized",
        })
    }

    pub(super) fn monitor(op: &str, mut path: impl FnMut() -> Result<PathBuf>) -> Result<Self> {
        let spec = path()?;
        let spec = spec.to_str().context("invalid monitor parameters")?;
        let mode = if op == "--dsp-audio" {
            let band = spec.parse()?;
            ensure!(matches!(band, 'A' | 'B'), "expected band A or B");
            Mode::Live(band)
        } else if op == "--monitor-archive" {
            Mode::Archive(spec.parse()?, path()?)
        } else if op == "--monitor-dv" {
            Mode::Digital(spec.parse()?)
        } else {
            let (band, station) = spec.split_once(':').context("expected BAND:HZ:LEVEL")?;
            let band = band.parse()?;
            ensure!(matches!(band, 'A' | 'B'), "expected band A or B");
            let (hz, level) = station
                .split_once(':')
                .context("expected carrier frequency and level")?;
            let (hz, level) = (hz.parse()?, level.parse()?);
            ensure!(hz != 0 && level != 0, "use a positive frequency and level");
            Mode::Analog(band, hz, level)
        };
        Ok(Self::Monitor(Box::new(Monitor {
            mode,
            input: path()?,
            output: path()?,
        })))
    }

    pub(super) const fn reads_host(&self) -> bool {
        matches!(
            self,
            Self::Receive(_, _, Input::Wave(_)) | Self::Monitor(_) | Self::Wave { .. }
        )
    }

    pub(super) fn parse(name: &str) -> Option<Result<Self>> {
        let fixed = match name {
            "dsp-info" => Some(dsp::Probe::Startup),
            "dsp-handshake" => Some(dsp::Probe::Handshake),
            "dsp-stream" => Some(dsp::Probe::Stream),
            "dsp-receive" => Some(dsp::Probe::Receive),
            "dsp-continuous" => Some(dsp::Probe::Continuous),
            _ => None,
        };
        if let Some(probe) = fixed {
            return Some(Ok(Self::Probe(Probe::Fixed(probe))));
        }
        let (op, fields) = name.split_once(':')?;
        match op {
            "dsp-run" => Some(run::Plan::parse(fields).map(|plan| Self::Probe(Probe::Run(plan)))),
            "power-input" => Some(power(fields).map(Self::Power)),
            "rtc" => Some(Radio::validate_rtc_time(fields).map(|()| Self::Rtc(fields.into()))),
            "audio" | "tone-hz" | "dcs" => Some(Self::receive(op, fields)),
            _ => None,
        }
    }

    fn receive(op: &str, fields: &str) -> Result<Self> {
        let mut fields = fields.splitn(3, ':');
        let hz: u32 = fields.next().context("expected frequency in Hz")?.parse()?;
        let level: u8 = fields.next().context("expected signal level")?.parse()?;
        ensure!(hz != 0 && level != 0, "use a positive frequency and level");
        let value = fields
            .next()
            .filter(|s| !s.is_empty())
            .context("missing tone or WAV path")?;
        Ok(Self::Receive(
            hz,
            level,
            match op {
                "tone-hz" => {
                    let freq = value.parse()?;
                    ensure!(
                        (600..=2600).contains(&freq),
                        "expected 600–2600 tenths of a Hz"
                    );
                    Input::Ctcss(freq)
                }
                "dcs" => {
                    ensure!(
                        value.len() == 3 && value.bytes().all(|v| matches!(v, b'0'..=b'7')),
                        "expected three octal digits, e.g. 023"
                    );
                    Input::Dcs(u16::from_str_radix(value, 8)?)
                }
                _ => Input::Wave(value.into()),
            },
        ))
    }

    pub(super) fn apply(self, radio: &mut Radio) -> Result<()> {
        let (hz, level, input) = match self {
            Self::Probe(Probe::Run(plan)) => return plan.print(radio),
            Self::Probe(probe) => return probe.trace(radio, "").map(drop),
            Self::Wave {
                plan,
                output,
                normalize,
            } => return plan.wave(radio, &output, normalize),
            Self::Power([battery, temp, dc]) => return radio.set_power_inputs(battery, temp, dc),
            Self::Rtc(value) => return radio.set_rtc_time(&value),
            Self::Monitor(monitor) => return monitor.apply(radio),
            Self::Receive(hz, level, input) => (hz, level, input),
        };
        let tone = match input {
            Input::Ctcss(value) => radio.test_ctcss(value)?,
            Input::Dcs(code) => radio.test_dcs(code)?,
            Input::Wave(path) => radio.analyze_wav(&read_recording(&path)?)?,
        };
        radio.set_station(Station {
            hz,
            level,
            tone,
            name: "Audio".into(),
        })?;
        let detected = match tone {
            Tone::Off => "off".to_owned(),
            _ => format!("{tone} ({})", radio.tone_label(tone)?),
        };
        eprintln!("Modeled audio at {hz} Hz, level {level}, detected {detected}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Replay, parse};

    #[test]
    fn dsp_audio_requires_firmware_and_explicit_paths() -> Result<(), Box<dyn std::error::Error>> {
        let args = |s: &str| parse(s.split_whitespace().map(Into::into));
        let live = "--dsp-audio B voice.wav heard.wav";
        assert_eq!(args(live)?.dsp, DspMode::Firmware);
        let _options = args(&format!("--firmware-dsp {live}"))?;
        assert!(
            Replay::desktop(live).is_err(),
            "replay accepted local recording"
        );
        for invalid in [
            "--reply --dsp-audio B voice.wav heard.wav",
            "--timeout --dsp-audio A in.wav out.wav",
            "--firmware-dsp --dsp-audio C in.wav out.wav",
            "--firmware-dsp --dsp-audio A in.wav in.wav",
            "--firmware-dsp --dsp-audio B in.wav",
            "--firmware-dsp --dsp-audio A in.wav out.wav --dsp-wav on=10 out.wav",
            "--firmware-dsp --dsp-audio A in.wav out.wav --compare edits",
        ] {
            assert!(args(invalid).is_err(), "accepted {invalid}");
        }
        Ok(())
    }

    #[test]
    fn dsp_wave_is_direct_only_and_validates_the_whole_plan()
    -> Result<(), Box<dyn std::error::Error>> {
        let args = |s: &str| parse(s.split_whitespace().map(Into::into));
        let wave = "--dsp-wav off=60,off-hit=30,on=58,hit=32 heard.wav";
        let listen = "--dsp-wav-normalized hit=240 heard.wav";
        let _options = args(&format!("{wave} --timeout"))?;
        assert!(Replay::desktop(wave).is_err(), "replay accepted WAV export");
        assert!(
            Replay::desktop(listen).is_err(),
            "replay accepted normalized WAV export"
        );
        for conflict in [
            wave,
            listen,
            "--compare edits",
            "--profile heard.wav",
            "--bmp heard.wav",
            "--monitor-wav A:144000000:128 input.wav heard.wav",
            "--pipe",
        ] {
            assert!(
                args(&format!("{wave} {conflict}")).is_err(),
                "accepted {conflict}"
            );
        }
        for invalid in [
            "--dsp-wav on=1",
            "--dsp-wav off=10,on=0 heard.wav",
            "--dsp-wav off=44739242,hit=1 heard.wav",
            "--dsp-wav-normalized off=44739242,hit=1 heard.wav",
            "--dsp-wav on=1 Cargo.toml",
        ] {
            assert!(args(invalid).is_err(), "accepted {invalid}");
        }
        Ok(())
    }

    #[test]
    fn monitor_requires_explicit_arguments_and_distinct_output_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let args = |s: &str| parse(s.split_whitespace().map(Into::into));
        for input in [
            "--monitor-dv dstar:A:LAB::Test clip.s16 out.wav",
            "--monitor-wav B:430000000:128 clip.wav out.wav",
            "--monitor-archive dstar:A:LAB::Test data.ambe clip.wav out.wav",
        ] {
            assert!(
                Replay::desktop(input).is_err(),
                "replay accepted monitor action"
            );
            assert!(args(input).is_err(), "accepted modeled input by default");
            let options = args(&format!("--reply {input}"))?;
            assert!(
                matches!(
                    options.actions.as_slice(),
                    [crate::Action::Dsp(Action::Monitor(_))]
                ),
                "missing monitor step"
            );
            for flag in [
                "--compare local",
                "--timeout",
                "--png out.wav",
                "--profile out.wav",
                "--pipe",
            ] {
                assert!(args(&format!("--reply {input} {flag}")).is_err(), "{flag}");
            }
            assert!(
                args(&format!("--reply {input} {input}")).is_err(),
                "duplicate export"
            );
        }
        for args_text in [
            "--monitor-wav C:430000000:128 clip.wav out.wav",
            "--monitor-wav B:0:128 clip.wav out.wav",
            "--monitor-dv dstar:A:LAB::Test clip.s16 clip.s16",
            "--monitor-archive dstar:A:LAB::Test data.ambe clip.wav data.ambe",
            "--monitor-archive dstar:A:LAB::Test data.ambe clip.wav",
            "--monitor-wav B:430000000:128 clip.wav Cargo.toml",
        ] {
            assert!(
                args(&format!("--reply {args_text}")).is_err(),
                "accepted {args_text}"
            );
        }
        Ok(())
    }

    #[test]
    fn only_audio_reads_a_local_path() -> Result<(), Box<dyn std::error::Error>> {
        for (action, host) in [
            ("tone-hz:144000000:128:885", false),
            ("dcs:144000000:128:023", false),
            ("audio:144000000:128:one:two.wav", true),
            ("dsp-info", false),
            ("dsp-handshake", false),
            ("dsp-stream", false),
            ("dsp-receive", false),
            ("dsp-continuous", false),
            ("dsp-run:off=60,off-hit=30,on=58,hit=32", false),
            ("power-input:120:90:35", false),
            ("rtc:2024-02-29T00:00:00", false),
        ] {
            assert_eq!(
                Action::parse(action)
                    .context("unknown action")??
                    .reads_host(),
                host
            );
        }
        for action in [
            "tone-hz:1:128:88.5",
            "dcs:1:1:008",
            "dcs:1:1:23",
            "audio:1:128:",
            "audio:1:0:f",
            "power-input:1:2:256",
            "rtc:2023-02-29T00:00:00",
        ] {
            assert!(
                Action::parse(action).context("unknown action")?.is_err(),
                "{action}"
            );
        }
        Ok(())
    }
}
