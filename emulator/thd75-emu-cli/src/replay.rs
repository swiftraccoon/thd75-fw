// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The CLI and the desktop share one bounded, line-oriented action grammar.

use std::{fs::File, io::Read, path::Path};

use anyhow::{Context, Result, ensure};
use thd75_emu::{DspMode, Radio, Snapshot};

use super::{Action, Session, session::preserves_spaces};

const LIMIT: u64 = 1_048_576;

/// One parsed action and its optional tutorial caption.
#[derive(Debug)]
pub struct Step {
    line: usize,
    command: String,
    hint: String,
    action: Action,
}

impl Step {
    /// One-based line number in the original text.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// Original action, including significant spaces.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    /// Caption supplied by the preceding `//>` comment.
    #[must_use]
    pub fn hint(&self) -> &str {
        &self.hint
    }

    /// Run one action on a temporary desktop guest. Keep the same snapshot
    /// slot for consecutive steps, and clear it when replacing the guest.
    /// See [`Replay`] for the complete loop.
    ///
    /// # Errors
    /// Returns the source line and reason if an action or assertion fails.
    /// A failing action can leave changes on the guest. Recreate the radio
    /// and replay the successful prefix to recover the previous state.
    pub fn play(&self, radio: &mut Radio, point: &mut Option<Snapshot>) -> Result<()> {
        let mut session = Session::playback(point.take());
        let result = self.action.clone().apply(radio, &mut session);
        *point = session.point;
        result.with_context(|| format!("line {} ({})", self.line, self.command))
    }
}

/// A complete replay validated before starting the guest.
///
/// ```no_run
/// use std::path::Path;
/// use thd75_emu::{DspMode, Radio};
/// use thd75_emu_cli::Replay;
///
/// # fn main() -> anyhow::Result<()> {
/// let script = Replay::desktop("snapshot\ntune:145500\nexpect:hz:145500000\nrewind")?;
/// let mut radio = Radio::open(Path::new("stock"), None, None, DspMode::Reply, None)?;
/// let mut point = None;
/// for step in script.steps() {
///     step.play(&mut radio, &mut point)?;
/// }
/// # Ok(()) }
/// ```
#[derive(Debug)]
pub struct Replay(Vec<Step>);

impl Replay {
    pub(super) fn read_text(path: &Path) -> Result<String> {
        let mut data = String::new();
        let _ = File::open(path)?
            .take(LIMIT + 1)
            .read_to_string(&mut data)?;
        ensure!(data.len() as u64 <= LIMIT, "script exceeds 1 MiB");
        Ok(data)
    }

    /// Read a desktop replay from local storage.
    ///
    /// # Errors
    /// Returns file, encoding, size or action errors.
    pub fn read(path: &Path) -> Result<Self> {
        Self::desktop(&Self::read_text(path)?)
            .with_context(|| format!("reading {}", path.display()))
    }

    /// Parse a guide for a single temporary radio.
    ///
    /// # Errors
    /// Rejects empty, malformed or oversized scripts and actions requiring
    /// a second guest or access to host files.
    pub fn desktop(data: &str) -> Result<Self> {
        let script = Self::parse(data)?;
        for step in &script.0 {
            ensure!(
                !matches!(step.action, Action::Refresh | Action::PreparePf1),
                "line {} requires the CLI with edited firmware",
                step.line
            );
        }
        Ok(script)
    }

    /// Check whether the selected DSP can accept the scripted inputs.
    /// This does not execute the guest or predict the outcome of a step.
    ///
    /// # Errors
    ///
    /// Returns the first incompatible input and its source line.
    pub fn validate_dsp(&self, mode: DspMode) -> Result<()> {
        for step in &self.0 {
            step.action
                .validate_dsp(mode)
                .with_context(|| format!("line {} ({})", step.line, step.command))?;
        }
        Ok(())
    }

    /// Actions in execution order.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.0
    }

    pub(super) fn into_actions(self) -> Vec<Action> {
        self.0.into_iter().map(|step| step.action).collect()
    }

    pub(super) fn parse(data: &str) -> Result<Self> {
        ensure!(data.len() as u64 <= LIMIT, "script exceeds 1 MiB");
        let mut steps = Vec::new();
        let mut hint = String::new();
        for (index, text) in data.lines().enumerate() {
            let text = text.trim_start();
            if let Some(caption) = text.strip_prefix("//>") {
                caption.trim().clone_into(&mut hint);
            }
            if text.is_empty() || text.starts_with("//") {
                continue;
            }
            let item = if preserves_spaces(text) {
                text
            } else {
                text.trim_end()
            };
            let line = index + 1;
            let action = Action::local(item).with_context(|| format!("line {line}"))?;
            steps.push(Step {
                line,
                command: item.to_owned(),
                hint: std::mem::take(&mut hint),
                action,
            });
        }
        ensure!(!steps.is_empty(), "empty replay script");
        Ok(Self(steps))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_steps_keep_source_positions() -> Result<(), Box<dyn std::error::Error>> {
        let replay = Replay::desktop("//> Set a label\n\n rename:012:Area #1 \n tap:#")?;
        let [a, b] = replay.steps() else {
            return Err("expected two actions".into());
        };
        assert_eq!(a.hint(), "Set a label");
        assert_eq!(a.line(), 3);
        assert_eq!(a.command(), "rename:012:Area #1 ");
        assert_eq!(b.hint(), "");
        for input in [
            "// only",
            "refresh-edits",
            "prepare-pf1",
            "audio:144000000:120:/tmp/x.wav",
        ] {
            assert!(Replay::desktop(input).is_err(), "accepted {input}");
        }
        Ok(())
    }
}
