// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! One execution snapshot per guest, including in two-radio comparisons.

use super::{Action, Options};
use anyhow::{Context, Result};
use std::path::Path;
use thd75_emu::{Radio, Snapshot};

pub(super) struct Session<'a> {
    /// Only interactive CLI sessions can reload sections or prepare a preview.
    preview: Option<(&'a Path, &'a Options)>,
    pub(super) point: Option<Snapshot>,
}
impl<'a> Session<'a> {
    pub(super) const fn new(source: &'a Path, options: &'a Options) -> Self {
        Self {
            preview: Some((source, options)),
            point: None,
        }
    }

    pub(super) const fn playback(point: Option<Snapshot>) -> Self {
        Self {
            preview: None,
            point,
        }
    }

    pub(super) fn snapshot(&mut self, radio: &Radio) -> Result<()> {
        self.point = Some(radio.snapshot()?);
        Ok(())
    }

    pub(super) fn rewind(&self, radio: &mut Radio) -> Result<()> {
        radio.rewind(
            self.point
                .as_ref()
                .context("save a snapshot before rewind")?,
        )
    }

    pub(super) fn prepare_pf1(&mut self, radio: &mut Radio) -> Result<()> {
        let (_, options) = self.preview.context("prepare-pf1 requires a CLI preview")?;
        options.require_pf_preview()?;
        radio.preview_front_capture()?;
        self.point = None;
        Ok(())
    }

    pub(super) fn refresh(&mut self, radio: &mut Radio) -> Result<()> {
        let (source, options) = self
            .preview
            .context("refresh-edits requires a CLI preview")?;
        let edits = options
            .patched
            .as_deref()
            .context("refresh-edits requires --patched")?;
        let restarted = radio.refresh_edits(source, options.boot.as_deref(), edits)?;
        self.point = None;
        if restarted {
            eprintln!("Restarted at Home with edited firmware.");
        } else {
            eprintln!("Updated menu labels in place.");
        }
        Ok(())
    }
}

pub(super) fn inspect(radio: &Radio) -> Result<()> {
    let s = radio.guest_state()?;
    eprintln!(
        "PC {:#010x}  SP {:#010x}  CPSR {:#010x}  task {}  event {}  settings programs {}",
        s.pc, s.sp, s.cpsr, s.task, s.event, s.transactions
    );
    eprintln!(
        "RX {:?} Hz  scan {:?}  level {:?}  squelch {:?}  RTC {}",
        radio.receiver_frequencies()?,
        radio.scan_modes()?,
        radio.signal_levels()?,
        radio.squelch_open()?,
        radio.rtc_time()?
    );
    Ok(())
}

pub(super) fn menus(radio: &Radio) -> Result<()> {
    let catalog = radio.menu_catalog()?;
    for entry in &catalog {
        let visibility = if entry.visible { "shown" } else { "hidden" };
        println!(
            "{}  {visibility:6}  {} / {} / {}",
            entry.code, entry.category, entry.group, entry.label
        );
    }
    println!(
        "{} of {} menu titles visible",
        catalog.iter().filter(|e| e.visible).count(),
        catalog.len()
    );
    Ok(())
}

// Load and parse every line before opening a profile. Only actions are
// accepted, so scripts cannot select host paths or enable file output.
pub(super) fn read_script(path: &Path, actions: &mut Vec<Action>) -> Result<()> {
    let data = super::Replay::read_text(path)?;
    actions.extend(parse_script(&data).with_context(|| format!("reading {}", path.display()))?);
    Ok(())
}

pub(super) fn preserves_spaces(text: &str) -> bool {
    [
        "rename:",
        "text:",
        "message:",
        "expect:name:",
        "expect:draft:",
        "station:",
    ]
    .into_iter()
    .any(|op| text.starts_with(op))
}

fn parse_script(data: &str) -> Result<Vec<Action>> {
    Ok(super::Replay::parse(data)?.into_actions())
}

#[cfg(test)]
mod tests {
    use super::*;
    use thd75_emu::PanelKey;

    #[test]
    fn replay_keeps_keypad_and_name_characters() -> Result<(), Box<dyn std::error::Error>> {
        let script = "  // heading\r\n  #  \r\nrename:012:Area #1 \r\n  signal-hz:144012500:128\n";
        assert_eq!(
            parse_script(script)?,
            [
                Action::Tap(PanelKey::Hash),
                Action::Rename(12, "Area #1 ".into()),
                Action::Signal(144_012_500, 128),
            ]
        );
        for invalid in [
            "// only a comment",
            "menu\n--profile saved",
            "menu\n--replay another",
            "menu\n--export-config out",
            "quit",
            "frame\ntune:0",
        ] {
            assert!(parse_script(invalid).is_err(), "accepted {invalid:?}");
        }
        Ok(())
    }
}
