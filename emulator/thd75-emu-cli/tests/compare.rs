// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compare real CLI exit codes, reports and exported frames for local
//! V1.03 edits. Keep firmware copies and screenshots in a private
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
        // Match the stock library test's four-byte edit to menu 101.
        Self::edit(name, 0xb7c, b"Beat", b"Test")
    }

    fn edit<const N: usize>(
        name: &str,
        offset: usize,
        original: &[u8; N],
        replacement: &[u8; N],
    ) -> Result<Self> {
        Self::section_edit(
            name,
            "FIRMWARE_0x00200000.bin",
            offset,
            original,
            replacement,
        )
    }

    fn section_edit<const N: usize>(
        name: &str,
        file: &str,
        offset: usize,
        original: &[u8; N],
        replacement: &[u8; N],
    ) -> Result<Self> {
        let stock = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = env::temp_dir().join(format!("thd75-{name}-{}-{nonce}", std::process::id()));
        #[cfg(unix)]
        let mut directory = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let directory = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let _ = directory.mode(0o700);
        }
        directory.create(&root)?;
        let fixture = Self { root, stock };
        let mut firmware = fs::read(fixture.stock.join(file))?;
        let bytes = firmware
            .get_mut(offset..offset + N)
            .context("firmware edit")?;
        ensure!(bytes == original, "unexpected V1.03 bytes at {offset:#x}");
        bytes.copy_from_slice(replacement);
        fs::write(fixture.root.join(file), firmware)?;
        Ok(fixture)
    }

    fn stock_command(&self) -> Command {
        stock_command(&self.stock)
    }

    fn command(&self) -> Command {
        let mut command = self.stock_command();
        let _ = command.arg("--compare").arg(&self.root);
        command
    }
}

