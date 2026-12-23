// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Opt-in, in-memory recording of completed guest inputs. Host path names
//! and file contents are never part of a replay. Only explicit saves write
//! a script. The CLI owns the script grammar and enforces a 1 MiB limit.

use crate::{Command, Request, Source, capture, tools};
use anyhow::{Result, ensure};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};
use thd75_emu::{DspMode, PanelKey, Radio, View};

pub(super) struct Recording {
    script: String,
    pub(super) blocked: Option<&'static str>,
}

const LIMIT: usize = 1_048_576;

fn panel(action: Command) -> String {
    match action {
        Command::Press(k) => PanelKey::from(k).to_string(),
        Command::Tap(k) => format!("tap:{k}"),
        Command::Hold(k) => format!("hold:{k}"),
        Command::TimedHold(k, t) => format!("hold:{k}:{t}"),
        Command::Chord(a, b, t) => format!("chord:{a}:{b}:{t}"),
        Command::Turn(steps) => format!("turn:{steps}"),
        Command::Advance(t) => format!("wait:{t}"),
        Command::Wait => "wait:120".into(),
        Command::Cancel => "cancel".into(),
        Command::Power => "power-cycle".into(),
        Command::Restart => "reload".into(),
        Command::Remount => "remount".into(),
        Command::ToggleFm => "toggle-fm".into(),
        Command::Assign => "assign-capture".into(),
        Command::Save => "capture".into(),
        Command::Backup => "backup".into(),
        Command::Setup | Command::Tools | Command::Pause => String::new(),
    }
}

impl Recording {
    pub(super) fn new(source: &Source) -> Result<Self> {
        ensure!(
            source.profile.is_none() && source.import.is_none() && !source.compare,
            "Record a fresh temporary radio without a restore or comparison."
        );
        let dsp = match source.dsp {
            DspMode::Reply => "reply",
            DspMode::Firmware => "firmware-dsp",
            DspMode::Timeout => "timeout",
        };
        let boot = if source.boot.is_some() {
            "Boot Program"
        } else {
            "application reset"
        };
        let script = format!(
            "// V1.03 {boot}. Replay on the same build with --clock --{dsp} --boot-input {}.\n",
            source.boot_input
        );
        Ok(Self {
            script,
            blocked: None,
        })
    }

    pub(super) fn append(&mut self, request: &Request) {
        if self.blocked.is_some() {
            return;
        }
        let line = match request {
            Request::Play(_) => return,
            Request::Panel(c) => panel(*c),
            Request::Tool(a) => {
                let Some(text) = a.script() else {
                    self.blocked = Some(
                        "SD imports and live firmware reloads need external data. Start a new recording in Setup.",
                    );
                    return;
                };
                text
            }
        };
        if line.is_empty() {
            return;
        }
        if line.contains(['\n', '\r']) || self.script.len() + line.len() + 1 > LIMIT {
            self.blocked =
                Some("Replay contains unsupported text or exceeds 1 MiB. Start a new recording.");
            return;
        }
        self.script.push_str(&line);
        self.script.push('\n');
    }

    fn checks(&self, radio: &Radio) -> Result<String> {
        if let Some(message) = self.blocked {
            anyhow::bail!(message);
        }
        let screen = radio.screen()?;
        let mut text = String::new();
        writeln!(text, "expect:view:{:?}", screen.state)?;
        if let Some(code) = screen.code {
            writeln!(text, "expect:menu:{code}")?;
        }
        if screen.state == View::Home {
            writeln!(text, "expect:band:{}", radio.active_band()?)?;
            writeln!(text, "expect:hz:{}", radio.frequency_hz()?)?;
        }
        let (settings, sd) = radio.storage_digests();
        writeln!(text, "expect:lcd:{}", radio.frame_digest()?)?;
        writeln!(text, "expect:settings:{settings}\nexpect:sd:{sd}")?;
        ensure!(
            self.script.len() + text.len() <= LIMIT,
            "Replay exceeds 1 MiB"
        );
        Ok(text)
    }

    pub(super) fn checkpoint(&mut self, radio: &Radio) -> Result<()> {
        let text = self.checks(radio)?;
        self.script.push_str(&text);
        Ok(())
    }

    pub(super) fn save(&self, radio: &Radio, dir: &Path) -> Result<PathBuf> {
        let last = self.checks(radio)?;
        let text = format!("{}{last}", self.script);
        capture::save_numbered(dir, text.as_bytes(), "txt")
    }
}

/// Finish the opt-in, headless round trip through the same worker that
/// handles the GUI Save replay button. No input or output file is reused.
pub(super) fn save_check(app: &mut crate::App, ctx: &eframe::egui::Context) -> Result<()> {
    use anyhow::Context as _;
    let request = Request::Tool(tools::Action::SaveReplay);
    app.worker
        .commands
        .as_ref()
        .context("closed worker")?
        .try_send((request, app.source.capture.clone()))?;
    let frame = app
        .worker
        .replies
        .recv_timeout(std::time::Duration::from_secs(90))??;
    match &frame.response {
        Some(Ok(tools::Reply::SavedReplay(file))) => println!("Saved replay at {}", file.display()),
        Some(Err(e)) => anyhow::bail!("Save replay failed: {e:#}"),
        _ => anyhow::bail!("missing replay confirmation"),
    }
    app.accept(ctx, frame)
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
    fn replay_header_uses_the_selected_dsp() -> Result<(), Box<dyn std::error::Error>> {
        for mode in ["--reply", "--firmware-dsp", "--timeout"] {
            let (source, _) =
                crate::parse(["stock", "--record", mode].into_iter().map(Into::into))?;
            assert!(
                Recording::new(&source)?.script.contains(mode),
                "missing replay flag {mode}"
            );
        }
        Ok(())
    }

    #[test]
    fn preserves_idle_waits_chords_and_trailing_spaces() -> Result<(), Box<dyn std::error::Error>> {
        let mut rec = Recording {
            script: String::new(),
            blocked: None,
        };
        rec.append(&Request::Panel(Command::Advance(4)));
        rec.append(&Request::Panel(Command::Chord(
            PanelKey::Ab,
            PanelKey::Hash,
            0,
        )));
        rec.append(&Request::Tool(tools::Action::Draft("A: ".into())));
        check(
            rec.script == "wait:4\nchord:ab:#:0\ntext:A: \n",
            "wrong recorded script",
        )?;
        rec.append(&Request::Tool(tools::Action::Refresh));
        check(
            rec.blocked.is_some(),
            "live reload recorded without source data",
        )?;
        Ok(())
    }
}
