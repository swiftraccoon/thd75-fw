// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Channel actions run through the guest list, property editor and prompts.
//! Read back both the selection and the resulting settings before returning.

use super::{BAND_SELECTORS, EVENT, PanelKey, Radio, num};
use anyhow::{Context, Result, ensure};

mod scan;
mod text;

const FLAGS: u64 = 0xc0c0_2000;
const PROPERTY_ROW: u64 = 0xc23e_572c;
const MENU: u32 = 24;
const MENU_ROW: u64 = 0xc23e_5e02;
const PROPERTIES: u32 = 18;
const NAME_EDITOR: u32 = 8;
const NAME_BUFFER: u64 = 0xc23e_1e68;
const NAME_LENGTH: usize = 16;
const CURSOR: u64 = 0xc23e_572e;
const MEMORY_LIST: u32 = 16;
const MEMORY_STORE: u32 = 17;
const PRIORITY_SLOT: u16 = 1100;

impl Radio {
    /// Read the active band's recalled memory number. Returns `None` in VFO mode.
    ///
    /// # Errors
    ///
    /// Returns an error if the guest band or selector cannot be read.
    pub fn memory_channel(&self) -> Result<Option<u16>> {
        let base = BAND_SELECTORS + self.band_index()? * 16;
        if num(&self.cpu, base + 3, 1)? == 1 {
            Ok(Some(num(&self.cpu, base, 2)?.try_into()?))
        } else {
            Ok(None)
        }
    }

    fn select_memory(&mut self, channel: u16, event: u32) -> Result<()> {
        self.digits(&format!("{channel:03}"), event)?;
        self.check_selection(event, channel)
    }

    fn store_cursor(&mut self, channel: u16) -> Result<()> {
        self.tap(PanelKey::Function)?;
        ensure!(num(&self.cpu, EVENT, 1)? == 12, "F key did not activate");
        self.tap(PanelKey::Digit(2))?;
        self.select_memory(channel, MEMORY_STORE)
    }

    /// Store the current frequency and settings in memory 000–999 using
    /// F, MR and the guest's channel list, then return Home. An occupied
    /// channel will be overwritten as on the front panel.
    ///
    /// # Errors
    ///
    /// Requires Home in [`crate::DspMode::Reply`]. Rejects an invalid channel,
    /// interrupted entry, or an unconfirmed write. A failed action may
    /// already have changed guest settings.
    pub fn store_memory(&mut self, channel: u16) -> Result<()> {
        ensure!(channel < 1000, "memory must be in 000–999");
        self.require_operating()?;
        let hz = self.frequency_hz()?;
        self.store_cursor(channel)?;
        self.confirm_store(channel, hz)
    }

    /// Read Pri in Hz, or `None` if the slot is empty.
    ///
    /// # Errors
    ///
    /// Fails if the flag or priority record is unreadable.
    pub fn priority_frequency_hz(&self) -> Result<Option<u32>> {
        self.slot_hz(PRIORITY_SLOT)
    }

    /// Replace Pri with the current tuning through F, MR, 000, one or
    /// more Up presses and Enter. Menu 134 controls periodic checks.
    /// Call [`Self::save_profile`] to persist the change on disk.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// use thd75_emu::PanelKey;
    /// radio.tap(PanelKey::Ab)?;
    /// radio.tune(433_500)?;
    /// radio.store_priority()?;
    /// assert_eq!(radio.priority_frequency_hz()?, Some(433_500_000));
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires Home, unlocked keys and reply mode. If the list or slot
    /// is unavailable the guest may remain in a menu. A failure after
    /// confirmation may leave the new priority frequency stored.
    pub fn store_priority(&mut self) -> Result<()> {
        self.require_operating()?;
        let hz = self.frequency_hz()?;
        self.priority_cursor()?;
        self.confirm_store(PRIORITY_SLOT, hz)
    }

