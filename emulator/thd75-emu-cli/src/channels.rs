// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Memory and scan actions for the scripted frontend.

use super::channel;
use anyhow::{Context as _, Result, bail, ensure};
use thd75_emu::Radio;

pub(super) const USAGE: &str =
    "Channels: memories (stderr)  group:012:2  lockout:012:on|off  link:0:2|off (slots and groups 0–29)
Scanning: group-scan (from MR)  scan-up  scan-down  store:l0  store:u0 (program scan pairs 0–49)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    List,
    Group(u16, u8),
    Lockout(u16, bool),
    Link(u8, Option<u8>),
    GroupScan,
    Direction(bool),
    Limit(u8, bool),
}

fn index(text: &str, count: u8) -> Result<u8> {
    let valid = !text.is_empty() && text.len() <= 2 && text.bytes().all(|b| b.is_ascii_digit());
    if valid {
        let value = text.parse::<u8>()?;
        if value < count {
            return Ok(value);
        }
    }
    bail!("expected an index from 0 to {}", count - 1)
}

impl Action {
    pub(super) fn parse(name: &str) -> Option<Result<Self>> {
        match name {
            "memories" => return Some(Ok(Self::List)),
            "group-scan" => return Some(Ok(Self::GroupScan)),
            "scan-up" | "scan-down" => return Some(Ok(Self::Direction(name == "scan-up"))),
            _ => {}
        }
        let (kind, rest) = name.split_once(':')?;
        match kind {
            "group" | "lockout" | "link" => Some(Self::property(kind, rest)),
            "store" if rest.starts_with(['l', 'u', 'L', 'U']) => {
                let (side, value) = rest.split_at(1);
                Some(index(value, 50).map(|n| Self::Limit(n, side.eq_ignore_ascii_case("u"))))
            }
            _ => None,
        }
    }

    fn property(kind: &str, rest: &str) -> Result<Self> {
        let (target, value) = rest
            .split_once(':')
            .context("expected a target and a value")?;
        Ok(match kind {
            "group" => Self::Group(channel(target)?, index(value, 30)?),
            "lockout" => Self::Lockout(
                channel(target)?,
                match value {
                    "on" => true,
                    "off" => false,
                    _ => bail!("expected lockout:CHANNEL:on or lockout:CHANNEL:off"),
                },
            ),
            "link" => Self::Link(
                index(target, 30)?,
                if value == "off" {
                    None
                } else {
                    Some(index(value, 30)?)
                },
            ),
            _ => bail!("unknown memory operation"),
        })
    }

    pub(super) fn apply(self, radio: &mut Radio) -> Result<()> {
        match self {
            Self::List => list(radio),
            Self::Group(n, group) => radio.set_memory_group(n, group),
            Self::Lockout(n, locked) => radio.set_memory_lockout(n, locked),
            Self::Link(slot, group) => radio.set_group_link(slot, group),
            Self::GroupScan => {
                ensure!(
                    radio.try_start_group_scan()?,
                    "firmware declined group link scan"
                );
                Ok(())
            }
            Self::Direction(ascending) => radio.scan_direction(ascending),
            Self::Limit(pair, upper) => radio.store_program_limit(pair, upper),
        }
    }
}

// Keep stdout reserved for LCD digests and binary --pipe frames.
fn list(radio: &Radio) -> Result<()> {
    let rows = radio.memory_channels()?;
    eprintln!(
        "{} memories   Hz           group   lockout   name",
        rows.len()
    );
    for row in rows {
        let lock = if row.locked_out { "on" } else { "off" };
        eprintln!(
            "{:03}          {:9}     {:2}      {lock:3}      {:?}",
            row.number, row.frequency_hz, row.group, row.name
        );
    }
    for (slot, group) in radio.group_links()?.into_iter().enumerate() {
        if let Some(n) = group {
            eprintln!("Link {slot:02}  group {n:02}");
        }
    }
    for pair in 0..50 {
        let (lower, upper) = radio.program_limits(pair)?;
        for (name, limit) in [('L', lower), ('U', upper)] {
            if let Some(hz) = limit {
                eprintln!("{name}{pair}  {hz} Hz");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_actions_are_strict_and_leave_regular_store_alone()
    -> Result<(), Box<dyn std::error::Error>> {
        for (input, expected) in [
            ("memories", Action::List),
            ("group:012:29", Action::Group(12, 29)),
            ("lockout:999:on", Action::Lockout(999, true)),
            ("lockout:0:off", Action::Lockout(0, false)),
            ("link:29:0", Action::Link(29, Some(0))),
            ("link:0:off", Action::Link(0, None)),
            ("group-scan", Action::GroupScan),
            ("scan-up", Action::Direction(true)),
            ("scan-down", Action::Direction(false)),
            ("store:l0", Action::Limit(0, false)),
            ("store:U49", Action::Limit(49, true)),
        ] {
            assert_eq!(Action::parse(input).context("missing action")??, expected);
        }
        for input in [
            "group:000:30",
            "lockout:001:no",
            "lockout:1000:on",
            "link:30:1",
            "link:1:30",
            "store:l50",
            "store:u",
            "store:u-1",
            "group:1",
        ] {
            assert!(
                Action::parse(input).is_some_and(|a| a.is_err()),
                "accepted {input}"
            );
        }
        for input in ["store:pri", "store:000", "scan"] {
            assert!(Action::parse(input).is_none(), "intercepted {input}");
        }
        Ok(())
    }
}
