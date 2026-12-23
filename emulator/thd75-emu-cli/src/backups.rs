// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Preview and compose virtual V1.03 exports before restoring any profile.

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use super::{Options, Output, channel, save};
use anyhow::{Context as _, Result, ensure};
use thd75_emu::{BackupSelection, DrSelection, DspMode, Radio, VirtualBackup};

mod matrix;

#[derive(Debug)]
pub(super) enum Task {
    CheckAll(PathBuf),
    Inspect(PathBuf),
    Diff(PathBuf, PathBuf),
    Merge(PathBuf, PathBuf),
}

pub(super) fn take(selection: &mut BackupSelection, text: &str) -> Result<()> {
    for item in text.split(',') {
        match item {
            "message" => selection.message = true,
            "links" => selection.links = true,
            number => {
                let (low, high) = number.split_once('-').unwrap_or((number, number));
                let (low, high) = (channel(low)?, channel(high)?);
                ensure!(low <= high, "reversed channel range");
                selection.channels.extend(low..=high);
            }
        }
    }
    Ok(())
}

pub(super) fn validate(options: &Options) -> Result<()> {
    let selection = &options.selection;
    let merge = matches!(options.backups, Some(Task::Merge(..)));
    if !merge {
        ensure!(
            *selection == BackupSelection::default(),
            "use --take and --replace-channels only with --merge-config"
        );
    }
    if options.backups.is_none() {
        return Ok(());
    }
    ensure!(
        options.boot_input.is_none() || !matches!(options.backups, Some(Task::CheckAll(_))),
        "--boot-input applies only to a single radio"
    );
    ensure!(
        options.output == Output::Frames
            && options.actions.is_empty()
            && !options.stats
            && !options.clock
            && options.dsp == DspMode::Reply
            && options.patched.is_none()
            && options.catalog.is_none()
            && options.project.is_none()
            && options.compare.is_none()
            && options.bmp.is_none()
            && options.png.is_none()
            && options.profile.is_none()
            && options.copy_profile.is_none()
            && options.import.is_none()
            && options.check_config.is_none()
            && options.sd.is_none()
            && options.diff_dir.is_none(),
        "use backup tools on their own, with stock firmware for verification"
    );
    ensure!(
        options.export.is_some() == merge,
        "only --merge-config requires --export-config <new>"
    );
    if merge {
        ensure!(
            selection.links || selection.message || !selection.channels.is_empty(),
            "choose fields with --take"
        );
        ensure!(
            !selection.replace || !selection.channels.is_empty(),
            "--replace-channels requires a channel selection"
        );
    }
    Ok(())
}

fn channel_label(c: Option<&thd75_emu::MemoryChannel>) -> String {
    c.map_or_else(
        || "empty".into(),
        |c| {
            format!(
                "{} Hz  G{:02}  {}  {:?}",
                c.frequency_hz,
                c.group,
                if c.locked_out { "skip" } else { "scan" },
                c.name
            )
        },
    )
}

fn describe(item: &VirtualBackup) {
    let [a, b] = item.tuning_hz();
    println!(
        "Startup inputs matching the header {:?}",
        item.matching_inputs()
    );
    println!("Saved tuning  A {a} Hz  B {b} Hz  Pri {}", priority(item));
    for (slot, selection) in (1..).zip(item.dr_selections()) {
        if selection.is_some() {
            println!("DR selection {slot}  {}", dr_label(selection));
        }
    }
    println!("PF codes 940–944 {:02X?}", item.key_codes());
    println!(
        "Power-on message {:?}   Group links {:?}",
        item.message(),
        item.links()
            .enumerate()
            .filter_map(|(i, n)| Some((i, n?)))
            .collect::<Vec<_>>()
    );
    println!("{} programmed channels", item.channels().len());
    for c in item.channels() {
        println!("{:03}  {}", c.number, channel_label(Some(c)));
    }
}

fn dr_label(selection: Option<DrSelection<'_>>) -> String {
    selection.map_or_else(
        || "unavailable".to_owned(),
        |s| {
            format!(
                "{}  {} Hz  offset {} Hz",
                s.callsign, s.frequency_hz, s.offset_hz
            )
        },
    )
}

fn priority(item: &VirtualBackup) -> String {
    item.priority_frequency_hz()
        .map_or_else(|| "empty".to_owned(), |hz| format!("{hz} Hz"))
}

// A byte outside the decoded fields can still be significant. Include
// the header in offsets so users can compare with docs/FORMAT.md.
fn first_change(old: &VirtualBackup, new: &VirtualBackup) {
    if let Some((offset, (before, after))) = old
        .bytes()
        .iter()
        .zip(new.bytes())
        .enumerate()
        .find(|(_, (a, b))| a != b)
    {
        println!("  First change at 0x{offset:04X}  0x{before:02X} -> 0x{after:02X}");
    }
}

