// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Controlled playback. Each step waits for a real guest frame. Back starts
//! a new temporary guest and repeats the prefix, so it also crosses a reset
//! and never needs a separate CPU snapshot for every step.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Color32, Context, RichText, Ui};
use thd75_emu::DspMode;
use thd75_emu_cli::{Replay, Step};

use super::{App, Pending, Request, Worker, check_input, panel};

pub(super) const DEMOS: &[(&str, &str, &str)] = &[
    (
        "first-steps",
        "First steps",
        include_str!("../../scenarios/first-steps.txt"),
    ),
    (
        "aprs",
        "Receive APRS",
        include_str!("../../scenarios/aprs.txt"),
    ),
    (
        "aprs-stations",
        "Station list",
        include_str!("../../scenarios/aprs-stations.txt"),
    ),
    (
        "aprs-messages",
        "Messages",
        include_str!("../../scenarios/aprs-messages.txt"),
    ),
    (
        "dstar",
        "D-STAR DIRECT",
        include_str!("../../scenarios/dstar.txt"),
    ),
    (
        "hardware",
        "Clock & power",
        include_str!("../../scenarios/hardware.txt"),
    ),
    (
        "route",
        "GPS & tones",
        include_str!("../../scenarios/route.txt"),
    ),
    (
        "band-scan",
        "Band scan",
        include_str!("../../scenarios/band-scan.txt"),
    ),
    (
        "checks",
        "Memory & rewind",
        include_str!("../../scenarios/checks.txt"),
    ),
];

#[derive(Clone)]
pub(super) struct Guide {
    pub(super) title: String,
    pub(super) file: Option<PathBuf>,
    script: Arc<Replay>,
}

impl Guide {
    pub(super) fn read(path: PathBuf) -> Result<Self> {
        Ok(Self {
            title: path
                .file_name()
                .context("expected a replay file")?
                .to_string_lossy()
                .into_owned(),
            script: Arc::new(Replay::read(&path)?),
            file: Some(path),
        })
    }

    pub(super) fn demo(name: &str) -> Result<Self> {
        let &(_, title, text) = DEMOS
            .iter()
            .find(|x| x.0 == name)
            .context("unknown demonstration, see --help")?;
        Ok(Self {
            title: title.to_owned(),
            file: None,
            script: Arc::new(Replay::desktop(text)?),
        })
    }

    // Only bundled lessons that supply decoded reports use the model.
    // External scripts must agree with the mode selected by the user.
    pub(super) fn default_dsp(&self) -> DspMode {
        if self.file.is_none() && self.script.validate_dsp(DspMode::Firmware).is_err() {
            DspMode::Reply
        } else {
            DspMode::Firmware
        }
    }

    pub(super) fn validate_dsp(&self, dsp: DspMode) -> Result<()> {
        self.script.validate_dsp(dsp)
    }

    pub(super) fn steps(&self) -> &[Step] {
        self.script.steps()
    }
}

#[derive(Default)]
pub(super) struct Player {
    done: usize,
    inflight: bool,
    playing: bool,
    seek: usize,
    due: Option<Instant>,
    fast: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Wait,
    Step,
    Seek(usize),
    Free,
    Setup,
}

impl Player {
    pub(super) fn accept(&mut self) {
        if self.inflight {
            self.done += 1;
            self.inflight = false;
            self.due =
                Some(Instant::now() + Duration::from_millis(if self.fast { 210 } else { 1200 }));
        }
    }

    pub(super) const fn stop(&mut self) {
        self.inflight = false;
        self.playing = false;
        self.seek = 0;
    }

