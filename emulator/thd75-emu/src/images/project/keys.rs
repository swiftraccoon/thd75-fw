// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Display and navigation shortcuts from the V1.03 PF tables.
//! Keep user preferences separate from the stock factory NOR checks.

use super::{Images, Project};
use anyhow::{Context, Result, ensure};

impl Project {
    /// Available key assignments, as shown by menus 940 through 944.
    /// MENU, UP and DOWN are microphone options only. Screen Capture
    /// on a front key requires the decoder patch.
    pub const KEY_CHOICES: [&'static str; 7] = [
        "Battery Level",
        "Balance",
        "LCD Brightness",
        "Screen Capture",
        "MENU",
        "UP",
        "DOWN",
    ];

    pub(super) fn key_slots(&self) -> Result<[Option<u8>; 5]> {
        let mut slots = [None; 5];
        for (code, value) in &self.keys {
            let [b'9', b'4', digit @ b'0'..=b'4'] = *code.as_bytes() else {
                anyhow::bail!("unknown PF menu {code}");
            };
            let index = usize::from(digit - b'0');
            let (_, byte) = choice(value)?;
            ensure!(
                index >= 2 || byte <= 0x18 || (byte == 0x1f && self.capture),
                "menu {code} cannot assign {value} with this build"
            );
            *slots.get_mut(index).context("invalid key")? = Some(byte);
        }
        Ok(slots)
    }

    // The V1.03 PF descriptors share a list of 16-bit text IDs. Their
    // English strings occupy the first half of 40-byte option records.
    // Check the label as well as the function and stored byte pair.
    pub(super) fn verify_keys(&self, images: &Images) -> Result<()> {
        for name in self.keys.values() {
            let (row, byte) = choice(name)?;
            let base = 0x19_2638 + usize::from(row) * 2;
            let label = 0x17_9284 + usize::from(row) * 2;
            let id = images
                .firmware
                .get(label..label + 2)
                .context("missing PF label")?;
            let text = 0x40d0 + usize::from(u16::from_le_bytes(id.try_into()?)) * 40;
            ensure!(
                images.firmware.get(base..base + 2) == Some([row, byte].as_slice())
                    && images.firmware.get(text..text + name.len()) == Some(name.as_bytes()),
                "unexpected V1.03 PF row {row}"
            );
        }
        Ok(())
    }
}

// Function index and stored byte. The two diverge at index five.
fn choice(name: &str) -> Result<(u8, u8)> {
    let index = Project::KEY_CHOICES
        .iter()
        .position(|v| *v == name)
        .context("unknown PF assignment")?;
    [
        (6, 7),
        (9, 10),
        (22, 24),
        (27, 31),
        (29, 33),
        (49, 54),
        (50, 55),
    ]
    .get(index)
    .copied()
    .context("missing PF assignment")
}