fn compare(old: &VirtualBackup, new: &VirtualBackup) -> Result<()> {
    let report = old.compare(new)?;
    println!(
        "Changed header bytes {}  settings bytes {}  settings pages {}",
        report.header_changed,
        report.payload_changed,
        old.changed_pages(new).count()
    );
    first_change(old, new);
    if old.matching_inputs() != new.matching_inputs() {
        println!(
            "Startup inputs matching the header {:?} -> {:?}",
            old.matching_inputs(),
            new.matching_inputs()
        );
    }
    for (band, (a, b)) in ['A', 'B']
        .into_iter()
        .zip(old.tuning_hz().into_iter().zip(new.tuning_hz()))
    {
        if a != b {
            println!("Saved tuning {band}  {a} Hz -> {b} Hz");
        }
    }
    if old.priority_frequency_hz() != new.priority_frequency_hz() {
        println!("Pri  {} -> {}", priority(old), priority(new));
    }
    for (slot, (a, b)) in (1..).zip(old.dr_selections().into_iter().zip(new.dr_selections())) {
        if a != b {
            println!("DR selection {slot}  {} -> {}", dr_label(a), dr_label(b));
        }
    }
    for (menu, (a, b)) in (940..=944).zip(old.key_codes().into_iter().zip(new.key_codes())) {
        if a != b {
            println!("PF menu {menu}  0x{a:02X} -> 0x{b:02X}");
        }
    }
    if old.message() != new.message() {
        println!(
            "Power-on message {:?} -> {:?}",
            old.message(),
            new.message()
        );
    }
    for (i, (a, b)) in old.links().zip(new.links()).enumerate() {
        if a != b {
            let label =
                |group: Option<u8>| group.map_or_else(|| "off".to_owned(), |g| format!("G{g:02}"));
            println!("Group link {i:02}  {} -> {}", label(a), label(b));
        }
    }
    for n in old.changed_channels(new) {
        let a = old.channels().iter().find(|c| c.number == n);
        let b = new.channels().iter().find(|c| c.number == n);
        println!(
            "Memory {n:03}  {} -> {}",
            channel_label(a),
            channel_label(b)
        );
        if a == b {
            println!("  Other bytes in the channel record differ.");
        }
    }
    Ok(())
}

impl Task {
    pub(super) fn run(&self, source: &Path, options: &Options) -> Result<ExitCode> {
        match self {
            Self::CheckAll(path) => {
                return matrix::check(source, options.boot.as_deref(), &VirtualBackup::read(path)?);
            }
            Self::Inspect(path) => describe(&VirtualBackup::read(path)?),
            Self::Diff(a, b) => compare(&VirtualBackup::read(a)?, &VirtualBackup::read(b)?)?,
            Self::Merge(base, donor) => {
                let dest = options.export.as_deref().context("missing output file")?;
                ensure!(!dest.try_exists()?, "choose a new backup filename");
                let old = VirtualBackup::read(base)?;
                let merged = old.merge(&VirtualBackup::read(donor)?, &options.selection)?;
                let mut guest = Radio::open_with_input(
                    source,
                    options.boot.as_deref(),
                    None,
                    DspMode::Reply,
                    None,
                    options.boot_input.unwrap_or_default(),
                )?;
                let check = guest.check_config(merged.bytes())?;
                ensure!(
                    check.identical(),
                    "guest changed {} header and {} settings bytes on re-export. No file written.",
                    check.header_changed,
                    check.payload_changed
                );
                save(dest, merged.bytes())?;
                println!(
                    "Saved {} memories to {} after a byte-identical V1.03 round trip.",
                    check.memory_count,
                    dest.display()
                );
            }
        }
        Ok(ExitCode::SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_subset_and_reject_mixed_modes() -> Result<(), Box<dyn std::error::Error>> {
        let mut s = BackupSelection::default();
        take(&mut s, "005-006,999,links,message,5")?;
        assert!(s.links && s.message);
        assert_eq!(s.channels, [5, 6, 999].into());
        for bad in ["", "999-002", "1000", "1,", "message:1"] {
            assert!(take(&mut s, bad).is_err(), "{bad}");
        }
        let parse = |args: &[&str]| super::super::parse(args.iter().map(Into::into));
        let all = parse(&["--check-config-all", "a", "--boot", "rom"])?;
        assert!(
            matches!(all.backups, Some(Task::CheckAll(_))),
            "matrix mode"
        );
        assert_eq!(all.boot.as_deref(), Some(Path::new("rom")));
        let _valid = parse(&[
            "--merge-config",
            "a",
            "b",
            "--take",
            "005",
            "--export-config",
            "c",
        ])?;
        for args in [
            &["--inspect-config", "a", "--profile", "p"][..],
            &["--take", "1"],
            &["--merge-config", "a", "b", "--take", "2"],
            &["--diff-config", "a", "b", "--export-config", "c"],
            &["--inspect-config", "a", "--clock"],
            &["--check-config-all", "a", "--profile", "p"],
            &["--check-config-all", "a", "--boot-input", "0"],
            &["--check-config-all", "a", "--export-config", "b"],
            &["--check-config-all", "a", "--check-config", "a"],
            &["--check-config-all", "a", "--inspect-config", "a"],
            &["--check-config-all", "a", "menu"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        Ok(())
    }
}
