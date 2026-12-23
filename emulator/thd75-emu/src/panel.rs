// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Front-panel input over the emulated keyboard controller.

use crate::{DspMode, Radio, View, card::Transfer, devices, display, machine::num};
use anyhow::{Context, Result, bail, ensure};
use std::{fmt, str::FromStr};

mod memory;
pub use memory::MemoryChannel;

/// One of the 22 switches on the front keypad. The active screen determines
/// how the firmware interprets each key. The number row doubles as function
/// keys at Home, for example `1` for VFO and `2` for MR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKey {
    /// MODE.
    Mode,
    /// MENU.
    Menu,
    /// A/B band selector.
    Ab,
    /// F modifier.
    Function,
    /// MONI.
    Monitor,
    /// Cursor up.
    Up,
    /// Cursor down.
    Down,
    /// Left or Back.
    Left,
    /// Right or OK.
    Right,
    /// ENT.
    Enter,
    /// Numeric key, 0 through 9. Invalid digits are rejected before delivery.
    Digit(u8),
    /// MHz / `*`.
    Star,
    /// PF2 / `#`.
    Hash,
}

impl PanelKey {
    // Inverse of the keyboard task's V1.03 lookup at 0xC01925BC.
    pub(crate) fn scan(self) -> Result<u8> {
        match self {
            Self::Mode => Ok(0x33),
            Self::Menu => Ok(0x32),
            Self::Ab => Ok(0x31),
            Self::Function => Ok(0x30),
            Self::Monitor => Ok(0x04),
            Self::Up => Ok(0x43),
            Self::Down => Ok(0x42),
            Self::Left => Ok(0x41),
            Self::Right => Ok(0x40),
            Self::Enter => Ok(0x14),
            Self::Digit(digit) => [0x10, 0x03, 0x13, 0x23, 0x02, 0x12, 0x22, 0x01, 0x11, 0x21]
                .get(usize::from(digit))
                .copied()
                .context("keypad digit must be in 0..=9"),
            Self::Star => Ok(0x00),
            Self::Hash => Ok(0x20),
        }
    }
}

impl fmt::Display for PanelKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Mode => "mode",
            Self::Menu => "menu",
            Self::Ab => "ab",
            Self::Function => "f",
            Self::Monitor => "moni",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
            Self::Enter => "enter",
            Self::Digit(digit) => return digit.fmt(f),
            Self::Star => "*",
            Self::Hash => "#",
        })
    }
}

impl FromStr for PanelKey {
    type Err = anyhow::Error;

    /// Accept the key's front-panel name or digit, ignoring ASCII case.
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "mode" => Self::Mode,
            "menu" => Self::Menu,
            "ab" | "a/b" => Self::Ab,
            "f" | "function" => Self::Function,
            "moni" | "monitor" => Self::Monitor,
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            "enter" | "ent" => Self::Enter,
            "0" | "mark" => Self::Digit(0),
            "1" | "vfo" => Self::Digit(1),
            "2" | "mr" => Self::Digit(2),
            "3" | "call" => Self::Digit(3),
            "4" | "msg" => Self::Digit(4),
            "5" | "list" => Self::Digit(5),
            "6" | "bcn" => Self::Digit(6),
            "7" | "rev" => Self::Digit(7),
            "8" | "tone" => Self::Digit(8),
            "9" | "pf1" => Self::Digit(9),
            "*" | "star" | "mhz" => Self::Star,
            "#" | "hash" | "pf2" => Self::Hash,
            _ => bail!("unknown front-panel key {s:?}"),
        })
    }
}

impl Radio {
    /// Press and release one front-panel switch. The current firmware
    /// screen determines the action, which may change stored settings.
    ///
    /// # Errors
    ///
    /// Rejects an invalid digit before sending it. A peripheral or guest
    /// error may occur after a key event has affected the application.
    pub fn tap(&mut self, key: PanelKey) -> Result<()> {
        self.hold(key, 0)
    }

