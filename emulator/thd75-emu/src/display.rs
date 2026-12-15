// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Observe the firmware's display messages before the sender reuses its buffers.
use crate::machine::{Cpu, num, watch};
use anyhow::{Context, Result, bail, ensure};
use unicorn_engine::RegisterARM as Reg;

pub(crate) const FRAME: u64 = 0xc234_9a40;
const EVENT: u64 = 0xc23e_5628;

/// The radio's LCD width in pixels.
pub const WIDTH: usize = 240;
/// The radio's LCD height in pixels.
pub const HEIGHT: usize = 180;

/// One front-panel press and release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Toggle between Home and the icon grid.
    Menu,
    /// Move up in the grid or list.
    Up,
    /// Move down in the grid or list.
    Down,
    /// Move left on the grid or leave a list.
    Left,
    /// Move right on the grid.
    Right,
    /// Open the selected icon or an available group.
    Enter,
}

impl Key {
    pub(crate) const fn scan(self) -> u8 {
        match self {
            Self::Menu => 0x32,
            Self::Up => 0x43,
            Self::Down => 0x42,
            Self::Left => 0x41,
            Self::Right => 0x40,
            Self::Enter => 0x14,
        }
    }
}

/// Navigation depth as reported by the guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// Normal operating display with the menu closed.
    Home,
    /// Grid of nine category icons.
    Grid,
    /// Group list for a category, with identifiers such as `94-`.
    Group,
    /// Individual settings, where browsing stops before editing.
    Item,
}

/// One observed display with the navigation choices for that frame.
pub struct Screen {
    /// Packed RGB8, top row first, 240 × 180 pixels (129,600 bytes).
    pub rgb: Vec<u8>,
    /// Firmware menu identifier, such as 94- or 942.
    pub code: Option<String>,
    /// True when the current selection can be opened in the read-only browser.
    pub can_enter: bool,
    /// Current navigation depth.
    pub state: View,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screen")
            .field("state", &self.state)
            .field("code", &self.code)
            .field("can_enter", &self.can_enter)
            .field("rgb_bytes", &self.rgb.len())
            .finish()
    }
}

impl Screen {
    /// Whether the browser can deliver this key on the observed screen.
    /// Read a fresh screen after each action.
    #[must_use]
    pub fn allows(&self, key: Key) -> bool {
        allowed(self.state, self.can_enter, key)
    }
}

pub(crate) fn allowed(state: View, enter: bool, key: Key) -> bool {
    match key {
        Key::Menu => matches!(state, View::Home | View::Grid),
        Key::Up | Key::Down | Key::Left => state != View::Home,
        Key::Right => state == View::Grid,
        Key::Enter => enter && matches!(state, View::Group | View::Grid),
    }
}

#[derive(Default)]
pub(crate) struct Display {
    number: Option<String>,
    rows: Option<(View, u32)>,
    last: Option<(View, Option<String>)>,
}

impl Display {
    pub(crate) fn after(view: View, code: Option<String>) -> Self {
        Self {
            last: Some((view, code)),
            ..Self::default()
        }
    }
}

