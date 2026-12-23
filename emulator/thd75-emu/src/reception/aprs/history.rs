// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Read V1.03's stored lists. Popup workspaces are temporary, and a
//! received report need not appear in either list.

use crate::Radio;
use anyhow::{Context as _, Result, ensure};

// V1.03 0xC0088D24 and 0xC008936C update two ordered lists of 100
// slot numbers. 0xC0088E02 and 0xC0089540 resolve those indirections
// to 256-byte station and 128-byte message records in the config mirror.
const STATIONS: u64 = 0xc0c1_5000;
const MESSAGES: u64 = 0xc0c1_5080;

/// An incoming row in the guest's APRS message history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsMessage {
    /// Sender name as stored by the guest.
    pub source: String,
    /// Message number, empty for unnumbered messages.
    pub id: String,
    /// Text stored in this row.
    pub text: String,
}

fn field(record: &[u8], start: usize, width: usize) -> Result<String> {
    let bytes = record
        .get(start..start + width)
        .context("short APRS record")?;
    let field = bytes
        .split(|b| matches!(b, 0 | 255))
        .next()
        .unwrap_or_default();
    ensure!(
        field.iter().all(|b| (32..=126).contains(b)),
        "invalid APRS text"
    );
    Ok(std::str::from_utf8(field)?.trim_end().to_owned())
}

fn slots(index: &[u8]) -> Result<Vec<u8>> {
    let mut slots = Vec::new();
    for &slot in index.iter().take_while(|&&n| n != 255) {
        ensure!(
            slot < 100 && !slots.contains(&slot),
            "invalid APRS list index"
        );
        slots.push(slot);
    }
    Ok(slots)
}

impl Radio {
    /// Read station and object names in the firmware's storage order.
    /// A later position can move an existing entry to the front. The
    /// LCD can apply additional filters or sorting to these rows.
    ///
    /// # Errors
    ///
    /// Fails on unreadable storage, an invalid index or non-ASCII data.
    pub fn aprs_station_list(&self) -> Result<Vec<String>> {
        let mut stations = Vec::new();
        for slot in slots(&self.cpu.mem_read_as_vec(STATIONS, 100)?)? {
            let row = self
                .cpu
                .mem_read_as_vec(0xc0c1_5100 + 256 * u64::from(slot), 9)?;
            stations.push(field(&row, 0, 9)?);
        }
        Ok(stations)
    }

    /// Read incoming messages in the guest's stored order. An
    /// acknowledgment popup need not create a message row.
    ///
    /// # Errors
    ///
    /// Fails on unreadable storage, an invalid index or non-ASCII data.
    pub fn aprs_message_list(&self) -> Result<Vec<AprsMessage>> {
        let mut messages = Vec::new();
        for slot in slots(&self.cpu.mem_read_as_vec(MESSAGES, 100)?)? {
            let row = self
                .cpu
                .mem_read_as_vec(0xc0c1_c000 + 128 * u64::from(slot), 128)?;
            // 0xC008936C distinguishes incoming (25) from queued (29).
            if row.first() == Some(&25) {
                messages.push(AprsMessage {
                    source: field(&row, 1, 9)?,
                    id: field(&row, 10, 5)?,
                    text: field(&row, 33, 67)?,
                });
            }
        }
        Ok(messages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bound_the_list_before_resolving_guest_addresses() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(slots(&[99, 24, 0, 255, 111])?, [99, 24, 0]);
        assert!(slots(&[100]).is_err(), "out-of-range slot");
        assert!(slots(&[4, 4]).is_err(), "duplicate slot");
        assert_eq!(field(b"Name     tail", 0, 9)?, "Name");
        assert_eq!(field(b"Name\0garbage", 0, 9)?, "Name");
        assert!(field(b"\x01", 0, 1).is_err(), "control character");
        Ok(())
    }
}
