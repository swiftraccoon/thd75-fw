// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Own both CPUs on a single thread. Each request completes on both
//! guests before painting either LCD, even during automatic ticks.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender},
};

use anyhow::{Context as _, Result, bail, ensure};
use eframe::egui::Context;
use thd75_emu::{Comparison, MicKey, Radio, Screen, Snapshot};

use super::{Command, Frame, KeyState, Request, Source, capture, tools};

pub(super) struct Reference {
    pub(super) screen: Screen,
    pub(super) step: u64,
    pub(super) first: Option<u64>,
    pub(super) difference: Comparison,
}

struct Guest {
    radio: Radio,
    snapshot: Option<Snapshot>,
}

#[derive(Default)]
struct Outcome {
    decision_difference: Option<String>,
    response: Option<Result<tools::Reply>>,
    export: Option<Result<PathBuf>>,
}

impl Guest {
    fn new(source: &Source) -> Result<Self> {
        Ok(Self {
            radio: source.open_radio()?,
            snapshot: None,
        })
    }

    fn apply(
        &mut self,
        request: &Request,
        source: &Source,
        output: Option<&Path>,
    ) -> Result<Outcome> {
        let radio = &mut self.radio;
        let mut export = None;
        let mut response = None;
        match request {
            Request::Play(index) => {
                source
                    .guide
                    .as_ref()
                    .and_then(|g| g.steps().get(*index))
                    .context("no such replay step")?
                    .play(radio, &mut self.snapshot)?;
            }
            Request::Tool(action) => {
                match action
                    .clone()
                    .run(radio, &mut self.snapshot, source, output)
                {
                    Ok(reply) => response = Some(Ok(reply)),
                    Err(error) if action.recoverable(&error) => response = Some(Err(error)),
                    Err(error) => return Err(error),
                }
            }
            Request::Panel(input) => {
                let command = *input;
                match command {
                    Command::Press(key) => radio.press(key)?,
                    Command::Tap(key) => radio.tap(key)?,
                    Command::Hold(key) => radio.hold(key, 120)?,
                    Command::TimedHold(key, ticks) => radio.hold(key, ticks)?,
                    Command::Chord(first, second, ticks) => radio.chord(first, second, ticks)?,
                    Command::Turn(steps) => radio.turn(steps)?,
                    Command::Wait => radio.advance(120)?,
                    Command::Advance(ticks) => radio.advance(ticks)?,
                    Command::Power => radio.power_cycle()?,
                    Command::Backup => {
                        let dir = output.context("select a backup folder")?;
                        let config = radio.export_config()?;
                        radio.save_profile()?;
                        export = Some(capture::save_config(dir, &config));
                    }
                    Command::Pause | Command::Setup | Command::Tools => {
                        bail!("unexpected desktop command")
                    }
                    Command::Cancel => radio.cancel_edit()?,
                    Command::Restart => radio.reload()?,
                    Command::ToggleFm => radio.set_fm_mode(!radio.fm_mode()?)?,
                    Command::Remount => radio.remount()?,
                    Command::Assign => {
                        ensure!(output.is_some(), "capture not enabled");
                        radio.assign_capture(MicKey::Pf1)?;
                    }
                    Command::Save => {
                        let dir = output.context("capture not enabled")?;
                        let bytes = radio.capture(MicKey::Pf1)?;
                        radio.save_profile()?;
                        export = Some(capture::save(dir, &bytes));
                    }
                }
            }
        }
        // A power cycle or a completed restore can replace the guest CPU.
        if self.snapshot.as_ref().is_some_and(|s| !s.is_current(radio)) {
            self.snapshot = None;
        }
        if !matches!(response, Some(Err(_))) {
            radio.save_profile()?;
        }
        Ok(Outcome {
            response,
            export,
            decision_difference: None,
        })
    }
}

struct Session {
    recording: Option<crate::recording::Recording>,
    receiver: Option<Box<tools::receiver::Pair>>,
    primary: Guest,
    stock: Option<Guest>,
    step: u64,
    first: Option<u64>,
}

impl Session {
    fn open(source: &Source) -> Result<Self> {
        ensure!(
            source.guide.is_none()
                || (!source.compare
                    && !source.record
                    && source.profile.is_none()
                    && source.import.is_none()
                    && source.capture.is_none()),
            "playback requires one temporary radio"
        );
        let stock = if source.compare {
            ensure!(
                source.profile.is_none() && source.import.is_none() && source.capture.is_none(),
                "comparison requires temporary radios without file transfers"
            );
            let clean = Source {
                patched: None,
                catalog: None,
                project: None,
                compare: false,
                ..source.clone()
            };
            Some(Guest::new(&clean).context("starting stock firmware")?)
        } else {
            None
        };
        Ok(Self {
            receiver: None,
            recording: source
                .record
                .then(|| crate::recording::Recording::new(source))
                .transpose()?,
            primary: Guest::new(source)?,
            stock,
            step: 0,
            first: None,
        })
    }

    // A diagnostic uses the loaded firmware without committing a
    // profile, recording a replay action or advancing the comparison step.
    // A bad overlay should still leave the stock report available.
    fn dsp_report(&self, probe: thd75_emu::dsp::Probe) -> String {
        let inspect = |guest: &Guest| {
            probe
                .run(&guest.radio)
                .unwrap_or_else(|error| format!("Report unavailable. {error:#}"))
        };
        self.stock.as_ref().map_or_else(
            || inspect(&self.primary),
            |stock| {
                format!(
                    "Stock\n{}\n\nEdited\n{}",
                    inspect(stock),
                    inspect(&self.primary)
                )
            },
        )
    }

