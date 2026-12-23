// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 memory properties, group links and program scan endpoints.
//! Drive the guest editors and check their selections before saving.

use super::{EVENT, FLAGS, MEMORY_STORE, PRIORITY_SLOT, PROPERTIES, PanelKey, Radio, num};
use anyhow::{Context, Result, ensure};

// V1.03 event 3 uses the same highlighted choice for property edits
// and link assignments. Event 23 retains the link slot across visits.
const CHOICE: u32 = 3;
const CHOICE_ROW: u64 = 0xc23e_525d;
const LINKS: u32 = 23;
const LINK_ROW: u64 = 0xc23e_5dfc;
// Menu 203 stores one group number per byte, or FF for no link.
const GROUP_LINKS: u64 = 0xc0c0_10a0;
const DESCENDING: u8 = 0x10;

fn lower_slot(pair: u8) -> Result<u16> {
    ensure!(pair < 50, "program scan pair must be 0–49");
    Ok(1000 + 2 * u16::from(pair))
}

impl Radio {
    fn choose_row(&mut self, event: u32, address: u64, target: u8, count: u8) -> Result<()> {
        let current = u8::try_from(num(&self.cpu, address, 1)?)?;
        ensure!(
            num(&self.cpu, EVENT, 1)? == event && current < count && target < count,
            "unexpected row or editor"
        );
        // Both menus wrap. One Up from 0 reaches group or link 29.
        let down = (target + count - current) % count;
        let up = count - down;
        let key = if down <= up {
            PanelKey::Down
        } else {
            PanelKey::Up
        };
        for _ in 0..down.min(up) {
            self.tap(key)?;
            ensure!(num(&self.cpu, EVENT, 1)? == event, "guest left editor");
        }
        ensure!(
            num(&self.cpu, address, 1)? == u32::from(target),
            "incorrect editor row"
        );
        Ok(())
    }

    fn change_property(&mut self, channel: u16, row: u32, target: u8, count: u8) -> Result<()> {
        self.require_operating()?;
        ensure!(self.stored_hz(channel)?.is_some(), "memory is empty");
        let flags = FLAGS + 4 * u64::from(channel);
        // The group and lockout rows are 0 and 2 in Set Property.
        let read = |radio: &Self| {
            if row == 0 {
                num(&radio.cpu, flags + 2, 1)
            } else {
                Ok(num(&radio.cpu, flags + 1, 1)? & 1)
            }
        };
        if read(self)? != u32::from(target) {
            self.open_property(channel, row, CHOICE)?;
            self.choose_row(CHOICE, CHOICE_ROW, target, count)?;
            self.check_selection(CHOICE, channel)?;
            self.tap(PanelKey::Enter)?;
            self.check_selection(PROPERTIES, channel)?;
            ensure!(
                read(self)? == u32::from(target),
                "memory property did not commit"
            );
            self.exit_properties(channel)?;
        }
        Ok(())
    }

    /// Assign a programmed regular channel to group 0–29 using Set Property.
    /// See [`Self::try_start_group_scan`] for a complete setup.
    ///
    /// # Errors
    ///
    /// Requires unlocked Home with DSP service. Rejects empty channels, invalid
    /// groups and guest selection errors. A failed exit may follow a save.
    pub fn set_memory_group(&mut self, channel: u16, group: u8) -> Result<()> {
        ensure!(group < 30, "memory group must be 0–29");
        self.change_property(channel, 0, group, 30)
    }

    /// Set the guest's Lockout property. Locked-out channels can still be
    /// recalled manually, but the firmware skips them when scanning.
    /// See [`Self::try_start_group_scan`] for a complete setup.
    ///
    /// # Errors
    ///
    /// Requires unlocked Home with DSP service. Rejects empty channels and
    /// guest selection errors. A failed exit may follow a save.
    pub fn set_memory_lockout(&mut self, channel: u16, locked_out: bool) -> Result<()> {
        self.change_property(channel, 2, u8::from(locked_out), 2)
    }

    /// Return the 30 group link entries of menu 203, with empty slots as
    /// `None`. The slot and the group assigned to it are both zero-based.
    /// See [`Self::try_start_group_scan`] for a complete setup.
    ///
    /// # Errors
    ///
    /// Returns an error if any menu entry cannot be read or is malformed.
    pub fn group_links(&self) -> Result<[Option<u8>; 30]> {
        let mut links = [None; 30];
        for (slot, group) in links
            .iter_mut()
            .zip(self.cpu.mem_read_as_vec(GROUP_LINKS, 30)?)
        {
            ensure!(group < 30 || group == 0xff, "invalid group link");
            *slot = (group != 0xff).then_some(group);
        }
        Ok(links)
    }