    fn priority_cursor(&mut self) -> Result<()> {
        self.store_cursor(0)?;
        self.tap(PanelKey::Up)?;
        // From 000 the multilingual startup inputs wrap to 1130,
        // thirty rows above Pri. Other inputs wrap directly to Pri.
        // Follow the live list and check every row before writing.
        let first = u16::try_from(num(&self.cpu, CURSOR, 2)?)?;
        ensure!(
            matches!(first, PRIORITY_SLOT | 1130),
            "unexpected last store row {first}"
        );
        self.check_selection(MEMORY_STORE, first)?;
        for row in (PRIORITY_SLOT..first).rev() {
            self.tap(PanelKey::Up)?;
            self.check_selection(MEMORY_STORE, row)?;
        }
        Ok(())
    }

    fn confirm_store(&mut self, channel: u16, hz: u32) -> Result<()> {
        self.tap(PanelKey::Enter)?;
        ensure!(
            num(&self.cpu, EVENT, 1)? == MEMORY_LIST && self.slot_hz(channel)? == Some(hz),
            "memory {channel} write was not confirmed"
        );
        self.tap(PanelKey::Left)?;
        self.require_operating()
    }

    /// Recall a programmed channel using MR, Enter and the three-digit
    /// channel selector. The guest decides which bands can recall it.
    ///
    /// # Errors
    ///
    /// Requires Home in [`crate::DspMode::Reply`]. Rejects an empty or invalid
    /// channel, interrupted entry, or a mismatch after recall.
    pub fn recall_memory(&mut self, channel: u16) -> Result<()> {
        ensure!(
            self.try_recall_memory(channel)?,
            "firmware declined memory {channel} on this band"
        );
        Ok(())
    }

    /// Recall a programmed channel as in [`Self::recall_memory`]. Returns
    /// false at Home if the guest declines the channel, for example a
    /// 90 MHz WFM memory on band A. The guest can still recall it on B.
    ///
    /// # Errors
    ///
    /// Rejects invalid or empty channels, locked keys, scans and screens
    /// other than Home. Requires DSP replies. Unexpected selection changes
    /// or failure to leave the memory list also return an error.
    pub fn try_recall_memory(&mut self, channel: u16) -> Result<bool> {
        ensure!(channel < 1000, "memory must be in 000–999");
        self.require_operating()?;
        let hz = self.stored_hz(channel)?.context("memory is empty")?;
        let selector = BAND_SELECTORS + self.band_index()? * 16;
        let was_vfo = num(&self.cpu, selector + 2, 2)? == 0;
        self.tap(PanelKey::Digit(2))?;
        // If no memories are eligible on this band the guest ignores MR.
        if self.memory_channel()?.is_none() {
            self.require_operating()?;
            return Ok(false);
        }
        self.tap(PanelKey::Enter)?;
        self.select_memory(channel, MEMORY_LIST)?;
        self.tap(PanelKey::Enter)?;
        // With mixed bands the list includes ineligible channels. Enter
        // leaves the cursor on that channel. Cancel only this known state.
        if num(&self.cpu, EVENT, 1)? == MEMORY_LIST {
            self.check_selection(MEMORY_LIST, channel)?;
            self.tap(PanelKey::Left)?;
            self.require_operating()?;
            if was_vfo {
                self.tap(PanelKey::Digit(1))?;
                self.require_operating()?;
            }
            return Ok(false);
        }
        self.require_operating()?;
        ensure!(
            self.memory_channel()? == Some(channel) && self.frequency_hz()? == hz,
            "firmware did not recall memory {channel}"
        );
        Ok(true)
    }

    fn stored_hz(&self, channel: u16) -> Result<Option<u32>> {
        ensure!(channel < 1000, "memory must be in 000–999");
        self.slot_hz(channel)
    }

    // Pri and program limits share the ordinary flag and data tables. Keep the 000–999
    // bounds check in stored_hz for the public channel operations.
    fn slot_hz(&self, channel: u16) -> Result<Option<u32>> {
        let n = u64::from(channel);
        if num(&self.cpu, FLAGS + n * 4, 1)? == 0xff {
            return Ok(None);
        }
        // Six 40-byte records occupy each 256-byte settings page.
        let slot = 0xc0c0_4000 + (n / 6) * 256 + (n % 6) * 40;
        Ok(Some(num(&self.cpu, slot, 4)?))
    }

