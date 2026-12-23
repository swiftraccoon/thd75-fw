// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Reproduce three Home captures with the stock DSP, a virtual serial
//! peer and a synthetic carrier. No radio or reference BMP is needed.

use anyhow::{Context as _, Result};
use png as _;
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use thd75_emu::Screen;
use thd75_emu_cli as _;

fn check(condition: bool, message: impl Into<String>) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

struct CaptureDir(PathBuf);

impl Drop for CaptureDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn check_home(
    name: &str,
    modes: &[&str],
    time: &str,
    level: u8,
    expected: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let sections = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = env::temp_dir().join(format!("thd75-{name}-{}-{nonce}", std::process::id()));
    #[cfg(unix)]
    let mut dir = fs::DirBuilder::new();
    #[cfg(not(unix))]
    let dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let _ = dir.mode(0o700);
    }
    dir.create(&path)?;
    let files = CaptureDir(path);
    let bmp = files.0.join("home.bmp");

    let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
    let _ = command.arg(sections);
    if let Some(boot) = env::var_os("THD75_BOOT") {
        let _ = command.arg("--boot").arg(boot);
    }
    let output = command
        .args(["--firmware-dsp", "--boot-input", "8"])
        .args(["select:930", "enter", "down", "save", "menu"])
        .args(["battery:108", "wait:400", "serial-peer"])
        .args(["select:400", "enter", "down", "save", "menu"])
        .args([
            "tune:146940",
            "f",
            "tap:menu",
            "f",
            "tap:menu",
            "f",
            "7",
            "rev",
        ])
        .args(["ab", "tune:162425", "f", "tap:menu", "f", "tap:menu"])
        .args(modes)
        .args(["f", "moni", "turn:-2", "tap:enter"])
        .arg(format!("rtc:2026-12-14T{time}"))
        .arg(format!("signal-hz:162425000:{level}"))
        .args(["expect:view:Home", "expect:band:B", "expect:squelch:B:on"])
        .arg(format!("expect:lcd:{expected}"))
        .arg("--bmp")
        .arg(&bmp)
        .output()?;
    let log = std::str::from_utf8(&output.stderr)?;
    check(output.status.success(), format!("{name} failed: {log}"))?;

    // The guest may redraw Home during microphone debounce. Check the
    // actual BMP against the same RGB565LE SHA-256 as the pre-capture LCD.
    // capture_rgb checks every header field except the zero fields below
    // and enforces the exact bottom-up BGR encoding for each pixel.
    let bytes = fs::read(bmp)?;
    let rgb = Screen::capture_rgb(&bytes)?;
    let header = bytes.first_chunk::<54>().context("short BMP header")?;
    assert_eq!(&header[6..10], &[0; 4], "{name} BMP reserved bytes");
    assert_eq!(
        &header[38..54],
        &[0; 16],
        "{name} BMP resolution and palette"
    );
    assert_eq!(Screen::exported_digest(&rgb, false)?, expected, "{name}");
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn home_am_1742() -> Result<(), Box<dyn std::error::Error>> {
    check_home(
        "am-1742",
        &["mode", "mode"],
        "17:42:00",
        40,
        "dc8916d49877d7550856f9864e78a3e01b114860bb9be8f1fe12302c92f478f2",
    )
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn home_am_1805() -> Result<(), Box<dyn std::error::Error>> {
    check_home(
        "am-1805",
        &["mode", "mode"],
        "18:05:00",
        40,
        "d757f2e19bcd1d34cf39d6b52c90c0c5339e0af00e771d1f0d85899995f62c82",
    )
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn home_lsb_1805() -> Result<(), Box<dyn std::error::Error>> {
    check_home(
        "lsb-1805",
        &["mode", "mode", "mode"],
        "18:05:00",
        31,
        "de7adea4384b730d35db2e51f64a039dda526dcc5dd40c10295cd50a5aa32cd5",
    )
}