    /// Assign a memory group to one slot of menu 203 or clear it with
    /// `None`. Slots and groups both range from 0 to 29.
    /// See [`Self::try_start_group_scan`] for a complete setup.
    ///
    /// # Errors
    ///
    /// Requires unlocked Home with DSP service. Rejects invalid slots, groups
    /// and unexpected editor states. A failed exit may follow a save.
    pub fn set_group_link(&mut self, slot: u8, group: Option<u8>) -> Result<()> {
        ensure!(group.is_none_or(|g| g < 30), "memory group must be 0–29");
        self.require_operating()?;
        let links = self.group_links()?;
        let row = usize::from(slot);
        if *links.get(row).context("link slot must be 0–29")? == group {
            return Ok(());
        }
        self.select_menu("203")?;
        self.tap(PanelKey::Enter)?;
        self.choose_row(LINKS, LINK_ROW, slot, 30)?;
        if let Some(value) = group {
            self.tap(PanelKey::Enter)?;
            self.choose_row(CHOICE, CHOICE_ROW, value, 30)?;
            ensure!(
                num(&self.cpu, LINK_ROW, 1)? == u32::from(slot),
                "group link slot changed"
            );
            self.tap(PanelKey::Enter)?;
        } else {
            self.tap(PanelKey::Ab)?;
        }
        ensure!(
            num(&self.cpu, EVENT, 1)? == LINKS && self.group_links()?.get(row) == Some(&group),
            "group link did not commit"
        );
        self.tap(PanelKey::Left)?;
        self.tap(PanelKey::Menu)?;
        self.require_operating()
    }

    /// Hold MHz from MR. The guest scans groups linked in menu 203 and
    /// falls back to ordinary memory scan with an empty list. On V1.03,
    /// a single link in slot 29 also started ordinary memory scan (mode 4).
    /// Check [`Self::scan_modes`] for group link mode 7. Returns
    /// false if the firmware declines, e.g. for too few eligible channels.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// for (n, khz) in [(12, 144_000), (13, 144_025), (14, 144_050)] {
    ///     radio.tune(khz)?;
    ///     radio.store_memory(n)?;
    ///     radio.set_memory_group(n, 2)?;
    /// }
    /// radio.set_memory_lockout(13, true)?;
    /// radio.set_group_link(0, Some(2))?;
    /// assert_eq!(radio.group_links()?.first(), Some(&Some(2)));
    /// radio.recall_memory(12)?;
    /// if radio.try_start_group_scan()? {
    ///     radio.advance(30)?;
    ///     radio.stop_scan()?;
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires idle MR at unlocked Home with DSP service. Guest execution may fail.
    pub fn try_start_group_scan(&mut self) -> Result<bool> {
        self.require_operating()?;
        ensure!(
            self.memory_channel()?.is_some(),
            "recall a memory before group link scan"
        );
        self.hold(PanelKey::Star, 101)?;
        self.scanning()
    }

    /// Read the lower and upper memory of a program scan pair in Hz.
    /// Pair numbers run from 0 to 49. Either endpoint can be empty.
    /// See [`Self::store_program_limit`] for an example.
    ///
    /// # Errors
    ///
    /// Fails on an out-of-range pair number or unreadable guest memory.
    pub fn program_limits(&self, pair: u8) -> Result<(Option<u32>, Option<u32>)> {
        let lower = lower_slot(pair)?;
        Ok((self.slot_hz(lower)?, self.slot_hz(lower + 1)?))
    }

    /// Store the current tuning in L0–L49 or, with `upper`, U0–U49.
    /// Start a VFO scan inside a frequency pair with [`Self::start_scan`].
    /// The firmware selects the applicable limits.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.tune(144_050)?;
    /// radio.store_program_limit(0, false)?;
    /// radio.tune(144_125)?;
    /// radio.store_program_limit(0, true)?;
    /// assert_eq!(radio.program_limits(0)?, (Some(144_050_000), Some(144_125_000)));
    /// radio.tune(144_075)?;
    /// radio.start_scan()?;
    /// radio.scan_direction(false)?;
    /// radio.advance(30)?;
    /// radio.stop_scan()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires unlocked Home with DSP service. Invalid pairs fail before any
    /// keys are sent. A failed exit can leave a new limit stored.
    pub fn store_program_limit(&mut self, pair: u8, upper: bool) -> Result<()> {
        let slot = lower_slot(pair)? + u16::from(upper);
        self.require_operating()?;
        let hz = self.frequency_hz()?;
        // 999 → L0 → U0 ... U49 → Pri. There may be additional
        // guest-specific rows between Pri and the wrap to 000.
        let down = slot - 999;
        let up = PRIORITY_SLOT + 1 - slot;
        let (steps, key) = if down <= up {
            self.store_cursor(999)?;
            (down, PanelKey::Down)
        } else {
            self.priority_cursor()?;
            (up - 1, PanelKey::Up)
        };
        for _ in 0..steps {
            self.tap(key)?;
            ensure!(
                num(&self.cpu, EVENT, 1)? == MEMORY_STORE,
                "guest left store list"
            );
        }
        self.check_selection(MEMORY_STORE, slot)?;
        self.confirm_store(slot, hz)
    }

    /// Tap Up or Down on the active scan and verify the requested direction.
    /// See [`Self::store_program_limit`] for an example.
    ///
    /// # Errors
    ///
    /// Requires a scan at unlocked Home with DSP service. Guest execution or
    /// a scan ending before verification can interrupt the action.
    pub fn scan_direction(&mut self, ascending: bool) -> Result<()> {
        self.require_scan_home()?;
        ensure!(self.scanning()?, "active band is not scanning");
        self.tap(if ascending {
            PanelKey::Up
        } else {
            PanelKey::Down
        })?;
        let [a, b] = self.scan_modes()?;
        let mode = if self.active_band()? == 'A' { a } else { b };
        ensure!(
            mode != 0 && (mode & DESCENDING == 0) == ascending,
            "guest did not set scan direction"
        );
        Ok(())
    }
}
