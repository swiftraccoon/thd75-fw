// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! GUI operations with firmware-dependent outcomes. A declined request
//! can still alter guest state. Reproduce it before the next checkpoint.
//! Exports target the virtual card only and never name a host path.

use anyhow::{Result, ensure};
use thd75_emu::{MicKey, Radio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    Tune(u32),
    Recall(u16),
    Scan,
    GroupScan,
    ToggleFm,
    Backup,
    Assign,
    Capture,
}

impl Input {
    pub(super) fn parse(text: &str) -> Result<Option<Self>> {
        if let Some(value) = text.strip_prefix("try-tune:") {
            let khz = value.parse()?;
            ensure!((1..=999_999).contains(&khz), "expected 1–999999 kHz");
            return Ok(Some(Self::Tune(khz)));
        }
        if let Some(value) = text.strip_prefix("try-recall:") {
            return Ok(Some(Self::Recall(super::channel(value)?)));
        }
        Ok(Some(match text {
            "try-scan" => Self::Scan,
            "try-group-scan" => Self::GroupScan,
            "toggle-fm" => Self::ToggleFm,
            "backup" => Self::Backup,
            "assign-capture" => Self::Assign,
            "capture" => Self::Capture,
            _ => return Ok(None),
        }))
    }

    pub(super) fn apply(self, radio: &mut Radio) -> Result<()> {
        match self {
            Self::Tune(khz) => radio.try_tune(khz).map(drop),
            Self::Recall(n) => radio.try_recall_memory(n).map(drop),
            Self::Scan => radio.try_start_scan().map(drop),
            Self::GroupScan => radio.try_start_group_scan().map(drop),
            Self::ToggleFm => radio.set_fm_mode(!radio.fm_mode()?),
            Self::Backup => radio.export_config().map(drop),
            Self::Assign => radio.assign_capture(MicKey::Pf1),
            Self::Capture => radio.capture(MicKey::Pf1).map(drop),
        }
    }
}