    fn controls(&mut self, ui: &mut Ui, ready: bool, failed: bool, count: usize) -> Control {
        let mut choice = Control::Wait;
        let seeking = self.done < self.seek;
        let mut button = |ui: &mut Ui, text: &str, enabled: bool, action| {
            if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                choice = action;
            }
        };
        let _buttons = ui.horizontal_wrapped(|ui| {
            let can_step = ready && !failed && !seeking && self.done < count;
            if ui
                .add_enabled(
                    can_step || self.playing || seeking,
                    egui::Button::new(if self.playing || seeking {
                        "Pause"
                    } else {
                        "Play"
                    }),
                )
                .clicked()
            {
                self.playing = !(self.playing || seeking);
                self.seek = 0;
                self.due = None;
            }
            button(ui, "Step", can_step, Control::Step);
            button(
                ui,
                "Back",
                ready && self.done > 0,
                Control::Seek(self.done.saturating_sub(1)),
            );
            button(ui, "Restart", ready, Control::Seek(0));
            let _fast = ui.checkbox(&mut self.fast, "Fast");
        });
        let _more = ui.horizontal_wrapped(|ui| {
            button(ui, "Take over", ready && !failed, Control::Free);
            button(ui, "Setup", ready, Control::Setup);
        });
        if choice != Control::Wait {
            self.stop();
        } else if ready && !failed && self.done < count {
            if self.done < self.seek {
                return Control::Step;
            }
            if self.playing {
                let wait = self.due.map_or(Duration::ZERO, |due| {
                    due.saturating_duration_since(Instant::now())
                });
                if wait.is_zero() {
                    return Control::Step;
                }
                ui.ctx().request_repaint_after(wait);
            }
        }
        choice
    }

    fn guide(&mut self, ui: &mut Ui, guide: &Guide, ready: bool, error: Option<&str>) -> Control {
        let steps = guide.steps();
        let total = steps.len();
        if self.done == total {
            self.playing = false;
        }
        ui.spacing_mut().item_spacing.y = 9.0;
        let _title = ui.heading(&guide.title);
        let _count = ui.strong(format!(
            "{} / {total} steps    ·    Temporary radio",
            self.done
        ));
        let action = self.controls(ui, ready, error.is_some(), total);
        let _separator = ui.separator();
        let _scroll = egui::ScrollArea::vertical().show(ui, |ui| {
            if let Some(error) = error {
                let _explain = ui.colored_label(Color32::LIGHT_RED, error);
                let _hint = ui.label("Stopped at the last accepted frame. Restart or go back to rebuild the radio.");
            } else if self.done < self.seek {
                let _status = ui.label(format!("Rebuilding through step {}…", self.seek));
            } else if let Some(next) = steps.get(self.done) {
                let _line = ui.weak(format!("Next    ·    line {}", next.line()));
                let _command = ui.monospace(next.command());
                let _guide = ui.label(RichText::new(explain(next)).size(17.0));
            } else {
                let _done = ui.heading("Complete");
                let _info = ui.label("All actions and checks passed. Take over to explore this radio, or go back to repeat a step.");
            }
            if let Some(prev) = self.done.checked_sub(1).and_then(|i| steps.get(i)) {
                let _separator = ui.separator();
                let _last = ui.weak(format!("Last action    {}", prev.command()));
            }
            let _note = ui.weak("Back starts the radio again and repeats earlier steps. Take over leaves the guest clock paused.");
        });
        action
    }
}

fn explain(step: &Step) -> &str {
    if !step.hint().is_empty() {
        return step.hint();
    }
    match step.command().split(':').next().unwrap_or_default() {
        "expect" => "Check the live radio state. Playback stops if the result differs.",
        "snapshot" => {
            "Save the entire running radio, including its virtual card and queued signals."
        }
        "rewind" => "Restore the last execution snapshot from this boot.",
        "station" | "signal" => {
            "Place a simulated carrier on the receiver. No signal goes over the air."
        }
        "waypoint" => "Schedule a GPS fix or loss of reception on the guest clock.",
        "aprs" => "Deliver a local APRS report to the firmware receive task.",
        "wait" => {
            "Let the guest process timers and scheduled events. Playback speed only affects the pause between steps."
        }
        "scan" => {
            "Start scanning the band. The receiver can stop when it finds a simulated signal."
        }
        "tone" => "Cycle the tone mode. Compare the tone indicator with the station configuration.",
        "inspect" | "lab" => "Read the guest diagnostics without pressing a key.",
        _ => {
            "Step once to see how the radio responds. Choose Take over to try the controls yourself."
        }
    }
}

impl App {
    fn send_step(&mut self) -> Result<()> {
        ensure!(self.request == Pending::None, "wait for the previous step");
        self.worker
            .commands
            .as_ref()
            .context("worker closed")?
            .try_send((Request::Play(self.player.done), None))
            .context("playing step")?;
        self.player.inflight = true;
        self.request = Pending::Action;
        Ok(())
    }

