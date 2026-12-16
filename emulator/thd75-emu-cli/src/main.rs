// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Command line entry point for the headless emulator.

use png as _;
use thd75_emu as _;

fn main() -> anyhow::Result<std::process::ExitCode> {
    thd75_emu_cli::run()
}
