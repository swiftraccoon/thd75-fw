// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compare real CLI exit codes, reports and exported frames for a local
//! V1.03 label edit. Keep firmware copies and screenshots in a private
//! temporary directory owned by each test.

use std::{
    env, fs,
    io::BufReader,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use thd75_emu_cli as _;

use anyhow::{Context, Result, ensure};
use thd75_emu::{HEIGHT, WIDTH};

struct Fixture {
    root: PathBuf,
    stock: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Result<Self> {
        let stock = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = env::temp_dir().join(format!("thd75-{name}-{}-{nonce}", std::process::id()));
        let mut directory = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let _ = directory.mode(0o700);
        }
        directory.create(&root)?;
        let fixture = Self { root, stock };
        // Match the stock library test's four-byte edit to menu 101.
        let file = "FIRMWARE_0x00200000.bin";
        let mut firmware = fs::read(fixture.stock.join(file))?;
        let label = firmware.get_mut(0xb7c..0xb80).context("menu 101 label")?;
        ensure!(label == b"Beat", "unexpected V1.03 label");
        label.copy_from_slice(b"Test");
        fs::write(fixture.root.join(file), firmware)?;
        Ok(fixture)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
        let _ = command.arg(&self.stock).arg("--compare").arg(&self.root);
        if let Some(boot) = env::var_os("THD75_BOOT") {
            let _ = command.arg("--boot").arg(boot);
        }
        command
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.root));
    }
}

