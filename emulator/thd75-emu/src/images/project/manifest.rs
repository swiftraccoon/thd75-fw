// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Export only differences from verified V1.03 in `docs/PATCH_FORMAT.md`.
//! A patch contains stock expectation bytes and is private to the owner.

use super::super::digest;
use super::{Images, Project};
use anyhow::{Result, ensure};
use std::{fmt::Write as _, path::Path};

fn append_changes(out: &mut String, section: &str, source: &[u8], edited: &[u8]) -> Result<usize> {
    ensure!(source.len() == edited.len(), "section size changed");
    let mut count = 0;
    let mut run = 0;
    for (index, (&from, &to)) in source.iter().zip(edited).enumerate() {
        if from != to {
            count += 1;
            run += 1;
        }
        if run > 0 && (from == to || run == 128 || index + 1 == source.len()) {
            let end = index + usize::from(from != to);
            let start = end - run;
            writeln!(
                out,
                "\n[[changes]]\nsection = \"{section}\"\noffset = {start:#x}"
            )?;
            for (field, data) in [("expect", source), ("value", edited)] {
                write!(out, "{field} = \"")?;
                for (i, b) in data.iter().skip(start).take(run).enumerate() {
                    if i != 0 {
                        out.push(' ');
                    }
                    write!(out, "{b:02X}")?;
                }
                writeln!(out, "\"")?;
            }
            run = 0;
        }
    }
    Ok(count)
}

impl Project {
    /// Export a private TOML patch with byte expectations and complete
    /// section hashes. Reopens the verified base to calculate differences.
    /// Unlike [`Self::save`], this includes stock expectation bytes. Keep
    /// it local. No updater, firmware file or guest settings are written.
    /// See [Project] for an example.
    ///
    /// # Errors
    ///
    /// Requires a new path, a verified source and a project with firmware
    /// edits only. PF assignments are virtual guest preferences.
    pub fn export_patch(&self, stock: &Path, path: &Path) -> Result<()> {
        ensure!(
            self.keys.is_empty(),
            "PF assignments are virtual settings. Save a project or clear the assignments before exporting a patch."
        );
        let edited = self.load(stock, None)?;
        let source = Images::load(stock, None)?;
        let mut changes = String::new();
        let count = append_changes(&mut changes, "FIRMWARE", &source.firmware, &edited.firmware)?
            + append_changes(&mut changes, "IMAGE_DATA", &source.art, &edited.art)?;
        ensure!(count > 0, "no firmware differences");
        let mut text = format!(
            "name = \"display-project\"\n\
             description = \"Private emulator display preview\"\n\
             target_firmware = \"TH-D75 V1.03\"\n\
             change_count = {count}\n"
        );
        for (header, original, result) in [
            ("", &source.firmware, &edited.firmware),
            ("\n[sections.IMAGE_DATA]\n", &source.art, &edited.art),
        ] {
            if !header.is_empty() && original == result {
                continue;
            }
            text.push_str(header);
            writeln!(
                text,
                "source_sha256 = \"{}\"\nresult_sha256 = \"{}\"",
                digest(original),
                digest(result)
            )?;
            // Keep metadata aligned when the catalog theme replaced
            // the ten-byte IMAGE_DATA version. No version is invented.
            if !header.is_empty() && original.get(..10) != result.get(..10) {
                ensure!(
                    result.starts_with(b"1.00.02.01"),
                    "unexpected project artwork version"
                );
                writeln!(text, "version = \"1.00.02.01\"")?;
            }
        }
        text.push_str(&changes);
        Self::write_new(path, &text)
    }
}