fn stock_command(stock: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
    let _ = command.arg(stock);
    if let Some(boot) = env::var_os("THD75_BOOT") {
        let _ = command.arg("--boot").arg(boot);
    }
    command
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

fn check(condition: bool, message: impl Into<String>) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn changed_label_exports_only_the_differing_step() -> Result<(), Box<dyn std::error::Error>> {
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
    check(
        page.contains("0001-mask.png")
            && page.contains("134 pixels")
            && !page.contains("0000-stock.png"),
        "wrong HTML comparison",
    )?;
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
            check(
                (5..=38).contains(&x) && (87..=104).contains(&y),
                format!("unexpected change at ({x}, {y})"),
            )?;
            differences += 1;
        }
    }
    assert_eq!(differences, 134);
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn unrelated_peripheral_steps_match_with_an_edited_label() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("matching")?;
    let output = fixture
        .command()
        .args([
            "--reply",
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
        "DSP startup (simulated reply)",
        "receiver_samples: [128, 0]",
    ] {
        assert_eq!(stats.matches(field).count(), 2, "{stats}");
    }
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn lab_and_stats_keep_the_guest_startup_separate_from_the_probe()
-> Result<(), Box<dyn std::error::Error>> {
    let stock = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    for (mode, startup) in [
        (
            "--firmware-dsp",
            "DSP startup (firmware)  packet 0x00  prompts 0x00  AMBE 0x01 (ready bit clear)  ARM event 9 = 127",
        ),
        (
            "--reply",
            "DSP startup (simulated reply)  packet 0x00  prompts 0x00  AMBE 0x80 (ready bit set)  ARM event 9 = 0",
        ),
        ("--timeout", "DSP startup (timeout)  no reply"),
    ] {
        let output = stock_command(&stock)
            .args([mode, "--stats", "lab", "dsp-handshake", "lab"])
            .output()?;
        let log = std::str::from_utf8(&output.stderr)?;
        assert!(output.status.success(), "{mode}\n{log}");
        let (before, after) = log
            .split_once("Isolated V1.03 DSP startup")
            .context("missing disposable handshake")?;
        assert_eq!(before.matches(startup).count(), 1, "{mode}\n{log}");
        assert!(after.contains("AMBE 0x01 (erased footer)"), "{mode}\n{log}");
        assert_eq!(after.matches(startup).count(), 2, "{mode}\n{log}");
        assert_eq!(
            log.matches("Simulated report injection").count(),
            if mode == "--reply" { 2 } else { 0 },
            "{mode}\n{log}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_runs_in_single_and_linked_sessions() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("firmware-dsp")?;
    let startup = "dsp_sent: 12, dsp_replies: 3, dsp_timeouts: 0, dsp_last_status: None";
    let output = fixture
        .stock_command()
        .args(["--stats", "snapshot", "wait:1", "rewind"])
        .output()?;
    let report = String::from_utf8(output.stdout)?;
    let stats = String::from_utf8(output.stderr)?;
    assert!(output.status.success(), "{report}\n{stats}");
    assert!(report.contains("DSP=firmware"), "{report}");
    assert_eq!(report.matches("DSP block 0").count(), 3, "{report}");
    assert!(
        report.lines().any(|line| line.ends_with("DSP block 20")),
        "{report}"
    );
    assert!(stats.contains(startup), "{stats}");

    let output = fixture
        .command()
        .args([
            "--firmware-dsp",
            "--stats",
            "snapshot",
            "select:101",
            "rewind",
        ])
        .output()?;
    let report = String::from_utf8(output.stdout)?;
    let stats = String::from_utf8(output.stderr)?;
    assert_eq!(output.status.code(), Some(2), "{report}\n{stats}");
    assert!(report.contains("0002  Item 101"), "{report}");
    assert_eq!(report.lines().last(), Some("1 of 4 frames differ"));
    assert_eq!(stats.matches(startup).count(), 2, "{stats}");
    assert_eq!(
        stats.matches("DSP startup (firmware)").count(),
        2,
        "{stats}"
    );
    assert_eq!(stats.matches("DSP block 0").count(), 2, "{stats}");
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn replay_scan_rewinds_both_receivers() -> Result<(), Box<dyn std::error::Error>> {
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
fn replay_diagnostics_identify_first_divergence() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("assertions")?;
    let commands = fixture.root.join("actions.txt");
    fs::write(&commands, "expect:view:Home\nselect:101\nexpect:menu:101\n")?;
    let accepted = fixture.command().arg("--replay").arg(&commands).output()?;
    assert_eq!(accepted.status.code(), Some(2));
    let item = fixture
        .stock_command()
        .arg("--replay")
        .arg(&commands)
        .output()?;
    check(item.status.success(), "could not establish stock LCD")?;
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
fn shared_environment_scripts() -> Result<(), Box<dyn std::error::Error>> {
    let stock = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    for script in ["receivers.txt", "dstar-receivers.txt"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
        let _ = command.arg(&stock);
        if let Some(boot) = env::var_os("THD75_BOOT") {
            let _ = command.arg("--boot").arg(boot);
        }
        let output = command
            .arg("--reply")
            .arg("--receivers")
            .arg(Path::new("../scenarios").join(script))
            .output()?;
        check(
            output.status.success(),
            format!("{script}: {}", String::from_utf8_lossy(&output.stderr)),
        )?;
        let results = String::from_utf8(output.stdout)?;
        check(
            results.contains("Ridge  ") && results.contains("Valley  "),
            "missing receiver",
        )?;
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
fn dsp_changes_are_visible_even_with_identical_screens() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("dsp-compare")?;
    let name = "DATA_00E0_0x00E00000.bin";
    let mut dsp = fs::read(fixture.stock.join(name))?;
    let selector = dsp.get_mut(0x98981).context("INT9 event")?;
    check(*selector == 67, "unexpected stock selector")?;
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
        .args(["--reply", "dsp-info", "--diff-dir"])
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
        "7 DSP task handoffs",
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

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_handshake_compares_both_directions_without_changing_the_screen()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("handshake")?;
    let name = "DATA_00E0_0x00E00000.bin";
    let mut dsp = fs::read(fixture.stock.join(name))?;
    // MVK.L2 1,B5 changes the status in the first message. The AMBE
    // result masks this difference in event 9 on both guests.
    *dsp.get_mut(0x423a7).context("startup status")? = 0x26;
    fs::write(fixture.root.join(name), dsp)?;
    let out = fixture.root.join("report");
    let result = fixture
        .command()
        .args(["dsp-handshake", "--diff-dir"])
        .arg(&out)
        .output()?;
    let trace = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(2), "{trace}");
    for anchor in [
        "IRQ 30 delivered and acknowledged three times",
        "12 of 12 ARM commands via IRQ 29",
        "final value 15",
        "event 9 result 127",
        "Home tick 110",
    ] {
        assert_eq!(
            trace.matches(anchor).count(),
            2,
            "missing {anchor} in {trace}"
        );
    }
    let html = fs::read_to_string(out.join("index.html"))?;
    for anchor in ["DSP handshake", "read status 0x00", "read status 0x01"] {
        assert!(html.contains(anchor), "missing {anchor}");
    }
    assert!(!html.contains("0001-mask.png"), "unexpected LCD change");
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_source_selected_by_arm_changes_tagged_and_impulse_outputs()
-> Result<(), Box<dyn std::error::Error>> {
    // Tasks 15 and 16 both copy the first byte of the selected table
    // row to 0x80000421. Leave the DSP image and menu labels untouched.
    let fixture = Fixture::edit("arm-source", 0x0019_1848, &[1], &[6])?;
    let out = fixture.root.join("report");
    let result = fixture
        .command()
        .args(["dsp-handshake", "dsp-stream", "dsp-receive", "--diff-dir"])
        .arg(&out)
        .output()?;
    let trace = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(2), "{trace}");
    for anchor in ["12 of 12 ARM commands via IRQ 29", "Home tick 110"] {
        assert_eq!(
            trace.matches(anchor).count(),
            2,
            "missing {anchor} in {trace}"
        );
    }
    let report = std::str::from_utf8(&result.stdout)?;
    assert_eq!(
        report.lines().last(),
        Some("3 of 4 frames differ"),
        "{report}"
    );
    let html = fs::read_to_string(out.join("index.html"))?;
    for label in [
        "DSP handshake",
        "DSP stream",
        "DSP receive",
        "ARM paused at Home, DSP source 1,",
        "ARM paused at Home, DSP source 6,",
        "DSP receive with fresh settings, source 1",
        "DSP receive with fresh settings, source 6",
    ] {
        assert!(html.contains(label), "missing {label}");
    }
    // The receive diagnostic reports both its control and Monitor runs.
    for (phase, stock, edited, words, runs) in [
        ("Post-Home", 0, 240, 1152, 1),
        ("Follow-up", 0, 224, 1152, 1),
        ("Tagged", 0, 696, 2976, 2),
        ("Impulse", 558, 0, 3072, 1),
        ("Reopened", 558, 0, 3072, 1),
    ] {
        for (side, count) in [("Stock   ", stock), ("Edited  ", edited)] {
            let line = format!("{phase} TX  {count} nonzero of {words} words");
            assert_eq!(
                trace.matches(&line).count(),
                runs,
                "missing {line} in {trace}"
            );
            assert_eq!(
                html.matches(&format!("{side}{line}")).count(),
                runs,
                "missing {side}{line}"
            );
        }
    }
    assert!(html.contains(
        "Edited  Changed serial TX words by column  [0, 0, 0, 0]  first difference none"
    ));
    assert!(!html.contains("-mask.png"), "unexpected LCD change");
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_receive_reports_monitor_without_advancing_the_running_radio()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("dsp-receive")?;
    let direct = fixture.stock_command().arg("dsp-receive").output()?;
    let trace = std::str::from_utf8(&direct.stderr)?;
    assert!(direct.status.success(), "{trace}");
    for anchor in [
        "DSP receive",
        "Monitor opened band A's mix gate at tick 110",
        "ARM command 0x8108 acknowledged via IRQ 29",
        "Tagged TX  0 nonzero of 2976 words",
        "+21 B and +23 A status acknowledged by ARM task 15 via IRQ 30",
        "Synthetic 144 MHz carrier at level 128, ARM levels A 0x00018000, B 0x0000007f",
        "ARM commands 13..29 acknowledged via IRQ 29, DSP counter 64",
        "DSP frames +33..+49, zero input, 0 nonzero of 1632 TX words",
        "ARM acknowledges A then B at +64/+65 and +89/+90 via IRQ 30",
        "Retune TX  0 nonzero of 3936 words",
        "+91 Synthetic impulse on column 0, sample index 7, word 0x20000000",
        "Band A receive gate open, 17 nonzero of 24 Q15 samples",
        "Every third sample starting at index 2  [0, 0, 30, -32, -84, 338, -628, -1977]",
        "Six-tap receive FIR  [0, 0, 1, 3, 0, -3, 1, -101]",
        "Odd samples into the five-section filter  [0, 3, -3, -101]",
        "Zero-input TX  0 nonzero of 3072 words",
        "Impulse TX  558 nonzero of 3072 words",
        "79a3f41071c60b10d40788e7432eea2a3da5c6b593e8754a3ed28398641dad64",
        "Changed serial TX words by column  [558, 0, 0, 0]  first difference +99 row 16 column 0",
        "ARM carrier removed, 0x8108 sequence 30 at ADC 8, level A 0x0000007f at ADC 9, IRQ 29 at +91",
        "ARM carrier restored, 0x8108 sequence 31 at ADC 4, level A 0x00018000 at ADC 5, IRQ 29 at +92",
        "Closed TX  0 nonzero of 3072 words",
        "Closed vs original impulse  558 changed words",
        "Reopened TX  558 nonzero of 3072 words",
        "Reopened vs original impulse  0 changed words",
    ] {
        assert!(trace.contains(anchor), "missing {anchor} in {trace}");
    }
    let mut frames = std::str::from_utf8(&direct.stdout)?.lines().skip(1);
    let before = frames.next().context("missing initial screen")?;
    assert_eq!(
        frames.next(),
        Some(before),
        "Monitor changed the live screen"
    );
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_receive_detects_a_changed_centre_tap_without_an_lcd_change()
-> Result<(), Box<dyn std::error::Error>> {
    // This impulse reaches the centre tap at sample 23. Reducing the
    // coefficient by 4096 changes the final sample at both filter
    // outputs. Keep the entire ARM image unchanged.
    let fixture = Fixture::section_edit(
        "receive-tap",
        "DATA_00E0_0x00E00000.bin",
        0x3d1f9,
        &[0x1e],
        &[0x0e],
    )?;
    let out = fixture.root.join("report");
    let result = fixture
        .command()
        .args(["dsp-receive", "--diff-dir"])
        .arg(&out)
        .output()?;
    let trace = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(2), "{trace}");
    assert_eq!(trace.matches("17 nonzero of 24 Q15 samples").count(), 2);
    assert_eq!(
        trace.matches("Tagged TX  0 nonzero of 2976 words").count(),
        4
    );
    let html = fs::read_to_string(out.join("index.html"))?;
    assert_eq!(
        trace
            .matches("Reopened vs original impulse  0 changed words")
            .count(),
        2,
        "{trace}"
    );
    for (side, last, second, changed, first) in [
        ("Stock   ", -1977, -101, 558, "+99 row 16"),
        ("Edited  ", -953, -63, 566, "+98 row 22"),
    ] {
        for line in [
            format!(
                "Every third sample starting at index 2  [0, 0, 30, -32, -84, 338, -628, {last}]"
            ),
            format!("Six-tap receive FIR  [0, 0, 1, 3, 0, -3, 1, {second}]"),
            format!("Closed vs original impulse  {changed} changed words"),
            format!(
                "Changed serial TX words by column  [{changed}, 0, 0, 0]  first difference {first} column 0"
            ),
        ] {
            assert_eq!(trace.matches(&line).count(), 1, "{trace}");
            assert!(
                html.contains(&format!("{side}{line}")),
                "missing {side}{line}"
            );
        }
    }
    assert!(!html.contains("-mask.png"), "unexpected LCD change");
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_continuous_and_step_plan_agree_on_both_builds() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::section_edit(
        "continuous-tap",
        "DATA_00E0_0x00E00000.bin",
        0x3d1f9,
        &[0x1e],
        &[0x0e],
    )?;
    let out = fixture.root.join("report");
    let result = fixture
        .command()
        .args([
            "dsp-continuous",
            "dsp-run:off=60,off-hit=30,on=58,hit=32",
            "--diff-dir",
        ])
        .arg(&out)
        .output()?;
    let trace = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(2), "{trace}");
    let frames = std::str::from_utf8(&result.stdout)?;
    assert_eq!(frames.lines().last(), Some("2 of 3 frames differ"));
    let html = fs::read_to_string(out.join("index.html"))?;
    for label in ["DSP continuous", "DSP run"] {
        assert!(frames.contains(label) && html.contains(label), "{frames}");
    }
    for event in [
        "command 30 at +170",
        "squelch closed at +180",
        "command 31 at +220",
        "squelch open at +230",
        "Already queued in both DMA banks  48 nonzero words",
        "ARM ticks 110 through 119",
    ] {
        assert_eq!(trace.matches(event).count(), 2, "{trace}");
    }
    for (side, count, digest) in [
        (
            "Stock   ",
            1113,
            "3d641507b8026b1a6df3ea3e388adfcbc815d715dda22ef0a261fef059a0ce58",
        ),
        (
            "Edited  ",
            1119,
            "e611a8e66170cc11f0b1ba947695a434d524b2ed8442015d2d10459388faab06",
        ),
    ] {
        let words = format!("{count} nonzero of 17280 words  SHA-256 {digest}");
        assert_eq!(trace.matches(&words).count(), 2, "{trace}");
        for action in ["Continuous TX  ", "All 180 blocks  TX "] {
            let line = format!("{side}{action}{words}");
            assert!(html.contains(&line), "missing {line}");
        }
    }
    assert!(!html.contains("-mask.png"), "unexpected LCD change");
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_stream_compares_startup_and_follow_up_frames() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("dsp-stream")?;
    let direct = fixture.stock_command().arg("dsp-stream").output()?;
    let trace = std::str::from_utf8(&direct.stderr)?;
    assert!(
        direct.status.success() && trace.contains("DSP stream"),
        "{trace}"
    );
    let mut frames = std::str::from_utf8(&direct.stdout)?.lines().skip(1);
    let before = frames.next().context("missing initial screen")?;
    assert_eq!(frames.next(), Some(before), "stream changed the screen");

    let name = "DATA_00E0_0x00E00000.bin";
    let mut dsp = fs::read(fixture.stock.join(name))?;
    // Change the initial countdown from six frames to three in MVK.L1 ...,A7.
    let count = dsp.get_mut(0x149fb).context("startup countdown")?;
    check(*count == 0xc7, "unexpected stock countdown")?;
    *count = 0x67;
    fs::write(fixture.root.join(name), dsp)?;
    let out = fixture.root.join("report");
    let result = fixture
        .command()
        .args(["dsp-stream", "--diff-dir"])
        .arg(&out)
        .output()?;
    let trace = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(2), "{trace}");
    for anchor in [
        "12 follow-up frames",
        "returned to IDLE",
        "Loopback TX  224 nonzero of 1152 words",
        "first nonzero frame +03",
    ] {
        assert_eq!(
            trace.matches(anchor).count(),
            2,
            "missing {anchor} in {trace}"
        );
    }
    let html = fs::read_to_string(out.join("index.html"))?;
    for anchor in ["DSP stream", "6 startup frames", "3 startup frames"] {
        assert!(html.contains(anchor), "missing {anchor}");
    }
    assert!(!html.contains("0001-mask.png"), "unexpected LCD change");
    Ok(())
}
