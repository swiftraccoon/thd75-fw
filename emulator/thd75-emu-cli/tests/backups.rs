// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Offline CLI reports should work without any firmware or profile.

use anyhow::{Context as _, Result};
use png as _;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use thd75_emu::Radio;
use thd75_emu_cli as _;

struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn emu(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
    let _ = cmd.current_dir(dir).arg("absent-sections");
    cmd
}

fn check(condition: bool, message: impl Into<String>) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

#[test]
fn virtual_backup_reports_and_conflicting_flags() -> Result<(), Box<dyn std::error::Error>> {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = env::temp_dir().join(format!("thd75-backups-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir)?;
    let files = Files(dir);
    let mut data = vec![0xff; Radio::CONFIG_SIZE];
    let header = b"TH-D75\xff\xffV1.03\xff\xff\xffTH-D75";
    data.get_mut(..header.len())
        .context("header")?
        .copy_from_slice(header);
    *data.get_mut(0x81).context("marker")? = b'9';
    data.get_mut(0x400..0x404)
        .context("A")?
        .copy_from_slice(&145_000_000_u32.to_le_bytes());
    data.get_mut(0x428..0x42c)
        .context("B")?
        .copy_from_slice(&430_000_000_u32.to_le_bytes());
    data.get_mut(0x11c0..0x11d0).context("message")?.fill(0);
    data.get_mut(0x117a..0x117f)
        .context("PF")?
        .copy_from_slice(&[10, 11, 34, 35, 36]);
    fs::write(files.0.join("from.d75"), &data)?;
    *data.get_mut(0x81).context("marker")? = b'A';
    *data.get_mut(0x117e).context("PF")? = 0x71;
    *data.get_mut(0x3230).context("Pri flags")? = 0;
    data.get_mut(0x790..0x794)
        .context("DR frequency")?
        .copy_from_slice(&438_500_000_u32.to_le_bytes());
    data.get_mut(0x794..0x798)
        .context("DR offset")?
        .copy_from_slice(&5_000_000_u32.to_le_bytes());
    data.get_mut(0x7a7..0x7af)
        .context("DR callsign")?
        .copy_from_slice(b"N0LAB  B");
    for offset in [0x400, 0xf850] {
        data.get_mut(offset..offset + 4)
            .context("A, Pri")?
            .copy_from_slice(&145_500_000_u32.to_le_bytes());
    }
    let to = files.0.join("to.d75");
    fs::write(&to, &data)?;
    let inspect = emu(&files.0)
        .args(["--inspect-config", "to.d75"])
        .output()?;
    check(inspect.status.success(), format!("{inspect:?}"))?;
    let report = String::from_utf8(inspect.stdout)?;
    assert!(
        report.contains("DR selection 1  N0LAB  B  438500000 Hz  offset 5000000 Hz")
            && !report.contains("DR selection 2"),
        "{report}"
    );
    assert!(
        report.contains("A 145500000 Hz  B 430000000 Hz  Pri 145500000 Hz"),
        "{report}"
    );
    assert!(
        report.contains("PF codes 940–944 [0A, 0B, 22, 23, 71]"),
        "{report}"
    );

    let diff = emu(&files.0)
        .args(["--diff-config", "from.d75", "to.d75"])
        .output()?;
    check(diff.status.success(), format!("{diff:?}"))?;
    let report = String::from_utf8(diff.stdout)?;
    for field in [
        "First change at 0x0081  0x39 -> 0x41",
        "Startup inputs matching the header [0, 3, 4, 6] -> [2]",
        "Saved tuning A  145000000 Hz -> 145500000 Hz",
        "Pri  empty -> 145500000 Hz",
        "DR selection 1  unavailable -> N0LAB  B  438500000 Hz  offset 5000000 Hz",
        "PF menu 944  0x24 -> 0x71",
    ] {
        assert!(report.contains(field), "{report}");
    }
    assert!(!report.contains("Saved tuning B"), "{report}");
    let rejected = emu(&files.0)
        .args(["--check-config-all", "to.d75", "--boot-input", "2"])
        .output()?;
    assert_eq!(rejected.status.code(), Some(1));
    assert!(
        String::from_utf8(rejected.stderr)?.contains("--boot-input applies only to a single radio"),
        "wrong argument error"
    );
    assert!(fs::read(to)? == data, "input was changed");
    Ok(())
}
