// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Command-line entry point for the receive calibration example.

use crate::{analysis, wav::Wav};
use anyhow::{Context as _, Result, ensure};
use std::{ffi::OsString, io::Write, path::PathBuf, process::ExitCode};

pub(crate) const USAGE: &str = "\
Usage: receive_calibration <simulated-rx.wav> <reference.wav>

Both files must be mono integer PCM16 or PCM32 at the same 8-48 kHz rate,
at least 20 ms and at most 16 MiB. Use the emulator's --dsp-audio,
--dsp-wav or --dsp-wav-normalized output for the simulated RX WAV. All
comparisons are offline; no hardware is accessed.

Exit status: 0 guard pass, 2 guard warning/failure, 1 input or format error.";

/// Run the comparison with explicit arguments and output writer.
///
/// `--help` and `-h` are recognized only when they are the sole argument so
/// a WAV path with either name remains usable.
pub(crate) fn run(args: &[OsString], output: &mut impl Write) -> Result<ExitCode> {
    if let [arg] = args
        && (arg == "--help" || arg == "-h")
    {
        writeln!(output, "{USAGE}")?;
        output.flush()?;
        return Ok(ExitCode::SUCCESS);
    }
    ensure!(args.len() == 2, "expected two WAV paths\n{USAGE}");
    let simulated_path = PathBuf::from(args.first().context("missing simulated WAV")?);
    let reference_path = PathBuf::from(args.get(1).context("missing reference WAV")?);
    let simulated = Wav::read(&simulated_path)?;
    let reference = Wav::read(&reference_path)?;
    let report = analysis::analyze(&simulated, &reference)?;
    write!(output, "{}", report.render()?)?;
    output.flush()?;
    Ok(if report.guard.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}
