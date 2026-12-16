// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Inspect virtual menu 800 exports without booting or touching a profile.
//! Only the fields with verified V1.03 byte ranges can be copied.

use super::{ConfigReport, Declined, HEADER_SIZE, Input, Radio, validate};
use crate::{MemoryChannel, startup};
use anyhow::{Context as _, Result, ensure};
use std::{collections::BTreeSet, fs::File, io::Read, ops::Range, path::Path};

// File offsets include the header. Memory records mirror the guest's
// directory at C0C02000, data at C0C04000 and names at C0C10000.
const LINKS: Range<usize> = 0x11a0..0x11be;
const MESSAGE: Range<usize> = 0x11c0..0x11d0;
const RECORDS: usize = 1000;

// Across all sixteen modeled inputs, menu 800 emits the selector as
// one uppercase hexadecimal character at file offset 0x81.
pub(super) fn matching_inputs(bytes: &[u8]) -> Vec<u8> {
    startup::SELECTORS
        .iter()
        .zip(0_u8..)
        .filter_map(|(&selector, input)| {
            let marker = b"0123456789ABCDEF".get(usize::from(selector))?;
            (Some(marker) == bytes.get(0x81)).then_some(input)
        })
        .collect()
}

const fn ranges(n: usize) -> [Range<usize>; 3] {
    let dir = 0x2100 + n * 4;
    let data = 0x4100 + (n / 6) * 256 + (n % 6) * 40;
    let name = 0x10100 + n * 16;
    [dir..dir + 4, data..data + 40, name..name + 16]
}

fn label(raw: &[u8]) -> Result<String> {
    let bytes = raw.split(|&b| b == 0).next().unwrap_or_default();
    ensure!(
        bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' '),
        "unsupported backup text"
    );
    Ok(std::str::from_utf8(bytes)?.to_owned())
}

/// Fields to copy from a second virtual backup. An occupied slot is
/// protected unless [`Self::replace`] is explicitly selected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupSelection {
    /// Regular channel numbers, retaining the same position in the destination.
    pub channels: BTreeSet<u16>,
    /// Permit replacement of occupied channels.
    pub replace: bool,
    /// Include the 16-byte power-on message from menu 903.
    pub message: bool,
    /// Include all 30 memory group links from menu 203.
    pub links: bool,
}

/// One saved DR repeater selection in a virtual V1.03 Config Data file.
/// See [`VirtualBackup::dr_selections`] for the order of the two slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrSelection<'a> {
    /// Printable ASCII callsign without trailing spaces. Internal spaces
    /// before a module letter are significant.
    pub callsign: &'a str,
    /// Stored repeater frequency in Hz.
    pub frequency_hz: u32,
    /// Stored offset in Hz. Shift direction is not decoded.
    pub offset_hz: u32,
}

/// A local V1.03 virtual Config Data file. Inspection checks the layout
/// and decoded fields. Use [`Radio::check_config`] for a firmware test.
#[derive(Clone, PartialEq, Eq)]
pub struct VirtualBackup {
    bytes: Vec<u8>,
    channels: Vec<MemoryChannel>,
    message: String,
}

impl std::fmt::Debug for VirtualBackup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualBackup")
            .field("memories", &self.channels.len())
            .finish_non_exhaustive()
    }
}

/// Guest response to a [virtual restore](VirtualBackup::round_trip).
/// The two refusals have distinct observed dialogs and no settings writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupTrial {
    /// Menu 810 completed and the rebooted guest made a fresh menu 800 export.
    Exported(VirtualBackup),
    /// Terminal dialog 19, "This file is invalid."
    Invalid,
    /// Terminal dialog 21, "Please use MCP-D75."
    RequiresMcp,
}

impl VirtualBackup {
    /// Modeled startup inputs sharing this virtual backup's header
    /// marker. An unrecognized marker returns an empty list. These are
    /// hints only. [`Self::round_trip`] tests an actual guest response.
    #[must_use]
    pub fn matching_inputs(&self) -> Vec<u8> {
        matching_inputs(self.bytes())
    }