    /// Hold a front-panel key while advancing the guest timer by `ticks`,
    /// then release it. Zero packs both transitions into one interrupt.
    /// At menu 810's completed-import prompt, A/B triggers a cold restart
    /// from committed settings, independent of the requested hold time.
    ///
    /// # Errors
    ///
    /// Rejects an invalid digit before delivery. Guest execution may fail
    /// after key down or a settings write, including during the timer ticks.
    pub fn hold(&mut self, key: PanelKey, ticks: u16) -> Result<()> {
        self.switches(key, None, ticks)
    }

    /// Close two distinct front-panel contacts together, advance the
    /// guest timer by `ticks`, then release both in reverse order.
    /// The keyboard controller reports the first key before the second
    /// in the same interrupt. Firmware can ignore the second key. For
    /// ordinary function shortcuts, tap F and then tap the next key.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// use thd75_emu::PanelKey::{Function, Up};
    /// radio.chord(Function, Up, 5)?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects duplicate switches, invalid digits and the post-import
    /// restart prompt before delivery. As in [`Self::hold`], a guest
    /// error may occur after either switch has taken effect.
    pub fn chord(&mut self, first: PanelKey, second: PanelKey, ticks: u16) -> Result<()> {
        ensure!(first != second, "choose two different switches");
        self.switches(first, Some(second), ticks)
    }

    fn switches(&mut self, key: PanelKey, other: Option<PanelKey>, ticks: u16) -> Result<()> {
        let scan = key.scan()?;
        let second = other.map(PanelKey::scan).transpose()?;
        let (view, code, enter) = display::navigation(&self.cpu)?;
        if crate::card::restart_prompt(&self.cpu)? {
            ensure!(other.is_none(), "press A/B alone to restart after import");
            if key == PanelKey::Ab {
                return self.reload();
            }
        }
        let transfer = |key| crate::card::config_key(&self.cpu, code.as_deref(), key);
        let config = transfer(key)?.max(other.map(transfer).transpose()?.unwrap_or_default());
        // The first tuning transaction starts during startup. Do not change
        // the reproducible boot frame or run the radio during menu browsing.
        let operating = !matches!(view, View::Grid | View::Group | View::Item | View::Editor)
            && key != PanelKey::Menu;
        if operating || config != Transfer::Idle {
            devices::settle(&mut self.cpu)?;
        }
        self.cpu.get_data_mut().display = display::Display::after(view, code, enter);
        self.cpu.get_data_mut().devices.card.transfer = config;
        let result = match second {
            None => devices::hold(&mut self.cpu, scan, ticks),
            Some(next) => devices::chord(&mut self.cpu, scan, next, ticks),
        };
        self.cpu.get_data_mut().devices.card.transfer = Transfer::Idle;
        result?;
        if operating {
            devices::settle(&mut self.cpu)?;
        }
        ensure!(
            !self.cpu.get_data().nor.is_pending(),
            "unfinished settings write"
        );
        Ok(())
    }
}

// Guest V1.03 has two 16-byte band selectors and two 40-byte tuning records.
const BAND_INDEX: u64 = 0xc23e_2085;
const BAND_SELECTORS: u64 = 0xc23e_2040;
pub(crate) const TUNING: u64 = 0xc23e_3700;
const EVENT: u64 = 0xc23e_5628;

impl Radio {
    fn band_index(&self) -> Result<u64> {
        let id = num(&self.cpu, BAND_INDEX, 1)?;
        ensure!(id < 2, "unknown active band {id}");
        Ok(u64::from(id))
    }

    /// Return the current control band, 'A' or 'B'. Tap [`PanelKey::Ab`]
    /// to switch bands from Home.
    ///
    /// # Errors
    ///
    /// Returns an error for an unreadable or unrecognized band selector.
    pub fn active_band(&self) -> Result<char> {
        Ok(if self.band_index()? == 0 { 'A' } else { 'B' })
    }