    fn memory_menu(&mut self, channel: u16, row: u32) -> Result<()> {
        self.require_operating()?;
        ensure!(self.stored_hz(channel)?.is_some(), "memory is empty");
        // F, MR and then MENU can write the current tuning to the target
        // before opening its properties. Menu 200 opens the ordinary list
        // directly and leaves the channel's stored frequency intact.
        self.select_menu("200")?;
        self.tap(PanelKey::Enter)?;
        self.select_memory(channel, MEMORY_LIST)?;
        self.tap(PanelKey::Menu)?;
        self.check_selection(MENU, channel)?;
        // The firmware remembers the last used menu item, including Clear.
        let current = num(&self.cpu, MENU_ROW, 1)?;
        ensure!(current < 4, "unexpected memory menu row {current}");
        for _ in 0..current.abs_diff(row) {
            self.tap(if current < row {
                PanelKey::Down
            } else {
                PanelKey::Up
            })?;
            self.check_selection(MENU, channel)?;
        }
        ensure!(
            num(&self.cpu, MENU_ROW, 1)? == row,
            "incorrect memory menu row"
        );
        Ok(())
    }

    fn check_selection(&self, event: u32, channel: u16) -> Result<()> {
        ensure!(
            num(&self.cpu, EVENT, 1)? == event && num(&self.cpu, CURSOR, 2)? == u32::from(channel),
            "firmware left memory {channel} or its expected screen"
        );
        Ok(())
    }

    fn open_property(&mut self, channel: u16, row: u32, editor: u32) -> Result<()> {
        self.memory_menu(channel, 0)?;
        self.tap(PanelKey::Enter)?;
        self.check_selection(PROPERTIES, channel)?;
        for _ in 0..row {
            self.tap(PanelKey::Down)?;
            self.check_selection(PROPERTIES, channel)?;
        }
        ensure!(
            num(&self.cpu, PROPERTY_ROW, 1)? == row,
            "incorrect memory property"
        );
        self.tap(PanelKey::Enter)?;
        self.check_selection(editor, channel)
    }

    fn exit_properties(&mut self, channel: u16) -> Result<()> {
        self.tap(PanelKey::Left)?;
        self.check_selection(MENU, channel)?;
        self.tap(PanelKey::Left)?;
        self.check_selection(MEMORY_LIST, channel)?;
        self.exit_memory_menu()
    }

    fn exit_memory_menu(&mut self) -> Result<()> {
        self.tap(PanelKey::Left)?;
        ensure!(num(&self.cpu, EVENT, 1)? == 2, "expected menu 200");
        self.tap(PanelKey::Menu)?;
        self.require_operating()
    }

    /// Clear a programmed channel with the firmware's Clear Memory action,
    /// including its confirmation. Removing the last recalled memory may
    /// return the active band to VFO.
    ///
    /// # Errors
    ///
    /// Requires Home in [`crate::DspMode::Reply`]. Rejects invalid or empty slots
    /// and checks the selected channel before confirming. An error after
    /// confirmation may occur after settings have been saved.
    pub fn clear_memory(&mut self, channel: u16) -> Result<()> {
        self.memory_menu(channel, 2)?;
        self.tap(PanelKey::Enter)?;
        self.check_selection(7, channel)?;
        ensure!(num(&self.cpu, MENU_ROW, 1)? == 2, "wrong clear prompt");
        // A/B is the right-hand softkey labelled OK on this prompt.
        self.tap(PanelKey::Ab)?;
        self.check_selection(MEMORY_LIST, channel)?;
        ensure!(
            self.stored_hz(channel)?.is_none(),
            "memory still programmed"
        );
        self.exit_memory_menu()
    }