    /// Ask menu 810 to restore this backup on a disposable guest with
    /// the supplied radio's startup input and firmware. After reboot,
    /// check the live channel list, priority channel and group links
    /// against the new menu 800 export. Leave the original radio intact.
    ///
    /// See [`BackupTrial`] for the two observed guest refusals.
    /// A successful import can still produce differences on re-export.
    ///
    /// ```no_run
    /// # fn demo(guest: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// let backup = thd75_emu::VirtualBackup::read("test.d75".as_ref())?;
    /// if let thd75_emu::BackupTrial::Exported(replay) = backup.round_trip(guest)? {
    ///     let report = backup.compare(&replay)?;
    ///     println!("Header changes: {}", report.header_changed);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Requires unlocked Home, mounted card and DSP replies. Propagates
    /// unexpected dialog states, failed restarts or exports, unsupported
    /// settings and disagreement between live records and the new file.
    pub fn round_trip(&self, radio: &mut Radio) -> Result<BackupTrial> {
        radio.require_config_home()?;
        let trial = radio.staged(Input::Backup(self.bytes()), None, |guest| {
            let channels = guest.memory_channels()?;
            let links = guest.group_links()?;
            let priority = guest.priority_frequency_hz()?;
            let replay = Self::parse(guest.export_config()?)?;
            ensure!(
                channels == replay.channels()
                    && replay.links().eq(links)
                    && priority == replay.priority_frequency_hz(),
                "re-export disagrees with the restarted guest's memory or link table"
            );
            Ok(replay)
        });
        match trial {
            Ok((_, replay)) => Ok(BackupTrial::Exported(replay)),
            Err(e) => match e.downcast::<Declined>() {
                Ok(reason) if reason.mcp => Ok(BackupTrial::RequiresMcp),
                Ok(_) => Ok(BackupTrial::Invalid),
                Err(e) => Err(e),
            },
        }
    }

    /// Stored A and B tuning in Hz. A recalled memory may supply the
    /// saved frequency. Neither value identifies the active band.
    #[must_use]
    pub fn tuning_hz(&self) -> [u32; 2] {
        [self.hz(0x400), self.hz(0x428)]
    }

    /// Read the two saved DR selections in file order, at offsets
    /// `0x790` and `0x7C0`. Their mapping to receiver bands is unverified.
    /// An empty or nonprintable callsign, zero frequency or erased
    /// frequency yields `None` for that slot alone.
    #[must_use]
    pub fn dr_selections(&self) -> [Option<DrSelection<'_>>; 2] {
        [0x790, 0x7c0].map(|start| {
            let frequency_hz = self.hz(start);
            let raw = self.bytes.get(start + 23..start + 31)?;
            if matches!(frequency_hz, 0 | u32::MAX)
                || !raw.iter().all(|b| b.is_ascii_graphic() || *b == b' ')
            {
                return None;
            }
            let callsign = std::str::from_utf8(raw).ok()?.trim_end_matches(' ');
            (!callsign.is_empty()).then(|| DrSelection {
                callsign,
                frequency_hz,
                offset_hz: self.hz(start + 4),
            })
        })
    }

    /// Frequency in Hz of the dedicated Pri slot, outside memories
    /// 000–999. Uses the same directory and record layout as slot 1100.
    #[must_use]
    pub fn priority_frequency_hz(&self) -> Option<u32> {
        let [dir, data, _] = ranges(1100);
        (*self.bytes.get(dir.start)? != 0xff).then(|| self.hz(data.start))
    }

    /// Stored function codes for menus 940–944 in order, including
    /// assignments unknown to the customization studio.
    #[must_use]
    pub fn key_codes(&self) -> [u8; 5] {
        self.bytes
            .get(HEADER_SIZE + super::preview::FRONT..)
            .and_then(<[u8]>::first_chunk::<5>)
            .copied()
            .unwrap_or([0xff; 5])
    }

    fn hz(&self, offset: usize) -> u32 {
        self.bytes
            .get(offset..)
            .and_then(<[u8]>::first_chunk::<4>)
            .copied()
            .map_or(0, u32::from_le_bytes)
    }

    /// Read one local virtual radio backup with a fixed size bound.
    ///
    /// # Errors
    ///
    /// Returns file errors and [`Self::parse`] errors.
    pub fn read(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
        ensure!(file.metadata()?.is_file(), "expected a regular backup file");
        let _ = file
            .take(Radio::CONFIG_SIZE as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(bytes)
    }

    /// Decode the directory and selected settings of a virtual menu 800 export.
    ///
    /// # Errors
    ///
    /// Rejects an unexpected model, firmware, length, invalid link or group,
    /// empty frequency in an occupied slot, or unsupported text encoding.
    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        validate(&bytes)?;
        let message = label(bytes.get(MESSAGE).context("message")?)?;
        ensure!(
            bytes
                .get(LINKS)
                .context("links")?
                .iter()
                .all(|&v| v < 30 || v == 0xff),
            "invalid memory group link"
        );
        let mut channels = Vec::new();
        for n in 0..RECORDS {
            let [dir, data, name] = ranges(n);
            let &[band, lock, group, _] = bytes
                .get(dir)
                .and_then(<[u8]>::first_chunk::<4>)
                .context("memory flags")?;
            if band == 0xff {
                continue;
            }
            let hz = u32::from_le_bytes(
                *bytes
                    .get(data)
                    .and_then(<[u8]>::first_chunk::<4>)
                    .context("memory frequency")?,
            );
            ensure!(
                group < 30 && hz > 0 && hz != u32::MAX,
                "invalid memory {n:03}"
            );
            channels.push(MemoryChannel {
                number: u16::try_from(n)?,
                frequency_hz: hz,
                group,
                locked_out: lock & 1 != 0,
                name: label(bytes.get(name).context("memory name")?)
                    .with_context(|| format!("memory {n:03}"))?,
            });
        }
        Ok(Self {
            bytes,
            channels,
            message,
        })
    }

