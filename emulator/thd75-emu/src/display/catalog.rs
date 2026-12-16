// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Read the V1.03 category, group and title tables from the running guest.

use super::{CATEGORIES, GROUP_COUNTS, TITLE_COUNT, TITLES, num};
use anyhow::{Context, Result, ensure};

/// One numbered menu entry. The strings come from the supplied firmware.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    /// Zero-based title index. Different groups can reuse the same label.
    pub index: u16,
    /// Three-character identifier, including the special codes 91A and 999.
    pub code: String,
    /// English category name shown on the icon grid.
    pub category: String,
    /// English heading for the entry's group.
    pub group: String,
    /// English title of the menu entry.
    pub label: String,
    /// Whether this entry belongs to the V1.03 menu set for the modeled
    /// boot selector and FM Radio Mode setting. Individual controls can
    /// still be disabled. Consult [`crate::Screen::can_enter`] after
    /// selecting an entry to check its current availability.
    pub visible: bool,
}

// The first half of each 40-byte record contains the English label.
fn label(bytes: &[u8]) -> Result<String> {
    let end = bytes
        .iter()
        .position(|&b| b == 0)
        .context("unterminated menu label")?;
    let text = bytes.get(..end).context("invalid label length")?;
    ensure!(
        !text.is_empty() && text.iter().all(|b| b.is_ascii_graphic() || *b == b' '),
        "invalid English menu label"
    );
    Ok(std::str::from_utf8(text)?.to_owned())
}

impl crate::Radio {
    /// Return all 221 titles in guest table order, including hidden ones.
    /// This inspection leaves the current screen, storage and timers alone.
    ///
    /// ```no_run
    /// # fn list(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// for entry in radio.menu_catalog()?.iter().filter(|item| item.visible) {
    ///     println!("{}  {} / {} / {}", entry.code, entry.category, entry.group, entry.label);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if a table is unreadable, its shape differs from V1.03 or a
    /// label is empty, unterminated or outside printable ASCII.
    pub fn menu_catalog(&self) -> Result<Vec<MenuEntry>> {
        let cpu = &self.cpu;
        let selector = num(cpu, 0xc23e_5765, 1)?;
        let fm = self.fm_mode()?;
        let entries = catalog(
            selector,
            fm,
            |addr, width| num(cpu, addr, width),
            |id| {
                let mut bytes = [0; 20];
                cpu.mem_read(0xc000_026c + u64::from(id) * 40, &mut bytes)?;
                label(&bytes)
            },
        )?;
        Ok(entries.into_iter().map(|(_, entry)| entry).collect())
    }
}

// The guest and the project editor must agree on code assignment and
// aliases. Preserve the record IDs so edits can detect shared titles.
fn catalog(
    selector: u32,
    fm: bool,
    number: impl Fn(u64, usize) -> Result<u32>,
    text: impl Fn(u32) -> Result<String>,
) -> Result<Vec<(u32, MenuEntry)>> {
    let mut entries = Vec::with_capacity(TITLE_COUNT as usize);
    for (icon, expected) in (1..=9_u32).zip(GROUP_COUNTS) {
        let ptr = CATEGORIES + u64::from(icon - 1) * 12;
        let category = text(number(ptr + 2, 2)?)?;
        let rows = number(ptr + 4, 2)?;
        let groups = u64::from(number(ptr + 8, 4)?);
        ensure!(
            rows == u32::from(expected) && number(ptr, 2)? as usize == entries.len(),
            "invalid menu category"
        );
        for row in 0..rows {
            let group_addr = groups + u64::from(row) * 8;
            let start = number(group_addr, 2)?;
            let group = text(number(group_addr + 2, 2)?)?;
            let count = number(group_addr + 4, 2)?;
            ensure!(
                (1..=11).contains(&count)
                    && start as usize == entries.len()
                    && start + count <= TITLE_COUNT,
                "invalid menu group"
            );
            for slot in 0..count {
                let index = start + slot;
                let title = TITLES + u64::from(index) * 16;
                let digit = if index == 220 { 9 } else { slot };
                // The firmware count loop at 0xC014BD4A filters two
                // classes of trailing titles by the boot selector.
                let visible = (number(title + 3, 1)? != 0x7f || (2..=4).contains(&selector))
                    && (number(title + 4, 1)? != 0x7f || selector <= 1)
                    && (index != 153 || fm);
                let id = number(title, 2)?;
                entries.push((
                    id,
                    MenuEntry {
                        index: index.try_into()?,
                        code: format!("{icon}{row}{digit:X}"),
                        category: category.clone(),
                        group: group.clone(),
                        label: text(id)?,
                        visible,
                    },
                ));
            }
        }
    }
    ensure!(
        entries.len() == TITLE_COUNT as usize,
        "incomplete menu catalog"
    );
    Ok(entries)
}

impl crate::Images {
    pub(crate) fn title_slots(&self) -> Result<Vec<(usize, MenuEntry)>> {
        let offset = |id| Ok::<_, anyhow::Error>(0x26c + usize::try_from(id)? * 40);
        // Visibility is only meaningful in a live guest. Here we use all
        // titles regardless of startup input and FM mode.
        let entries = catalog(
            0,
            false,
            |addr, width| {
                let start = usize::try_from(
                    addr.checked_sub(0xc000_0000)
                        .context("invalid title pointer")?,
                )?;
                let mut bytes = [0; 4];
                bytes
                    .get_mut(..width)
                    .context("invalid title field width")?
                    .copy_from_slice(
                        self.firmware
                            .get(start..start + width)
                            .context("missing title field")?,
                    );
                Ok(u32::from_le_bytes(bytes))
            },
            |id| {
                let start = offset(id)?;
                label(
                    self.firmware
                        .get(start..start + 20)
                        .context("missing title text")?,
                )
            },
        )?;
        entries
            .into_iter()
            .map(|(id, entry)| Ok((offset(id)?, entry)))
            .collect()
    }
}