    fn seek(&mut self, ctx: &Context, target: usize) -> Result<()> {
        self.worker = Worker::start(self.source.clone(), ctx.clone())?;
        self.request = Pending::Action;
        self.player = Player {
            seek: target,
            fast: self.player.fast,
            ..Player::default()
        };
        self.error = None;
        self.screen = None;
        self.texture = None;
        Ok(())
    }

    pub(super) fn playback(&mut self, ui: &mut Ui) -> Result<()> {
        let guide = self.source.guide.as_ref().context("missing guide")?;
        let area = ui.max_rect().shrink(30.0);
        let (left, right) = area.split_left_right_at_fraction(0.53);
        panel::lcd(
            ui,
            left.shrink2(egui::vec2(18.0, 44.0)),
            self.texture.as_ref(),
            self.error.as_deref(),
        );
        if self.screen.is_some()
            && let Some(summary) = self.tools.playback_summary()
        {
            let _status = ui.painter().text(
                left.center_bottom() - egui::vec2(0.0, 12.0),
                egui::Align2::CENTER_CENTER,
                summary,
                egui::FontId::proportional(13.0),
                Color32::from_rgb(171, 194, 210),
            );
        }
        let mut side = ui.new_child(egui::UiBuilder::new().max_rect(right.shrink(12.0)));
        let _header = side.colored_label(
            Color32::from_rgb(110, 218, 203),
            "TH-D75    /    GUIDED PLAYBACK",
        );
        let choice = self.player.guide(
            &mut side,
            guide,
            self.request == Pending::None,
            self.error.as_deref(),
        );
        match choice {
            Control::Step => self.send_step()?,
            Control::Seek(target) => self.seek(ui.ctx(), target)?,
            Control::Setup => self.setup = true,
            Control::Free => {
                self.source.guide = None;
                self.player = Player::default();
                self.pace.reset();
            }
            Control::Wait => return Ok(()),
        }
        ui.ctx().request_repaint();
        Ok(())
    }

    pub(super) fn check_playback(&mut self, ctx: &Context) -> Result<()> {
        let count = self
            .source
            .guide
            .as_ref()
            .context("missing replay")?
            .steps()
            .len();
        loop {
            let frame = check_input(self, ctx, None)?;
            self.accept(ctx, frame)?;
            if self.player.done == count {
                break;
            }
            self.send_step()?;
        }
        println!(
            "Passed {count} steps. Final view {:?}",
            self.screen.as_ref().context("missing LCD")?.state
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn isolate_desktop_replays() -> Result<(), Box<dyn std::error::Error>> {
        for flag in ["--profile", "--capture-dir", "--record", "--compare"] {
            let args = ["stock", "--demo", "aprs", flag]
                .into_iter()
                .chain(matches!(flag, "--profile" | "--capture-dir").then_some("path"))
                .map(Into::into);
            let _error = crate::parse(args)
                .err()
                .with_context(|| format!("allowed {flag} with a guide"))?;
        }
        Ok(())
    }

    #[test]
    fn guides_parse_and_do_not_advance_until_acknowledged() -> Result<(), Box<dyn std::error::Error>>
    {
        let ctx = Context::default();
        for &(id, _, _) in DEMOS {
            let guide = Guide::demo(id)?;
            let mut player = Player {
                inflight: true,
                ..Player::default()
            };
            ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = player.guide(ui, &guide, false, None);
            })
            .drop_without_applying_deltas();
            assert_eq!(player.done, 0);
            player.accept();
            player.accept();
            assert_eq!(player.done, 1);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn backward_across_a_power_cycle_restores_the_initial_radio()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
        let (mut source, _) =
            crate::parse([dir, "--demo".into(), "first-steps".into()].into_iter())?;
        source.boot = std::env::var_os("THD75_BOOT").map(PathBuf::from);
        let ctx = Context::default();
        let mut app = App::new(source, &ctx)?;
        let start = check_input(&mut app, &ctx, None)?;
        let home = start.screen.rgb.clone();
        app.accept(&ctx, start)?;
        app.send_step()?;
        app.check_playback(&ctx)?;
        app.seek(&ctx, 0)?;
        let frame = check_input(&mut app, &ctx, None)?;
        check(frame.screen.rgb == home, "Home changed after restart")?;
        Ok(())
    }
}
