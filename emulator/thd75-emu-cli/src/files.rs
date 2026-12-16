// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Single-radio virtual SD transfers.

use anyhow::Result;
use std::path::PathBuf;
use thd75_emu::Radio;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Transfer {
    List(String),
    Get(String, PathBuf),
    Put(PathBuf, String),
}

impl Transfer {
    pub(super) fn host_output(&self) -> Option<&std::path::Path> {
        if let Self::Get(_, path) = self {
            Some(path)
        } else {
            None
        }
    }

    pub(super) fn run(&self, radio: &mut Radio) -> Result<()> {
        match self {
            Self::List(dir) => {
                for entry in radio.sd_entries(dir)? {
                    let kind = if entry.directory { "DIR" } else { "FILE" };
                    println!(
                        "{kind:<4} {:>9} {:<12} {}",
                        entry.size, entry.alias, entry.name
                    );
                }
            }
            Self::Get(path, host) => {
                radio.sd_export_file(path, host)?;
                println!("Exported {path}");
            }
            Self::Put(host, path) => {
                radio.sd_import_file(path, host)?;
                radio.save_profile()?;
                println!("Imported {path} and saved the profile");
            }
        }
        Ok(())
    }
}