    fn apply(
        &mut self,
        request: &Request,
        source: &Source,
        output: Option<&Path>,
    ) -> Result<Outcome> {
        // Never pass a temporary receiver action to Guest::apply. That
        // path can commit profiles, advance comparisons or record input.
        if let Request::Tool(tools::Action::DspReceiver(action)) = request {
            let result = action.run(&mut self.receiver, &self.primary.radio, source);
            return Ok(Outcome {
                response: Some(result.map(tools::Reply::DspReceiver)),
                ..Outcome::default()
            });
        }
        self.receiver = None;
        if let Request::Tool(tools::Action::DspReport(probe)) = request {
            return Ok(Outcome {
                response: Some(Ok(tools::Reply::DspReport(*probe, self.dsp_report(*probe)))),
                ..Outcome::default()
            });
        }
        if let Request::Tool(action @ (tools::Action::SaveReplay | tools::Action::Checkpoint)) =
            request
        {
            let recording = self
                .recording
                .as_mut()
                .context("Start recording in Setup.")?;
            let response = if *action == tools::Action::Checkpoint {
                recording.checkpoint(&self.primary.radio).map(|()| {
                    tools::Reply::Notice("Recorded LCD, tuning at Home and storage checks.")
                })
            } else {
                let path = recording.save(
                    &self.primary.radio,
                    output.context("Choose an output folder in Setup.")?,
                );
                return Ok(Outcome {
                    response: Some(path.map(tools::Reply::SavedReplay)),
                    ..Outcome::default()
                });
            };
            return Ok(Outcome {
                response: Some(response),
                ..Outcome::default()
            });
        }
        if self.stock.is_some() {
            ensure!(
                output.is_none()
                    && !matches!(
                        request,
                        Request::Tool(
                            tools::Action::Files(_)
                                | tools::Action::Refresh
                                | tools::Action::CopyProfile
                        ) | Request::Panel(Command::Backup | Command::Save | Command::Assign)
                    ),
                "file operations are disabled in comparisons"
            );
        }
        let mut result = self.primary.apply(request, source, output)?;
        if let Some(stock) = &mut self.stock {
            let other = stock
                .apply(request, source, None)
                .context("stock radio rejected linked input")?;
            // One-sided execution errors stop the pair. A completed guest
            // action such as declining MR is itself an observable result.
            if let (Some(Ok(a)), Some(Ok(b))) = (&other.response, &result.response)
                && let (Some(stock), Some(edited)) = (a.decision(), b.decision())
                && stock != edited
            {
                result.decision_difference = Some(format!("Stock: {stock}\nEdited: {edited}"));
            }
            if matches!(result.response, Some(Err(_))) {
                ensure!(
                    matches!(other.response, Some(Err(_))),
                    "only the edited radio rejected this action"
                );
            } else if let Some(Err(e)) = other.response {
                return Err(e.context("only the stock radio rejected this action"));
            }
            if stock.snapshot.is_none() || self.primary.snapshot.is_none() {
                stock.snapshot = None;
                self.primary.snapshot = None;
            }
        }
        if let Some(recording) = self.recording.as_mut()
            && result
                .response
                .as_ref()
                .is_none_or(|result| result.as_ref().is_ok_and(tools::Reply::accepted))
        {
            recording.append(request);
        }
        self.step += 1;
        Ok(result)
    }

    fn frame(&mut self, outcome: Outcome) -> Result<Frame> {
        let radio = &self.primary.radio;
        let screen = radio.screen()?;
        let reference = if let Some(guest) = &self.stock {
            let original = guest.radio.screen()?;
            let mut difference = guest.radio.compare(&original, radio, &screen)?;
            if let Some(decision) = outcome.decision_difference {
                difference.changes.push(decision);
            }
            if !difference.changes.is_empty() && self.first.is_none() {
                self.first = Some(self.step);
            }
            Some(Reference {
                screen: original,
                difference,
                step: self.step,
                first: self.first,
            })
        } else {
            None
        };
        Ok(Frame {
            reference,
            readings: tools::Readings::read(
                radio,
                self.primary.snapshot.is_some(),
                self.recording.as_ref().and_then(|r| r.blocked),
            )?,
            response: outcome.response,
            screen,
            activity: radio.telemetry(),
            dsp_blocks: radio.dsp_blocks(),
            clock: radio.rtc_time()?,
            keys: KeyState {
                modes: radio.scan_modes()?,
                locked: radio.keypad_locked()?,
                fm_mode: radio.fm_mode()?,
                assigned: radio.assigned(MicKey::Pf1)?,
            },
            pcm: self.primary.radio.drain_dsp_audio(),
            export: outcome.export,
        })
    }
}

pub(super) fn run(
    source: &Source,
    ctx: &Context,
    requests: &Receiver<(Request, Option<PathBuf>)>,
    frames: &Sender<Result<Frame>>,
) -> Result<()> {
    let mut session = Session::open(source)?;
    let mut outcome = Outcome::default();
    loop {
        if frames.send(Ok(session.frame(outcome)?)).is_err() {
            break;
        }
        ctx.request_repaint();
        let Ok((request, output)) = requests.recv() else {
            break;
        };
        outcome = session.apply(&request, source, output.as_deref())?;
    }
    Ok(())
}
