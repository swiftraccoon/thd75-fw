// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Read-only checkpoints for the replay interpreter. Parse every field
//! before opening firmware so typos cannot apply a prefix of a script.

use super::{channel, keypad_text, view_name};
use anyhow::{Context as _, Result, bail, ensure};
use thd75_emu::Radio;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Check {
    View(String),
    Menu(String),
    Hertz(u32),
    Band(char),
    Memory(Option<u16>),
    Count(usize),
    Channel(u16, Option<u32>),
    Name(u16, String),
    Draft(String),
    Fm(bool),
    Lock(bool),
    Gps(bool),
    Power([u8; 3]),
    Rtc(String),
    Scan(usize, u8),
    Gate(usize, Option<bool>),
    Level(usize, u8),
    Squelch(usize, bool),
    Lcd(String),
    Settings(String),
    Card(String),
}

fn flag(s: &str) -> Result<bool> {
    match s {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => bail!("expected on or off"),
    }
}
fn digest(s: &str) -> Result<String> {
    ensure!(
        s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected 64 hexadecimal digits"
    );
    Ok(s.to_ascii_lowercase())
}
fn number(s: &str) -> Result<u32> {
    let n = s.parse()?;
    ensure!(n > 0, "expected a nonzero frequency in Hz");
    Ok(n)
}
impl Check {
    pub(super) fn parse(s: &str) -> Result<Self> {
        let (kind, value) = s.split_once(':').context("expected expect:FIELD:VALUE")?;
        Ok(match kind {
            "view" => {
                ensure!(
                    matches!(
                        value,
                        "Home" | "Grid" | "Group" | "Item" | "Editor" | "Panel"
                    ),
                    "invalid view"
                );
                Self::View(value.to_owned())
            }
            "menu" => {
                ensure!(
                    value == "-"
                        || (value.len() == 3
                            && value
                                .bytes()
                                .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'A'))),
                    "invalid menu"
                );
                Self::Menu(value.to_owned())
            }
            "hz" => Self::Hertz(number(value)?),
            "band" if matches!(value, "A" | "B") => Self::Band(value.parse()?),
            "memory" => Self::Memory(if value == "vfo" {
                None
            } else {
                Some(channel(value)?)
            }),
            "count" => {
                let n = value.parse()?;
                ensure!(n <= 1000, "expected 0–1000");
                Self::Count(n)
            }
            "channel" | "name" => {
                let (slot, text) = value
                    .split_once(':')
                    .context("expected channel and value")?;
                let id = channel(slot)?;
                if kind == "name" {
                    Self::Name(id, keypad_text(text)?)
                } else {
                    Self::Channel(
                        id,
                        if text == "empty" {
                            None
                        } else {
                            Some(number(text)?)
                        },
                    )
                }
            }
            "draft" => Self::Draft(super::draft_text(value)?),
            "fm" => Self::Fm(flag(value)?),
            "locked" => Self::Lock(flag(value)?),
            "gps" => Self::Gps(flag(value)?),
            "power" => Self::Power(super::dsp::power(value)?),
            "rtc" => {
                Radio::validate_rtc_time(value)?;
                Self::Rtc(value.replace('T', " "))
            }
            "level" | "scan" | "squelch" | "tone" => {
                let (band, text) = value.split_once(':').context("expected band and value")?;
                let index = match band {
                    "A" => 0,
                    "B" => 1,
                    _ => bail!("expected band A or B"),
                };
                match kind {
                    "level" => Self::Level(index, text.parse()?),
                    "scan" => Self::Scan(index, text.parse()?),
                    "tone" => Self::Gate(
                        index,
                        if text == "none" {
                            None
                        } else {
                            Some(flag(text)?)
                        },
                    ),
                    _ => Self::Squelch(index, flag(text)?),
                }
            }
            "lcd" => Self::Lcd(digest(value)?),
            "settings" => Self::Settings(digest(value)?),
            "sd" => Self::Card(digest(value)?),
            _ => bail!("invalid expectation {s:?}"),
        })
    }

    pub(super) fn verify(&self, radio: &Radio) -> Result<()> {
        match self {
            Self::View(v) => equal(v.as_str(), view_name(radio.screen()?.state)),
            Self::Menu(v) => equal(v.as_str(), radio.screen()?.code.as_deref().unwrap_or("-")),
            Self::Hertz(hz) => equal(*hz, radio.frequency_hz()?),
            Self::Band(band) => equal(*band, radio.active_band()?),
            Self::Memory(id) => equal(*id, radio.memory_channel()?),
            Self::Count(n) => equal(*n, radio.memory_channels()?.len()),
            Self::Channel(n, hz) => equal(
                *hz,
                radio
                    .memory_channels()?
                    .iter()
                    .find(|c| c.number == *n)
                    .map(|c| c.frequency_hz),
            ),
            Self::Name(n, text) => equal(Some(text.as_str()), radio.memory_name(*n)?.as_deref()),
            Self::Draft(text) => equal(Some(text.as_str()), radio.text_draft()?.as_deref()),
            Self::Fm(v) => equal(*v, radio.fm_mode()?),
            Self::Lock(v) => equal(*v, radio.keypad_locked()?),
            Self::Gps(v) => equal(*v, radio.gps_position()?.is_some()),
            Self::Power(v) => equal(*v, radio.power_samples()?),
            Self::Rtc(v) => equal(v.as_str(), radio.rtc_time()?.as_str()),
            Self::Scan(i, v) => equal(Some(v), radio.scan_modes()?.get(*i)),
            Self::Level(i, v) => equal(Some(v), radio.signal_levels()?.get(*i)),
            Self::Squelch(i, v) => equal(Some(v), radio.squelch_open()?.get(*i)),
            Self::Gate(i, v) => equal(Some(v), radio.tone_matches()?.get(*i)),
            Self::Lcd(v) => equal(v.as_str(), radio.frame_digest()?.as_str()),
            Self::Settings(v) => equal(v.as_str(), radio.storage_digests().0.as_str()),
            Self::Card(v) => equal(v.as_str(), radio.storage_digests().1.as_str()),
        }
    }
}

fn equal<T: std::fmt::Debug + PartialEq + Copy>(want: T, got: T) -> Result<()> {
    ensure!(want == got, "expected {want:?}, observed {got:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_bad_expectations_in_preflight() -> Result<(), Box<dyn std::error::Error>> {
        for bad in [
            "",
            "menu:10",
            "view:main",
            "name:1000:A",
            "channel:012:0",
            "tone:C:off",
            "level:B:256",
            "sd:1234",
            "gps:true",
            "power:10:99",
            "rtc:2026-02-29T00:00:00",
            "band:X",
            "memory:1001",
            "count:1002",
        ] {
            assert!(Check::parse(bad).is_err(), "accepted {bad}");
        }
        assert_eq!(Check::parse("memory:vfo")?, Check::Memory(None));
        assert_eq!(Check::parse("tone:A:none")?, Check::Gate(0, None));
        assert_eq!(
            Check::parse("channel:999:145500000")?,
            Check::Channel(999, Some(145_500_000))
        );
        assert_eq!(
            Check::parse("name:012:A B ")?,
            Check::Name(12, "A B ".into())
        );
        Ok(())
    }
}
