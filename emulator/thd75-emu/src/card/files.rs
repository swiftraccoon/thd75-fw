// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The running guest owns the mounted card. Read its bytes while paused
//! and swap a validated copy only while the guest has ejected the media.

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

use super::{CAPACITY, fat::Volume, remount};
use crate::{Radio, View, display};
use anyhow::{Context, Result, ensure};

/// One direct child of a virtual SD directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdEntry {
    /// Display name, preserving long names written by V1.03.
    pub name: String,
    /// Short FAT alias including extension.
    pub alias: String,
    /// File length in bytes, zero for directories.
    pub size: u32,
    /// Whether the entry represents a directory.
    pub directory: bool,
}

/// Rolling back a failed SD transfer also failed. Restart the guest
/// without saving any uncommitted changes.
#[derive(Debug)]
pub struct SdRestoreError;

impl std::fmt::Display for SdRestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Could not restore radio state after the card transfer. Restart this radio.")
    }
}

impl std::error::Error for SdRestoreError {}

fn stamp(clock: &str) -> Result<[u8; 4]> {
    // Use the guest calendar, validated by Radio::rtc_time, for all
    // three FAT timestamps. FAT16 stores seconds at two-second precision.
    let field =
        |a, b| -> Result<u16> { Ok(clock.get(a..b).context("invalid RTC format")?.parse()?) };
    let time =
        ((field(11, 13)? << 11) | (field(14, 16)? << 5) | (field(17, 19)? / 2)).to_le_bytes();
    let date = (((field(2, 4)? + 20) << 9) | (field(5, 7)? << 5) | field(8, 10)?).to_le_bytes();
    Ok([time[0], time[1], date[0], date[1]])
}

impl Radio {
    /// List one virtual SD directory. Use absolute paths separated by
    /// `/`. Both long names and short FAT aliases work, ignoring ASCII
    /// case. This reads the card bytes without running guest instructions.
    ///
    /// ```no_run
    /// # fn example(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// for file in radio.sd_entries("/KENWOOD/TH-D75/CAPTURE")? {
    ///     println!("{} {} bytes", file.name, file.size);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects invalid directories, unsupported geometry, broken names,
    /// inconsistent FAT copies and ambiguous or shared allocation chains.
    pub fn sd_entries(&self, path: &str) -> Result<Vec<SdEntry>> {
        let volume = Volume::open(&self.cpu.get_data().devices.card.disk)?;
        let mut entries: Vec<_> = volume
            .entries(path)?
            .iter()
            .map(|e| e.meta.clone())
            .collect();
        entries.sort_by_cached_key(|e| (!e.directory, e.name.to_ascii_uppercase()));
        Ok(entries)
    }

    /// Read the bytes of one virtual SD file by the path syntax of
    /// [`Self::sd_entries`]. The card and guest remain unchanged.
    ///
    /// # Errors
    ///
    /// Returns errors for missing files, directory paths or invalid media.
    pub fn sd_read(&self, path: &str) -> Result<Vec<u8>> {
        Volume::open(&self.cpu.get_data().devices.card.disk)?.read(path)
    }

    /// Import one file into an existing SD directory, without replacing
    /// an existing name or alias. Supply a valid FAT name of up to 255
    /// printable ASCII characters without a leading dot or space. The
    /// radio unmounts the card through menu 820, receives
    /// simulated removal and insertion edges and verifies the new mount.
    /// Call [`Self::save_profile`] after success to persist the new card.
    /// Copying a backup does not trigger a settings restore.
    ///
    /// ```no_run
    /// # fn example(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.sd_import("/Example.txt", b"hello")?;
    /// assert_eq!(radio.sd_read("/Example.txt")?, b"hello");
    /// radio.save_profile()
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires an unlocked, idle Home screen and mounted virtual card.
    /// File, name and capacity checks precede guest activity. A failed
    /// remount rolls back the guest. Restart the session if rollback
    /// itself fails with [`SdRestoreError`].
    pub fn sd_import(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        self.require_shortcuts()?;
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home,
            "return Home before importing files"
        );
        ensure!(bytes.len() <= CAPACITY, "file exceeds virtual SD capacity");
        let volume = Volume::open(&self.cpu.get_data().devices.card.disk)?;
        let disk = volume.insert(path, bytes, stamp(&self.rtc_time()?)?)?;
        let saved = self.checkpoint()?;
        if let Err(error) = remount::replace(&mut self.cpu, Some(disk)) {
            self.rewind(&saved).context(SdRestoreError)?;
            return Err(error);
        }
        Ok(())
    }

    /// Copy a trusted regular host file onto the virtual card. See
    /// [`Self::sd_import`] for naming, remount and persistence behavior.
    ///
    /// # Errors
    ///
    /// Rejects symlinks, read failures, oversized files and any error
    /// from [`Self::sd_import`].
    pub fn sd_import_file(&mut self, path: &str, source: &Path) -> Result<()> {
        let metadata = source
            .symlink_metadata()
            .context("read local file information")?;
        ensure!(metadata.is_file(), "choose a regular file to import");
        ensure!(
            metadata.len() <= CAPACITY as u64,
            "file exceeds virtual SD capacity"
        );
        let mut bytes = Vec::new();
        let _ = File::open(source)?
            .take(CAPACITY as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == metadata.len(),
            "file size changed during read"
        );
        self.sd_import(path, &bytes)
    }

    /// Copy an SD file to a new, explicitly chosen local path. No guest
    /// name is used as a host path. See [`Self::sd_read`].
    ///
    /// # Errors
    ///
    /// Propagates SD errors and rejects an existing destination. A failed
    /// write removes the partial host file if the filesystem permits.
    pub fn sd_export_file(&self, path: &str, destination: &Path) -> Result<()> {
        let bytes = self.sd_read(path)?;
        let mut opts = File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = opts.mode(0o600);
        }
        let mut file = opts
            .create_new(true)
            .write(true)
            .open(destination)
            .context("choose a new output file")?;
        if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
            drop(file);
            drop(fs::remove_file(destination));
            return Err(error.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
