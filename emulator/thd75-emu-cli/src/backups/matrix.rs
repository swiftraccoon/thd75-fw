// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Exercise menu 810 on every input, including those whose header
//! markers differ. Never infer a guest response from the marker.

use anyhow::{Context as _, Result};
use std::{path::Path, process::ExitCode, thread};
use thd75_emu::{BackupTrial, DspMode, Radio, VirtualBackup};

fn run(
    source: &Path,
    boot: Option<&Path>,
    backup: &VirtualBackup,
    input: u8,
) -> Result<BackupTrial> {
    let mut radio = Radio::open_with_input(source, boot, None, DspMode::Reply, None, input)?;
    backup.round_trip(&mut radio)
}

#[derive(Default)]
struct Counts {
    exact: Vec<u8>,
    changed: Vec<u8>,
    invalid: Vec<u8>,
    mcp: Vec<u8>,
}

impl Counts {
    fn record(
        &mut self,
        path: &str,
        input: u8,
        backup: &VirtualBackup,
        result: &BackupTrial,
    ) -> Result<()> {
        let replay = match result {
            BackupTrial::Exported(replay) => replay,
            BackupTrial::Invalid => {
                self.invalid.push(input);
                println!("{path} {input:02}  invalid (dialog 19, no settings writes)");
                return Ok(());
            }
            BackupTrial::RequiresMcp => {
                self.mcp.push(input);
                println!("{path} {input:02}  use MCP-D75 (dialog 21, no settings writes)");
                return Ok(());
            }
        };
        let report = backup.compare(replay)?;
        if report.identical() {
            self.exact.push(input);
            println!(
                "{path} {input:02}  identical  memories {}",
                report.memory_count
            );
        } else {
            self.changed.push(input);
            println!(
                "{path} {input:02}  changed  header bytes {}  settings bytes {}  channels {}  pages {}",
                report.header_changed,
                report.payload_changed,
                backup.changed_channels(replay).len(),
                backup.changed_pages(replay).count()
            );
            super::first_change(backup, replay);
        }
        Ok(())
    }

    fn print(&self, name: &str) {
        println!(
            "{name}  identical {:?}  changed {:?}  invalid {:?}  MCP-D75 {:?}",
            self.exact, self.changed, self.invalid, self.mcp
        );
    }

    fn outcome(&self, mismatch: &[u8]) -> ExitCode {
        if self.exact.is_empty() || !self.changed.is_empty() || !mismatch.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        }
    }
}

pub(super) fn check(
    source: &Path,
    boot: Option<&Path>,
    backup: &VirtualBackup,
) -> Result<ExitCode> {
    let mut app = Counts::default();
    let mut stage0 = Counts::default();
    let mut mismatch = Vec::new();
    println!(
        "V1.03 virtual restore. Startup inputs matching the header {:?}",
        backup.matching_inputs()
    );
    for input in 0..=15 {
        // Each Unicorn guest stays on its creating thread. At most two
        // simultaneous trials keep the peak independent of the input count.
        let (direct, via_boot) = thread::scope(|scope| -> Result<_> {
            let other = boot.map(|rom| scope.spawn(move || run(source, Some(rom), backup, input)));
            let direct = run(source, None, backup, input)
                .with_context(|| format!("application input {input}"))?;
            let via_boot = other
                .map(|job| {
                    job.join()
                        .map_err(|_| anyhow::anyhow!("boot worker stopped"))?
                        .with_context(|| format!("Boot Program input {input}"))
                })
                .transpose()?;
            Ok((direct, via_boot))
        })?;
        app.record("application", input, backup, &direct)?;
        if let Some(replay) = via_boot {
            stage0.record("boot-program", input, backup, &replay)?;
            if direct != replay {
                mismatch.push(input);
            }
        }
    }
    app.print("application");
    if boot.is_some() {
        stage0.print("boot-program");
        println!("Startup route disagreements {mismatch:?}");
    }
    Ok(app.outcome(&mismatch))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    #[test]
    fn require_one_exact_export_and_no_changes_or_disagreements()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut counts = Counts {
            invalid: vec![8],
            mcp: vec![2],
            ..Counts::default()
        };
        let changed = ExitCode::from(2);
        check(
            counts.outcome(&[]) == changed,
            "invalid or MCP counts must fail",
        )?;
        counts.exact.push(0);
        check(
            counts.outcome(&[]) == ExitCode::SUCCESS,
            "exact export must pass",
        )?;
        check(counts.outcome(&[2]) == changed, "disagreement must fail")?;
        counts.changed.push(14);
        check(counts.outcome(&[]) == changed, "changed export must fail")?;
        Ok(())
    }
}
