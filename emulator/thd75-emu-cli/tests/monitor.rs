// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Exercise the CLI's local recording paths with synthetic voice frames.

use anyhow::{Context as _, Result};
use png as _;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};
use thd75_emu as _;
use thd75_emu_cli as _;

fn check(condition: bool, message: impl Into<String>) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

struct Files(PathBuf);

impl Files {
    fn new(case: &str) -> Result<Self> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = env::temp_dir().join(format!("thd75-{case}-{}-{nonce}", std::process::id()));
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
        Ok(Self(path))
    }

    fn monitor(&self, sections: &Path, input: &str) -> Result<Output> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
        let _ = command.arg(sections);
        if let Some(boot) = env::var_os("THD75_BOOT") {
            let _ = command.arg("--boot").arg(boot);
        }
        Ok(command
            .args([
                "--reply",
                "--clock",
                "tap:mode",
                "signal:144000:128",
                "after:3:144000000:0",
                "--monitor-dv",
                "dstar:A:N0CALL:D75:Audio check",
            ])
            .arg(self.0.join(input))
            .arg(self.0.join("heard.wav"))
            .output()?)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

#[test]
fn existing_output_is_protected_before_boot() -> Result<(), Box<dyn std::error::Error>> {
    let files = Files::new("protect-wav")?;
    let output = files.0.join("heard.wav");
    fs::write(&output, b"keep")?;
    let result = files.monitor(&files.0.join("absent-sections"), "absent.s16")?;
    let error = String::from_utf8(result.stderr)?;
    assert_eq!(result.status.code(), Some(1), "{error}");
    check(error.contains("output already exists"), &error)?;
    assert_eq!(fs::read(output)?, b"keep");
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn decoded_voice_exports_only_open_samples_and_rejects_archives()
-> Result<(), Box<dyn std::error::Error>> {
    let sections = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let files = Files::new("voice")?;
    let output = files.0.join("heard.wav");
    // A Stargazer container with 48 records passes a raw frame length
    // check. Mistaking it for PCM would put encoded data into the WAV.
    let mut archive = b"STGZAMBE\x01\x00\x0d\x00".to_vec();
    archive.resize(16 + 48 * 13, 0);
    fs::write(files.0.join("voice.ambe"), archive)?;
    let rejected = files.monitor(&sections, "voice.ambe")?;
    let error = String::from_utf8(rejected.stderr)?;
    assert_eq!(rejected.status.code(), Some(1), "{error}");
    check(error.contains("raw 8 kHz PCM16LE"), &error)?;
    check(!output.try_exists()?, "invalid PCM created a WAV")?;

    // Two 20 ms frames. At tick three the carrier disappears, muting
    // exactly the second frame. Both halves contain nonzero samples.
    let pcm = (-159_i16..=160)
        .flat_map(i16::to_le_bytes)
        .collect::<Vec<_>>();
    fs::write(files.0.join("two frames.s16"), &pcm)?;
    let result = files.monitor(&sections, "two frames.s16")?;
    let log = String::from_utf8(result.stderr)?;
    check(result.status.success(), &log)?;
    for line in [
        "Monitor 8000 Hz, 320 samples, 4 ticks",
        "samples 0..160  DV  Open",
        "samples 160..320  DV  Squelch",
    ] {
        check(log.contains(line), &log)?;
    }
    let bytes = fs::read(output)?;
    let (header, audio) = bytes.split_first_chunk::<44>().context("short WAV")?;
    // Canonical PCM16 mono at 8 kHz with exactly 640 bytes of data.
    assert_eq!(&header[..4], b"RIFF");
    assert_eq!(&header[4..8], &676_u32.to_le_bytes());
    assert_eq!(&header[8..24], b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    assert_eq!(&header[24..28], &8_000_u32.to_le_bytes());
    assert_eq!(&header[28..32], &16_000_u32.to_le_bytes());
    assert_eq!(&header[32..40], b"\x02\0\x10\0data");
    assert_eq!(&header[40..], &640_u32.to_le_bytes());
    assert_eq!(audio.len(), pcm.len());
    assert_eq!(audio.get(..320), pcm.get(..320));
    assert_eq!(audio.get(320..), Some([0; 320].as_slice()));
    Ok(())
}