fn pixels(path: &Path) -> Result<Vec<u8>> {
    let mut reader = png::Decoder::new(BufReader::new(fs::File::open(path)?)).read_info()?;
    let mut rgb = vec![0; WIDTH * HEIGHT * 3];
    let frame = reader.next_frame(&mut rgb)?;
    ensure!(
        frame.width == u32::try_from(WIDTH)?
            && frame.height == u32::try_from(HEIGHT)?
            && frame.color_type == png::ColorType::Rgb
            && frame.bit_depth == png::BitDepth::Eight,
        "expected a single RGB8 LCD frame in {}",
        path.display()
    );
    reader.finish()?;
    Ok(rgb)
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn changed_label_exports_only_the_differing_step() -> Result<()> {
    let fixture = Fixture::new("changed")?;
    let frames = fixture.root.join("frames");
    let output = fixture
        .command()
        .arg("--diff-dir")
        .arg(&frames)
        .args(["select:101", "menu"])
        .output()?;
    let report = String::from_utf8(output.stdout)?;
    assert_eq!(
        output.status.code(),
        Some(2),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The script must continue after the changed frame and return Home.
    let mut lines = report.lines();
    assert_eq!(lines.next(), Some("0000  Home - enter=0  same"));
    assert_eq!(
        lines.next(),
        Some("0001  Item 101 enter=1  134 pixels at (5,87)..(38,104)")
    );
    assert_eq!(lines.next(), Some("0002  Home - enter=0  same"));
    assert_eq!(lines.next(), Some("1 of 3 frames differ"));
    assert_eq!(lines.next(), None);
    assert_eq!(fs::read_dir(&frames)?.count(), 4);
    let page = fs::read_to_string(frames.join("index.html"))?;
    ensure!(
        page.contains("0001-mask.png")
            && page.contains("134 pixels")
            && !page.contains("0000-stock.png"),
        "wrong HTML comparison"
    );
    let mask = pixels(&frames.join("0001-mask.png"))?;
    assert_eq!(
        mask.as_chunks::<3>()
            .0
            .iter()
            .filter(|&&p| p == [255, 178, 65])
            .count(),
        134
    );
    let stock = pixels(&frames.join("0001-stock.png"))?;
    let patched = pixels(&frames.join("0001-patched.png"))?;
    let mut differences = 0;
    for (index, (a, b)) in stock
        .as_chunks::<3>()
        .0
        .iter()
        .zip(patched.as_chunks::<3>().0)
        .enumerate()
    {
        if a != b {
            let (x, y) = (index % WIDTH, index / WIDTH);
            ensure!(
                (5..=38).contains(&x) && (87..=104).contains(&y),
                "unexpected change at ({x}, {y})"
            );
            differences += 1;
        }
    }
    assert_eq!(differences, 134);
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn unrelated_peripheral_steps_match_with_an_edited_label() -> Result<()> {
    let fixture = Fixture::new("matching")?;
    let output = fixture
        .command()
        .args([
            "--clock",
            "--stats",
            "wait:200",
            "uart0:490d",
            "uart1:ff",
            "dsp-status:1",
            "samples:128:0",
        ])
        .output()?;
    let report = String::from_utf8(output.stdout)?;
    let stats = String::from_utf8(output.stderr)?;
    assert!(output.status.success(), "{report}\n{stats}");
    assert_eq!(report.lines().last(), Some("0 of 6 frames differ"));
    for field in [
        "RTC 2026-12-14 13:22:00",
        "uart_received: [2, 1]",
        "dsp_last_status: Some(1)",
        "receiver_samples: [128, 0]",
    ] {
        assert_eq!(stats.matches(field).count(), 2, "{stats}");
    }
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn replay_scan_rewinds_both_receivers() -> Result<()> {
    let fixture = Fixture::new("scan")?;
    let output = fixture
        .command()
        .args([
            "--clock",
            "--replay",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../scenarios/band-scan.txt"),
        ])
        .output()?;
    let report = String::from_utf8(output.stdout)?;
    let stats = String::from_utf8(output.stderr)?;
    assert!(output.status.success(), "{report}\n{stats}");
    assert_eq!(report.lines().last(), Some("0 of 12 frames differ"));
    let busy = "RX [144075000, 430000000] Hz  scan [1, 0]  level [128, 0]  squelch [true, false]";
    assert_eq!(stats.matches(busy).count(), 4, "{stats}");
    assert_eq!(
        stats.matches("squelch [false, false]").count(),
        2,
        "{stats}"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn replay_diagnostics_identify_first_divergence() -> Result<()> {
    let fixture = Fixture::new("assertions")?;
    let commands = fixture.root.join("actions.txt");
    fs::write(&commands, "expect:view:Home\nselect:101\nexpect:menu:101\n")?;
    let accepted = fixture.command().arg("--replay").arg(&commands).output()?;
    assert_eq!(accepted.status.code(), Some(2));
    let mut stock = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
    let _ = stock.arg(&fixture.stock);
    if let Some(boot) = env::var_os("THD75_BOOT") {
        let _ = stock.arg("--boot").arg(boot);
    }
    let item = stock.arg("--replay").arg(&commands).output()?;
    ensure!(item.status.success(), "could not establish stock LCD");
    let digest = std::str::from_utf8(&item.stdout)?
        .lines()
        .last()
        .and_then(|line| line.split_whitespace().nth(2))
        .context("missing item digest")?;
    let failed = fixture
        .command()
        .arg("--replay")
        .arg(&commands)
        .arg(format!("expect:lcd:{digest}"))
        .arg("reload")
        .output()?;
    assert_eq!(failed.status.code(), Some(1));
    let reason = std::str::from_utf8(&failed.stderr)?;
    assert!(
        reason.contains("patched failed at step 4") && reason.contains("observed"),
        "{reason}"
    );
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn shared_environment_scripts() -> Result<()> {
    let stock = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    for script in ["receivers.txt", "dstar-receivers.txt"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
        let _ = command.arg(&stock);
        if let Some(boot) = env::var_os("THD75_BOOT") {
            let _ = command.arg("--boot").arg(boot);
        }
        let output = command
            .arg("--receivers")
            .arg(Path::new("../scenarios").join(script))
            .output()?;
        ensure!(
            output.status.success(),
            "{script}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let results = String::from_utf8(output.stdout)?;
        ensure!(
            results.contains("Ridge  ") && results.contains("Valley  "),
            "missing receiver"
        );
        if script.starts_with("dstar") {
            let mut last = results
                .lines()
                .rev()
                .filter_map(|line| line.split_whitespace().nth(4));
            let ridge = last.next().context("missing display")?;
            let valley = last.next().context("missing second display")?;
            assert_eq!(ridge, valley);
            assert_ne!(Some(ridge), last.next());
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_changes_are_visible_even_with_identical_screens() -> Result<()> {
    let fixture = Fixture::new("dsp-compare")?;
    let name = "DATA_00E0_0x00E00000.bin";
    let mut dsp = fs::read(fixture.stock.join(name))?;
    let selector = dsp.get_mut(0x98981).context("INT9 event")?;
    ensure!(*selector == 67, "unexpected stock selector");
    *selector = 66;
    // Swap the priority 1 and 2 entries. Shared startup runs one
    // switch earlier. Change the isolated status builder as well.
    for (offset, entry) in [(0x98d28, 0x1182_5840_u32), (0x98d74, 0xc203_5ae0)] {
        dsp.get_mut(offset..offset + 4)
            .context("entry")?
            .copy_from_slice(&entry.to_le_bytes());
    }
    // Edit the status byte the startup wrapper actually queues.
    *dsp.get_mut(0x423a7).context("startup payload")? = 0x26;
    *dsp.get_mut(0x45b2d).context("command")? = 0x56;
    fs::write(fixture.root.join(name), dsp)?;
    let out = fixture.root.join("report");
    let result = fixture
        .command()
        .args(["dsp-info", "--diff-dir"])
        .arg(&out)
        .output()?;
    let trace = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(2), "{trace}");
    assert_eq!(trace.matches("7 DSP task frames").count(), 2);
    let html = fs::read_to_string(out.join("index.html"))?;
    for expected in [
        "DSP startup report",
        "7, 8, 67, 10",
        "7, 8, 66, 10",
        "4 DSP task handoffs",
        "3 DSP task handoffs",
        "matches modeled ARM startup packet",
        "differs from modeled ARM startup packet",
        "0x80000080  [80, 80, 00, 01, 01,",
        "0x80005b20  group=0x00  command=0x90  length=1",
        "0x80005b20  group=0x00  command=0x92  length=1",
    ] {
        assert!(html.contains(expected), "missing {expected}");
    }
    assert!(!html.contains("0001-mask.png"), "unexpected LCD change");
    Ok(())
}