    /// List programmed regular memories in channel order. Reading the guest
    /// settings leaves both the display and the tuning unchanged.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.validate_memory_name("Local")?;
    /// radio.store_memory(12)?;
    /// radio.rename_memory(12, "Local")?;
    /// for channel in radio.memory_channels()? {
    ///     println!("{:03}  {} Hz  {}", channel.number, channel.frequency_hz, channel.name);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on unreadable settings or non-ASCII names.
    pub fn memory_channels(&self) -> Result<Vec<MemoryChannel>> {
        let flags = self.cpu.mem_read_as_vec(FLAGS, 4000)?;
        let mut channels = Vec::new();
        for (i, &[band, lock, group, _]) in flags.as_chunks::<4>().0.iter().enumerate() {
            if band != 0xff {
                let number = u16::try_from(i)?;
                channels.push(MemoryChannel {
                    number,
                    frequency_hz: self.slot_hz(number)?.context("missing memory")?,
                    name: self.memory_name(number)?.context("missing memory name")?,
                    group,
                    locked_out: lock & 1 != 0,
                });
            }
        }
        Ok(channels)
    }

    /// Read a memory name, or `None` for an empty channel. A programmed,
    /// unnamed channel has an empty string.
    ///
    /// # Errors
    ///
    /// Rejects invalid channel numbers and names outside the ASCII subset.
    pub fn memory_name(&self, channel: u16) -> Result<Option<String>> {
        if self.stored_hz(channel)?.is_none() {
            return Ok(None);
        }
        let address = 0xc0c1_0000 + 16 * u64::from(channel);
        let mut raw = self.cpu.mem_read_as_vec(address, NAME_LENGTH)?;
        if let Some(end) = raw.iter().position(|&c| c == 0) {
            raw.truncate(end);
        }
        ensure!(raw.is_ascii(), "unsupported non-ASCII memory name");
        Ok(Some(String::from_utf8(raw)?))
    }

    /// Set a channel's name through the guest's multi-tap keypad. Names can
    /// contain up to 16 letters, digits, spaces and keypad punctuation.
    /// An empty string removes the name and retains the channel.
    ///
    /// # Errors
    ///
    /// Requires Home in [`crate::DspMode::Reply`]. Rejects invalid channels and
    /// unsupported names before sending any keys. The guest's text buffer
    /// must match before confirmation. A failed action after confirmation
    /// may already have changed the name.
    pub fn rename_memory(&mut self, channel: u16, name: &str) -> Result<()> {
        let keys = self.name_keys(name)?;
        let old = self.memory_name(channel)?.context("memory is empty")?;
        self.open_property(channel, 1, NAME_EDITOR)?;
        for _ in 0..old.len() {
            self.tap(PanelKey::Ab)?;
        }
        if !keys.is_empty() {
            self.select_ascii()?;
        }
        for key in keys {
            self.check_selection(NAME_EDITOR, channel)?;
            self.tap(key)?;
        }
        self.check_selection(NAME_EDITOR, channel)?;
        let mut expected = name.as_bytes().to_vec();
        expected.resize(NAME_LENGTH, 0);
        ensure!(
            self.cpu.mem_read_as_vec(NAME_BUFFER, NAME_LENGTH)? == expected,
            "guest name editor mismatch"
        );
        self.tap(PanelKey::Enter)?;
        self.check_selection(PROPERTIES, channel)?;
        ensure!(
            self.memory_name(channel)?.as_deref() == Some(name),
            "memory name did not commit"
        );
        self.exit_properties(channel)
    }

    /// Check a proposed channel name against the installed keypad table
    /// without pressing keys or modifying the guest.
    /// See [`Self::memory_channels`] for an example.
    ///
    /// # Errors
    ///
    /// Returns an error for unsupported characters, oversized input or an
    /// unreadable keypad table.
    pub fn validate_memory_name(&self, name: &str) -> Result<()> {
        self.name_keys(name).map(drop)
    }

    fn name_keys(&self, name: &str) -> Result<Vec<PanelKey>> {
        self.text_keys(name, NAME_LENGTH, text::FREE_TEXT)
    }
}

/// One occupied regular memory on the running virtual radio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryChannel {
    /// Guest slot number from 000 through 999.
    pub number: u16,
    /// Stored receive frequency in hertz.
    pub frequency_hz: u32,
    /// Keypad label, or an empty string.
    pub name: String,
    /// Memory group assigned by the guest (0 through 29).
    pub group: u8,
    /// Excluded from memory and group link scans.
    pub locked_out: bool,
}

#[cfg(test)]
mod tests;
