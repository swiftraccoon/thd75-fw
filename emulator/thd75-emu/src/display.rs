// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Observe the firmware's display messages before the sender reuses its buffers.
use crate::machine::{Cpu, num, watch};
use anyhow::{Context, Result, ensure};
use unicorn_engine::RegisterARM as Reg;

mod catalog;
pub use catalog::MenuEntry;

pub(crate) const FRAME: u64 = 0xc234_9a40;
const EVENT: u64 = 0xc23e_5628;
const GROUP_COUNTS: [u8; 9] = [9, 4, 2, 2, 10, 6, 2, 5, 10];
const CATEGORIES: u64 = 0xc014_c0ec;
const TITLES: u64 = 0xc014_c1a8;
const TITLE_COUNT: u32 = 221;
pub(crate) const CURRENT_TITLE: u64 = 0xc23e_207c;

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
    /// Open a selection or confirm the current editor.
    Enter,
}

impl From<Key> for crate::PanelKey {
    fn from(key: Key) -> Self {
        match key {
            Key::Menu => Self::Menu,
            Key::Up => Self::Up,
            Key::Down => Self::Down,
            Key::Left => Self::Left,
            Key::Right => Self::Right,
            Key::Enter => Self::Enter,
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
    /// Individual settings in a group.
    Item,
    /// A firmware setting editor. The LCD shows the highlighted choice.
    Editor,
    /// A different guest dialog or front-panel operation. Follow the LCD.
    Panel,
}

/// One observed display with the navigation choices for that frame.
pub struct Screen {
    /// Packed RGB8, top row first, 240 × 180 pixels (129,600 bytes).
    pub rgb: Vec<u8>,
    /// Firmware menu identifier, such as 94- or 942.
    pub code: Option<String>,
    /// True when Enter is available on the current screen.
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
    /// Recover the guest framebuffer digest from an exported top-down RGB8 LCD.
    /// The startup picture uses RGB8 directly, matching [`Radio::startup_frame`](crate::Radio::startup_frame).
    ///
    /// # Errors
    /// Rejects an incorrect size or colors outside the guest's RGB565 palette.
    pub fn exported_digest(rgb8: &[u8], startup: bool) -> Result<String> {
        ensure!(rgb8.len() == WIDTH * HEIGHT * 3, "invalid LCD size");
        let raw: Vec<_> = rgb8
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| {
                let pixel =
                    (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3);
                pixel.to_le_bytes()
            })
            .collect();
        ensure!(rgb(&raw)? == rgb8, "unexpected LCD colors");
        Ok(crate::images::digest(if startup { rgb8 } else { &raw }))
    }

    /// Decode a V1.03 screen capture into top-down RGB8 for LCD comparison.
    /// The BMP carries no navigation state or menu metadata.
    ///
    /// # Errors
    /// Rejects an unexpected header, size or color encoding.
    pub fn capture_rgb(bitmap: &[u8]) -> Result<Vec<u8>> {
        rgb(&crate::mic::decode(bitmap)?)
    }

    /// Explain why checked Enter is unavailable on this menu or group.
    /// Some actions have separate controls for the virtual card.
    #[must_use]
    pub fn enter_hint(&self) -> Option<&'static str> {
        if self.can_enter || !matches!(self.state, View::Item | View::Group) {
            return None;
        }
        Some(match self.code.as_deref()? {
            "71-" => "Enable FM Radio Mode at Home to open group 71.",
            "102" => "Select band B and switch to single-band operation.",
            "134" => "Store a priority channel in Pri before enabling Priority Scan.",
            "411" => {
                "Clearing the track log is a one-time action. Checked browsing leaves the log intact."
            }
            "800" => "Use Back up at Home to create a virtual .D75 backup.",
            "810" => {
                "Use Restore .D75 in Setup to review a virtual backup before replacing settings."
            }
            "801" | "802" | "803" | "811" | "812" | "813" => {
                "This list or voice transfer is outside the virtual configuration backup workflow."
            }
            "820" => "Use Remount at Home to cycle the virtual card.",
            "830" | "999" => {
                "Checked browsing skips format and reset. Start a temporary radio for a clean session."
            }
            "931" | "932" | "933" | "934" | "935" => {
                "This operation requires a device connection that the emulator does not model."
            }
            _ => "This dialog has no checked Enter path in the emulator.",
        })
    }

    /// Whether the browser can deliver this key on the observed screen.
    /// Read a fresh screen after each action.
    #[must_use]
    pub fn allows(&self, key: Key) -> bool {
        allowed(self.state, self.can_enter, key)
    }
}

pub(crate) fn allowed(state: View, enter: bool, key: Key) -> bool {
    match key {
        Key::Menu => matches!(
            state,
            View::Home | View::Grid | View::Group | View::Item | View::Panel
        ),
        Key::Up | Key::Down | Key::Left => state != View::Home,
        Key::Right => matches!(state, View::Grid | View::Editor | View::Panel),
        Key::Enter => enter,
    }
}