pub(crate) fn install(cpu: &mut Cpu<'_>) -> Result<()> {
    let _ = watch(cpu, 0xc003_da72, |cpu| {
        let p = cpu.reg_read(Reg::R0)?;
        let size = cpu.reg_read(Reg::R1)?;
        if !matches!(size, 44 | 64) {
            return Ok(());
        }
        match (size, num(cpu, p + 4, 4)?) {
            (44, 0x60_00f1) if num(cpu, p + 12, 2)? == 1 => {
                let ptr = u64::from(num(cpu, p + 36, 4)?);
                ensure!(
                    (0xc000_0000..=0xc3ff_fffc).contains(&ptr),
                    "invalid menu label pointer"
                );
                let mut buf = [0u8; 4];
                cpu.mem_read(ptr, &mut buf)?;
                if buf[3] == 0 && buf[..3].is_ascii() {
                    cpu.get_data_mut().display.number =
                        Some(std::str::from_utf8(&buf[..3])?.to_owned());
                }
            }
            (64, kind @ (0x60_0191 | 0x60_0101)) => {
                let view = if kind == 0x60_0191 {
                    View::Group
                } else {
                    View::Item
                };
                let cursor = num(cpu, p + 16, 2)?;
                let rows = &mut cpu.get_data_mut().display.rows;
                ensure!(
                    rows.is_none() || *rows == Some((view, cursor)),
                    "conflicting list updates {rows:?}, {view:?} {cursor}"
                );
                *rows = Some((view, cursor));
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(())
}

fn group_is_open(code: &str, cursor: u32, fm: bool) -> bool {
    let &[icon @ b'1'..=b'9', row @ b'0'..=b'9', b'-'] = code.as_bytes() else {
        return false;
    };
    // Row counts for the nine V1.03 categories. Menu 710 is visible only
    // after FM Radio Mode is saved, even when the cursor reaches 71-.
    let counts = [9, 4, 2, 2, 10, 6, 2, 5, 10];
    counts
        .get(usize::from(icon - b'1'))
        .is_some_and(|&count| row - b'0' < count)
        && u32::from(row - b'0') == cursor
        && (code != "71-" || fm)
}

pub(crate) fn navigation(cpu: &Cpu<'_>) -> Result<(View, Option<String>, bool)> {
    let display = &cpu.get_data().display;
    match num(cpu, EVENT, 1)? {
        0 => Ok((View::Home, None, false)),
        1 => Ok((View::Grid, None, true)),
        2 => {
            let Some((state, cursor)) = display.rows else {
                // A one-item list may ignore an arrow and leave the LCD untouched.
                // Keep Back available but never re-use stale Enter permission.
                let (view, code) = display.last.clone().context("missing list update")?;
                return Ok((view, code, false));
            };
            let code = display
                .number
                .as_deref()
                .context("missing menu identifier")?;
            let enter =
                state == View::Group && group_is_open(code, cursor, num(cpu, 0xc0c0_1040, 1)? == 1);
            Ok((state, Some(code.to_owned()), enter))
        }
        event => bail!("unexpected navigation state {event}"),
    }
}

pub(crate) fn frame(cpu: &Cpu<'_>) -> Result<Vec<u8>> {
    Ok(cpu.mem_read_as_vec(FRAME, WIDTH * HEIGHT * 2)?)
}

fn rgb(bytes: &[u8]) -> Result<Vec<u8>> {
    let (pairs, remainder) = bytes.as_chunks::<2>();
    ensure!(remainder.is_empty(), "incomplete RGB565 pixel");
    let mut pixels = Vec::with_capacity(WIDTH * HEIGHT * 3);
    for &pair in pairs {
        let px = u16::from_le_bytes(pair);
        pixels.extend([
            u8::try_from((px >> 11) * 255 / 31)?,
            u8::try_from(((px >> 5) & 63) * 255 / 63)?,
            u8::try_from((px & 31) * 255 / 31)?,
        ]);
    }
    Ok(pixels)
}

pub(crate) fn screen(cpu: &Cpu<'_>) -> Result<Screen> {
    let (state, code, can_enter) = navigation(cpu)?;
    Ok(Screen {
        rgb: rgb(&frame(cpu)?)?,
        state,
        code,
        can_enter,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_pixel_order_and_range() -> Result<()> {
        assert_eq!(
            rgb(&[0, 0xf8, 0xe0, 7, 31, 0, 255, 255])?,
            [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]
        );
        assert!(rgb(&[0]).is_err());
        Ok(())
    }

    #[test]
    fn opens_only_current_groups() {
        assert!(!allowed(View::Item, true, Key::Enter));
        assert!(!allowed(View::Group, false, Key::Enter));
        assert!(!group_is_open("71-", 1, false));
        assert!(group_is_open("71-", 1, true));
        assert!(!group_is_open("94-", 3, true));
        assert!(group_is_open("94-", 4, false));
        assert!(!group_is_open("999", 9, true));
    }
}
