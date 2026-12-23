// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Offline comparison of a simulated RX WAV and a local reference WAV.
//! It reports lag, gain, residual error, filter/band differences, gate and
//! tone latency, and a false-positive guard. It never opens audio hardware
//! and makes no claim about physical fidelity.

#[path = "receive_calibration/analysis.rs"]
mod analysis;
#[path = "receive_calibration/cli.rs"]
mod cli;
#[path = "receive_calibration/wav.rs"]
mod wav;

use png as _;
use std::{env, ffi::OsString, io, process::ExitCode};
use thd75_emu_cli as _;

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let mut stdout = io::stdout().lock();
    match cli::run(&args, &mut stdout) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("receive_calibration: {error:#}");
            ExitCode::from(1)
        }
    }
}