#[derive(Clone, Default)]
pub(crate) struct Display {
    number: Option<String>,
    rows: Option<(View, u32)>,
    has_value: bool,
    last: Option<(View, Option<String>, bool)>,
}

impl Display {
    pub(crate) fn after(view: View, code: Option<String>, enter: bool) -> Self {
        Self {
            last: Some((view, code, enter)),
            ..Self::default()
        }
    }
}

// Summaries use 39-byte buffers, including a terminator. Empty values
// can have space padding. Only inspect the buffer while the UI owns it.
fn summary_present(cpu: &Cpu<'_>, ptr: u64) -> Result<bool> {
    if !(0xc000_0000..=0xc3ff_ffd9).contains(&ptr) {
        return Ok(false);
    }
    let mut bytes = [0; 39];
    cpu.mem_read(ptr, &mut bytes)?;
    Ok(bytes.iter().take_while(|&&b| b != 0).any(|&b| b != b' '))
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
                if buf[3] == 0 && buf[..3].iter().all(|b| b.is_ascii_hexdigit() || *b == b'-') {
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
                if view == View::Item {
                    // The message holds three visible row summaries. Copy
                    // the presence flag while the sender still owns the text.
                    let top = num(cpu, p + 14, 2)?;
                    if let Some(index @ 0..=2) = cursor.checked_sub(top) {
                        let ptr = u64::from(num(cpu, p + 48 + 4 * u64::from(index), 4)?);
                        let has_value = summary_present(cpu, ptr)?;
                        cpu.get_data_mut().display.has_value = has_value;
                    }
                }
                let rows = &mut cpu.get_data_mut().display.rows;
                // A held key can scroll multiple rows in a single action.
                // The last list message describes the final framebuffer.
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
    GROUP_COUNTS
        .get(usize::from(icon - b'1'))
        .is_some_and(|&count| row - b'0' < count)
        && u32::from(row - b'0') == cursor
        && (code != "71-" || fm)
}

/// Enter opens editors, information screens and lists known to leave the
/// initial selection uncommitted. Keep operations like reset and format
/// outside checked browsing. The raw switches remain available separately.
fn can_open(cpu: &Cpu<'_>) -> Result<bool> {
    let index = num(cpu, CURRENT_TITLE, 2)?;
    ensure!(index < TITLE_COUNT, "unknown menu title {index}");
    let descriptor = TITLES + u64::from(index) * 16;
    let kind = num(cpu, descriptor + 2, 1)?;
    // The choice lists for 102 and 134 have blank summaries until their
    // prerequisites are met. Group Name (201, index 37) and ordinary
    // text fields can legitimately be empty.
    let display = &cpu.get_data().display;
    let available = kind != 0 || display.has_value;
    Ok(match kind {
        // Ordinary choices, numeric fields, text and frequency limits.
        0 | 2 | 3 | 5 => index == 37 || (available && num(cpu, descriptor + 12, 4)? != 0),
        // View List (300) shares its kind with Clear Track Log and SD restores.
        13 => index == 44,
        // Checklists, information, memory lists, voice messages, transmit
        // settings, audio, date/time and the two tone memory lists.
        1 | 4 | 6..=12 | 14..=30 | 34..=37 | 44..=45 => true,
        _ => false,
    })
}

// A three-digit shortcut jumps straight into an editor without sending a
// new list header. Resolve the current title inside the last displayed group
// using the guest's category and group descriptors. Group 99 ends with 999.
fn current_code(cpu: &Cpu<'_>, previous: Option<&str>) -> Result<Option<String>> {
    let Some(&[icon @ b'1'..=b'9', row @ b'0'..=b'9', _]) = previous.map(str::as_bytes) else {
        return Ok(None);
    };
    let category = CATEGORIES + u64::from(icon - b'1') * 12;
    let group = row - b'0';
    ensure!(
        u32::from(group) < num(cpu, category + 4, 2)?,
        "unknown group"
    );
    let entry = u64::from(num(cpu, category + 8, 4)?) + u64::from(group) * 8;
    let title = num(cpu, CURRENT_TITLE, 2)?;
    let Some(offset) = title.checked_sub(num(cpu, entry, 2)?) else {
        return Ok(None);
    };
    if offset >= num(cpu, entry + 4, 2)? || offset > 10 {
        return Ok(None);
    }
    let digit = if title == 220 { 9 } else { offset };
    Ok(Some(format!("{}{group}{digit:X}", char::from(icon))))
}

pub(crate) fn in_clock_editor(cpu: &Cpu<'_>) -> Result<bool> {
    Ok(num(cpu, EVENT, 1)? == 71)
}

impl crate::Radio {
    /// Confirm the current field or checklist in a menu editor. On a
    /// checklist, Enter toggles a row and A/B saves the entire list.
    /// A multi-field editor may advance to the next field or return to
    /// its own list. Inspect [`Self::screen`] after each confirmation.
    ///
    /// ```no_run
    /// # fn example(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// use thd75_emu::Key;
    /// radio.select_menu("181")?;
    /// radio.press(Key::Enter)?;
    /// radio.press(Key::Down)?;
    /// radio.press(Key::Enter)?;
    /// radio.save_edit()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects calls outside a menu editor. A guest execution error can
    /// occur after the firmware has already written settings.
    pub fn save_edit(&mut self) -> Result<()> {
        ensure!(
            navigation(&self.cpu)?.0 == View::Editor,
            "no menu edit in progress"
        );
        if num(&self.cpu, EVENT, 1)? == 4 {
            self.tap(crate::PanelKey::Ab)
        } else {
            self.press(Key::Enter)
        }
    }
}

pub(crate) fn in_text_editor(cpu: &Cpu<'_>) -> Result<bool> {
    Ok(num(cpu, EVENT, 1)? == 8)
}

const fn menu_dialog(event: u32) -> bool {
    matches!(event, 3..=8 | 11 | 16 | 19 | 20 | 23 | 28 | 31..=36 | 38 | 39 | 45 | 53 | 56 | 63 | 68..=71 | 80 | 81)
}

pub(crate) fn navigation(cpu: &Cpu<'_>) -> Result<(View, Option<String>, bool)> {
    let display = &cpu.get_data().display;
    match num(cpu, EVENT, 1)? {
        // Direct frequency entry and squelch use distinct encoder
        // handlers without changing the Home event byte.
        0 if matches!(num(cpu, 0xc23e_5914, 4)?, 0xc003_3eb7 | 0xc006_fd03) => {
            Ok((View::Panel, None, true))
        }
        0 => Ok((View::Home, None, false)),
        1 => Ok((View::Grid, None, true)),
        2 => {
            let Some((state, cursor)) = display.rows else {
                // A one-item list can ignore arrows. A disabled numeric
                // shortcut can change the cursor without drawing an editor.
                if let Some((view @ (View::Group | View::Item), code, enter)) = &display.last {
                    if *view == View::Item {
                        let current = current_code(cpu, code.as_deref())?;
                        let available = *enter && current == *code;
                        return Ok((*view, current, available));
                    }
                    return Ok((*view, code.clone(), *enter));
                }
                return Ok((View::Panel, None, true));
            };
            let code = display
                .number
                .as_deref()
                .context("missing menu identifier")?;
            let enter = if state == View::Item {
                can_open(cpu)?
            } else {
                group_is_open(code, cursor, num(cpu, 0xc0c0_1040, 1)? == 1)
            };
            Ok((state, Some(code.to_owned()), enter))
        }
        // Keep the title while the guest owns an editor, information
        // screen or list. Only editor events support save and cancel.
        event if menu_dialog(event) => {
            let previous = display.number.as_deref().or_else(|| {
                display
                    .last
                    .as_ref()
                    .and_then(|(_, code, _)| code.as_deref())
            });
            let code = current_code(cpu, previous)?;
            Ok((
                if code.is_some() && matches!(event, 3..=5 | 8 | 32 | 36 | 68..=71) {
                    View::Editor
                } else {
                    View::Panel
                },
                code,
                true,
            ))
        }
        _ => Ok((View::Panel, None, true)),
    }
}

pub(crate) fn frame(cpu: &Cpu<'_>) -> Result<Vec<u8>> {
    Ok(cpu.mem_read_as_vec(FRAME, WIDTH * HEIGHT * 2)?)
}

pub(crate) fn rgb(bytes: &[u8]) -> Result<Vec<u8>> {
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
    fn native_pixel_order_and_range() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            rgb(&[0, 0xf8, 0xe0, 7, 31, 0, 255, 255])?,
            [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]
        );
        assert!(rgb(&[0]).is_err(), "incomplete pixel");
        Ok(())
    }

    #[test]
    fn opens_only_current_groups() -> Result<(), Box<dyn std::error::Error>> {
        drop(rgb(&[0, 0])?);
        assert!(allowed(View::Item, true, Key::Enter));
        assert!(!allowed(View::Item, false, Key::Enter));
        assert!(!allowed(View::Group, false, Key::Enter));
        assert!(!group_is_open("71-", 1, false));
        assert!(group_is_open("71-", 1, true));
        assert!(!group_is_open("94-", 3, true));
        assert!(group_is_open("94-", 4, false));
        assert!(!group_is_open("999", 9, true));
        Ok(())
    }
}
