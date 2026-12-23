// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Translate GUI requests into CLI actions. Read-only displays can be
//! skipped. Any external input must stop the recording.

use super::{Action, files, memories};

impl memories::Action {
    fn script(&self) -> String {
        match self {
            Self::Read => String::new(),
            Self::Tune(khz) => format!("try-tune:{khz}"),
            Self::Recall(n) => format!("try-recall:{n:03}"),
            Self::Store(n) => format!("store:{n:03}"),
            Self::Rename(n, name) => format!("rename:{n:03}:{name}"),
            Self::Clear(n) => format!("clear:{n:03}"),
            Self::Group(n, g) => format!("group:{n:03}:{g}"),
            Self::Lockout(n, v) => format!("lockout:{n:03}:{}", if *v { "on" } else { "off" }),
            Self::Link(n, g) => format!(
                "link:{n}:{}",
                g.map_or_else(|| "off".into(), |i| i.to_string())
            ),
            Self::Limit(pair, upper) => format!("store:{}{pair}", if *upper { "u" } else { "l" }),
            Self::GroupScan => "try-group-scan".into(),
            Self::ProgramScan => "try-scan".into(),
        }
    }
}

impl Action {
    pub(crate) fn script(&self) -> Option<String> {
        Some(match self {
            Self::Signal(hz, level) => format!("signal-hz:{hz}:{level}"),
            Self::Clear => "clear-signals".into(),
            Self::Scan => "try-scan".into(),
            Self::Stop => "stop-scan".into(),
            Self::Direction(up) => if *up { "scan-up" } else { "scan-down" }.into(),
            Self::Snapshot => "snapshot".into(),
            Self::Rewind => "rewind".into(),
            Self::Select(code) => format!("select:{}", std::str::from_utf8(code).ok()?),
            Self::Draft(text) => format!("text:{text}"),
            Self::Lab(a) => a.script(),
            Self::Memories(a) => a.script(),
            Self::Audio(_) | Self::Refresh | Self::Files(files::Action::Import { .. }) => {
                return None;
            }
            Self::PreparePf1 => "prepare-pf1".into(),
            Self::Files(_)
            | Self::Catalog
            | Self::DspReport(_)
            | Self::DspReceiver(_)
            | Self::CopyProfile
            | Self::Checkpoint
            | Self::SaveReplay => String::new(),
        })
    }
}