    /// Read the active band's selected receive frequency in hertz.
    ///
    /// # Errors
    ///
    /// Returns an error if the guest band or tuning record cannot be read.
    pub fn frequency_hz(&self) -> Result<u32> {
        num(&self.cpu, TUNING + self.band_index()? * 40, 4)
    }

    /// Read the keypad lock flag in the live V1.03 settings. The radio
    /// can remain at Home with the lock engaged. Hold the F key to toggle it.
    ///
    /// # Errors
    ///
    /// Fails if the guest settings cannot be read.
    pub fn keypad_locked(&self) -> Result<bool> {
        Ok(num(&self.cpu, 0xc0c0_0010, 1)? != 0)
    }

    pub(crate) fn require_unlocked(&self) -> Result<()> {
        ensure!(!self.keypad_locked()?, "keypad locked, hold F to unlock");
        Ok(())
    }

    // An active scan consumes switches such as Menu and Enter. Check
    // before issuing the first key of any multi-step shortcut.
    pub(crate) fn require_shortcuts(&self) -> Result<()> {
        self.require_unlocked()?;
        ensure!(
            self.scan_modes()? == [0; 2],
            "stop scans before using shortcuts"
        );
        Ok(())
    }

    fn require_operating(&self) -> Result<()> {
        self.require_shortcuts()?;
        ensure!(self.dsp != DspMode::Timeout, "tuning requires DSP service");
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home,
            "return Home to tune or access a channel"
        );
        Ok(())
    }

    fn digits(&mut self, input: &str, event: u32) -> Result<()> {
        for digit in input.bytes() {
            ensure!(
                num(&self.cpu, EVENT, 1)? == event
                    && display::navigation(&self.cpu)?.0 == View::Panel,
                "firmware left numeric entry early"
            );
            self.tap(PanelKey::Digit(digit - b'0'))?;
        }
        Ok(())
    }

    /// Switch the active band to VFO and enter a six-digit frequency in kHz.
    /// For example, `145_500` selects 145.500 MHz. The guest applies its own
    /// tuning step and band limits. Read [`Self::frequency_hz`] for the result.
    ///
    /// # Errors
    ///
    /// Requires Home with DSP service. Rejects out-of-range input,
    /// interrupted entry or a frequency the guest did not select to within
    /// one kHz. The guest may already have rounded or changed the frequency.
    pub fn tune(&mut self, khz: u32) -> Result<()> {
        ensure!(
            self.try_tune(khz)?,
            "guest selected {} Hz for {khz} kHz",
            self.frequency_hz()?
        );
        Ok(())
    }

    /// Enter a VFO frequency like [`Self::tune`]. Return false if band
    /// limits or tuning steps leave the guest at least one kHz away.
    /// Read [`Self::frequency_hz`] before storing the selected frequency.
    ///
    /// ```no_run
    /// # fn demo(radio:&mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// if radio.try_tune(145_500)? && radio.frequency_hz()? == 145_500_000 {
    ///     radio.store_memory(12)?;
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires Home with DSP service and an entry from 1 to 999999 kHz.
    /// Propagates key input and guest execution errors.
    pub fn try_tune(&mut self, khz: u32) -> Result<bool> {
        ensure!((1..=999_999).contains(&khz), "expected 1–999999 kHz");
        self.require_operating()?;
        let selector = BAND_SELECTORS + self.band_index()? * 16;
        if num(&self.cpu, selector + 2, 2)? != 0 {
            self.tap(PanelKey::Digit(1))?;
        }
        self.tap(PanelKey::Enter)?;
        self.digits(&format!("{khz:06}"), 0)?;
        self.require_operating()?;
        Ok(self.frequency_hz()?.abs_diff(khz * 1000) < 1000)
    }
}

#[cfg(test)]
mod tests;
