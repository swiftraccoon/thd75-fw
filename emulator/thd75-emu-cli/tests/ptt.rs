// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! CLI PTT consumer checks.

use anyhow::{Context as _, Result};
use png as _;
use std::{env, process::Command};
use thd75_emu as _;
use thd75_emu_cli as _;

fn application() -> Result<Command> {
    let sections = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
    let _ = command.arg(sections);
    if let Some(boot) = env::var_os("THD75_BOOT") {
        let _ = command.arg("--boot").arg(boot);
    }
    Ok(command)
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn ptt_transitions_keep_home_and_reach_block_160() -> Result<(), Box<dyn std::error::Error>> {
    let result = application()?
        .args([
            "--firmware-dsp",
            "--stats",
            "wait:4",
            "ptt:down",
            "wait:4",
            "ptt:up",
        ])
        .output()?;
    let log = std::str::from_utf8(&result.stderr)?;
    if !result.status.success() {
        return Err(log.to_owned().into());
    }
    if !log.contains("DSP block 160") {
        return Err(log.to_owned().into());
    }
    if !log.contains("dsp_timeouts: 0") {
        return Err(log.to_owned().into());
    }
    let stdout = std::str::from_utf8(&result.stdout)?;
    let mut lines = stdout.lines().skip(1);
    let first = lines.next().context("missing initial report")?;
    let last = lines.last().context("missing final report")?;
    let digest = |line: &str| line.split_whitespace().nth(2).map(str::to_owned);
    if digest(first) != digest(last) || digest(first).is_none() {
        return Err(format!("Home digest changed: {first:?} -> {last:?}").into());
    }
    Ok(())
}