    /// Complete backup, including unrecognized fields and the header.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Occupied channels in ascending order.
    #[must_use]
    pub fn channels(&self) -> &[MemoryChannel] {
        &self.channels
    }

    /// Menu 903 power-on text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Each menu 203 slot contains a group number or no link.
    pub fn links(&self) -> impl Iterator<Item = Option<u8>> + '_ {
        self.bytes
            .get(LINKS)
            .unwrap_or_default()
            .iter()
            .map(|&v| (v != 0xff).then_some(v))
    }

    /// Compare all settings bytes and count occupied channels in the second backup.
    ///
    /// # Errors
    ///
    /// Returns an error if the V1.03 layout check fails.
    pub fn compare(&self, other: &Self) -> Result<ConfigReport> {
        ConfigReport::compare(self.bytes(), other.bytes())
    }

    /// Zero-based numbers of changed 256-byte settings pages after the header.
    pub fn changed_pages(&self, other: &Self) -> impl Iterator<Item = usize> {
        self.bytes
            .as_chunks::<HEADER_SIZE>()
            .0
            .iter()
            .zip(other.bytes.as_chunks::<HEADER_SIZE>().0.iter())
            .skip(1)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
    }

    /// Compare occupied slots, including fields such as tone data which
    /// are not decoded for the list. Ignore stale bytes in two empty slots.
    #[must_use]
    pub fn changed_channels(&self, other: &Self) -> BTreeSet<u16> {
        self.channels
            .iter()
            .chain(&other.channels)
            .map(|c| c.number)
            .filter(|&n| {
                ranges(usize::from(n))
                    .into_iter()
                    .any(|r| self.bytes.get(r.clone()) != other.bytes.get(r))
            })
            .collect()
    }

    /// Copy only selected fields into a new virtual backup. Both inputs
    /// stay intact. All 40 bytes of each memory travel with its flags and
    /// name. Linked groups and other radio settings stay with the base
    /// unless explicitly selected.
    ///
    /// ```no_run
    /// use thd75_emu::{BackupSelection, Radio, VirtualBackup};
    /// # fn demo(radio: &mut Radio) -> anyhow::Result<()> {
    /// let base = VirtualBackup::read("base.d75".as_ref())?;
    /// let donor = VirtualBackup::read("other.d75".as_ref())?;
    /// let fields = BackupSelection {
    ///     channels: [12].into(), message: true, ..BackupSelection::default()
    /// };
    /// let merged = base.merge(&donor, &fields)?;
    /// assert!(radio.check_config(merged.bytes())?.identical());
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects empty selections, empty or invalid source slots and
    /// occupied destinations without explicit replacement permission.
    pub fn merge(&self, from: &Self, selection: &BackupSelection) -> Result<Self> {
        ensure!(
            selection.links || selection.message || !selection.channels.is_empty(),
            "select at least one field"
        );
        let mut bytes = self.bytes.clone();
        let mut copy = |range: Range<usize>| -> Result<()> {
            bytes
                .get_mut(range.clone())
                .context("destination range")?
                .copy_from_slice(from.bytes.get(range).context("source range")?);
            Ok(())
        };
        for &n in &selection.channels {
            ensure!(
                from.channels.binary_search_by_key(&n, |c| c.number).is_ok(),
                "source has no memory {n:03}"
            );
            ensure!(
                selection.replace
                    || self
                        .channels
                        .binary_search_by_key(&n, |c| c.number)
                        .is_err(),
                "memory {n:03} already occupied"
            );
            for part in ranges(usize::from(n)) {
                copy(part)?;
            }
        }
        if selection.links {
            copy(LINKS)?;
        }
        if selection.message {
            copy(MESSAGE)?;
        }
        Self::parse(bytes)
    }
}

#[cfg(test)]
mod tests;
