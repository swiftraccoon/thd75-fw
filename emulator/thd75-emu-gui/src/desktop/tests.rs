// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::*;

fn check(condition: bool, message: impl Into<String>) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

#[test]
fn name_is_one_directory() -> Result<(), Box<dyn std::error::Error>> {
    for name in ["..", "/tmp", "a/b", "~/.local", "foo\\bar", "", "."] {
        check(named_profile(name).is_err(), format!("invalid name {name}"))?;
    }
    Ok(())
}

#[test]
fn restore_preview_shows_dr_slots_without_arming_restore() -> Result<(), Box<dyn std::error::Error>>
{
    let mut bytes = vec![0xff; Radio::CONFIG_SIZE];
    let header = b"TH-D75\xff\xffV1.03\xff\xff\xffTH-D75";
    bytes
        .get_mut(..header.len())
        .context("header")?
        .copy_from_slice(header);
    bytes.get_mut(0x11c0..0x11d0).context("message")?.fill(0);
    for (pos, call) in [(0x790, b"N0LAB  B"), (0x7c0, b"N0LAB  C")] {
        let entry = bytes.get_mut(pos..pos + 48).context("DR selection")?;
        entry
            .get_mut(..4)
            .context("frequency")?
            .copy_from_slice(&438_500_000_u32.to_le_bytes());
        entry
            .get_mut(4..8)
            .context("offset")?
            .copy_from_slice(&5_000_000_u32.to_le_bytes());
        entry
            .get_mut(23..31)
            .context("callsign")?
            .copy_from_slice(call);
    }
    let dir = Directory::temporary()?;
    let path = dir.0.join("demo.d75");
    fs::write(&path, bytes)?;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    desktop
        .setup
        .as_mut()
        .context("missing setup")?
        .select(Field::Import, Some(path));
    click(&ctx, &mut desktop, "Preview and combine backups")?;
    for (slot, module) in [(1, "B"), (2, "C")] {
        let label =
            format!("DR selection {slot}    N0LAB  {module} · 438500000 Hz · offset 5000000 Hz");
        let _position = locate(&ctx, &mut desktop, &label)?;
    }
    assert!(
        !desktop.setup.context("missing setup")?.replace,
        "preview armed a restore"
    );
    Ok(())
}

#[test]
fn no_arguments_opens_setup_without_a_worker() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    ctx.run_ui(egui::RawInput::default(), |ui| desktop.draw(ui))
        .drop_without_applying_deltas();
    assert!(desktop.app.is_none());
    let mut setup = desktop.setup.context("missing setup")?;
    setup.draft.directory = env::current_dir()?;
    setup.draft.import = Some(PathBuf::from("Cargo.toml"));
    assert!(setup.source().is_err(), "restore without confirmation");
    setup.replace = true;
    assert!(setup.source()?.profile.is_none());
    Ok(())
}

#[test]
fn firmware_dsp_defaults_to_automatic_ticks_and_respects_manual_pause()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory = env::current_dir()?;
    assert_eq!(setup.draft.dsp, DspMode::Firmware);
    assert!(!setup.draft.paused, "unexpected default pause");
    click(&ctx, &mut desktop, "Edited firmware, boot and timing")?;
    click(&ctx, &mut desktop, "DSP reply")?;
    assert_eq!(
        desktop
            .setup
            .as_ref()
            .context("missing setup")?
            .source()?
            .dsp,
        DspMode::Reply
    );
    click(&ctx, &mut desktop, "Pause automatic ticks")?;
    click(&ctx, &mut desktop, "DSP firmware")?;
    let source = desktop.setup.as_ref().context("missing setup")?.source()?;
    assert_eq!(source.dsp, DspMode::Firmware);
    assert!(source.paused, "firmware session started in real time");
    click(&ctx, &mut desktop, "Pause automatic ticks")?;
    let source = desktop.setup.as_ref().context("missing setup")?.source()?;
    assert!(!source.paused, "manual timing selection was ignored");
    Ok(())
}

pub(super) struct Directory(pub(super) PathBuf);

impl Directory {
    pub(super) fn temporary() -> Result<Self> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let path = env::temp_dir().join(format!("thd75-gui-{}-{stamp}-{id}", std::process::id()));
        #[cfg(unix)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let _ = builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn draw(ctx: &Context, desktop: &mut Desktop, events: Vec<egui::Event>) -> egui::FullOutput {
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                crate::panel::DEFAULT_SIZE,
            )),
            events,
            ..Default::default()
        },
        |ui| desktop.draw(ui),
    )
}

// Use actual layout and hit testing, including on the setup screen.
fn locate(ctx: &Context, desktop: &mut Desktop, button: &str) -> Result<egui::Pos2> {
    let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, crate::panel::DEFAULT_SIZE);
    // The modal uses the preceding frame's measured size to center itself.
    if desktop.app.as_ref().is_some_and(|app| app.tools.open) {
        draw(ctx, desktop, Vec::new()).drop_without_applying_deltas();
    }
    let output = draw(ctx, desktop, Vec::new());
    let center = output.shapes.iter().find_map(|shape| {
        if let egui::Shape::Text(text) = &shape.shape
            && text.galley.text() == button
        {
            Some(text.visual_bounding_rect().center())
        } else {
            None
        }
    });
    output.drop_without_applying_deltas();
    let pos = center.with_context(|| format!("missing {button}"))?;
    ensure!(bounds.contains(pos), "{button} outside the window");
    Ok(pos)
}

fn click(ctx: &Context, desktop: &mut Desktop, button: &str) -> Result<()> {
    drop(click_commands(ctx, desktop, button)?);
    Ok(())
}

fn click_commands(
    ctx: &Context,
    desktop: &mut Desktop,
    button: &str,
) -> Result<Vec<egui::OutputCommand>> {
    let pos = locate(ctx, desktop, button)?;
    let mut commands = Vec::new();
    for pressed in [true, false] {
        let mut output = draw(
            ctx,
            desktop,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        commands.append(&mut output.platform_output.commands);
        output.drop_without_applying_deltas();
    }
    Ok(commands)
}

// The headless context returns clipboard requests without modifying the
// user's clipboard. It also renders several frames before every click.
fn dsp_text(ctx: &Context, desktop: &mut Desktop, button: &str) -> Result<String> {
    let before = desktop.app.as_ref().context("no radio")?.activity;
    click(ctx, desktop, button)?;
    receive(ctx, desktop, None)?;
    let commands = click_commands(ctx, desktop, "Copy report")?;
    let app = desktop.app.as_ref().context("no report")?;
    ensure!(
        app.request == crate::Pending::None,
        "unexpected worker request"
    );
    assert_eq!(before, app.activity);
    commands
        .into_iter()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .context("no report copied")
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dsp_report_follows_the_loaded_build_until_refresh() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Directory::temporary()?;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.patched = Some(dir.0.clone());
    setup.draft.paused = true;
    setup.draft.dsp = DspMode::Timeout;
    let name = "DATA_00E0_0x00E00000.bin";
    let mut bytes = fs::read(setup.draft.directory.join(name))?;
    let mut write = |tag| -> Result<(), Box<dyn std::error::Error>> {
        *bytes.get_mut(0x5_fff0).context("tag")? = tag;
        fs::write(dir.0.join(name), &bytes)?;
        Ok(())
    };
    write(b'X')?;
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Execution")?;
    let report = dsp_text(&ctx, &mut desktop, "DSP startup report")?;
    check(report.contains("DATA_00E0  Xp1.01.00R00"), &report)?;
    check(
        report.contains("7 DSP task handoffs")
            && report.contains("0x80008d10")
            && report.contains("20 GPIO serial words")
            && report.contains("576 words drained")
            && report.contains("four audio calls returned")
            && report.contains("audio notification node=0x118392c0")
            && report.contains("task 6 restored via IRP")
            && report.contains("6 supplied EDMA completions")
            && report.contains("matches modeled ARM startup packet")
            && report.contains("0x80005b20  group=0x00  command=0x90  length=1"),
        &report,
    )?;
    write(b'Y')?;
    assert_eq!(dsp_text(&ctx, &mut desktop, "Refresh report")?, report);
    click(&ctx, &mut desktop, "Back to execution")?;
    let handshake = dsp_text(&ctx, &mut desktop, "DSP handshake")?;
    check(
        handshake.contains("IRQ 30 delivered and acknowledged three times")
            && handshake.contains("12 of 12 ARM commands via IRQ 29")
            && handshake.contains("Paired DMA through Home  20 frames")
            && handshake.contains("Post-Home TX  0 nonzero of 1152 words")
            && handshake.contains("event 9 result 127"),
        &handshake,
    )?;
    click(&ctx, &mut desktop, "Back to execution")?;
    let stream = dsp_text(&ctx, &mut desktop, "DSP stream")?;
    for anchor in [
        "6 startup frames",
        "12 follow-up frames",
        "Loopback TX  224 nonzero of 1152 words",
        "first nonzero frame +03",
        "returned to IDLE",
    ] {
        check(
            stream.contains(anchor),
            format!("missing {anchor} in {stream}"),
        )?;
    }
    assert_eq!(dsp_text(&ctx, &mut desktop, "Refresh report")?, stream);
    click(&ctx, &mut desktop, "Back to execution")?;
    let receive_report = dsp_text(&ctx, &mut desktop, "DSP receive")?;
    check(
        receive_report.starts_with("DSP receive")
            && receive_report.contains("ARM command 0x8108 acknowledged via IRQ 29")
            && receive_report.contains("17 nonzero of 24 Q15 samples")
            && receive_report.contains("[0, 0, 30, -32, -84, 338, -628, -1977]")
            && receive_report.contains("Six-tap receive FIR  [0, 0, 1, 3, 0, -3, 1, -101]")
            && receive_report.contains("Impulse TX  558 nonzero of 3072 words")
            && receive_report.contains("first difference +99 row 16 column 0")
            && receive_report.contains("Closed TX  0 nonzero of 3072 words")
            && receive_report.contains("Reopened vs original impulse  0 changed words"),
        &receive_report,
    )?;
    click(&ctx, &mut desktop, "Back to execution")?;
    let continuous = dsp_text(&ctx, &mut desktop, "DSP continuous")?;
    check(
        continuous.starts_with("Continuous DSP receive") && continuous.contains("Continuous TX  "),
        &continuous,
    )?;
    click(&ctx, &mut desktop, "Back to execution")?;
    click(&ctx, &mut desktop, "Reload edits")?;
    receive(&ctx, &mut desktop, None)?;
    let changed = dsp_text(&ctx, &mut desktop, "DSP startup report")?;
    check(changed.contains("DATA_00E0  Yp1.01.00R00"), &changed)?;
    click(&ctx, &mut desktop, "Done")?;
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Execution")?;
    let _reload = locate(&ctx, &mut desktop, "Reload edits")?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn firmware_dsp_tools_run_on_the_ordinary_guest() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let (mut source, _) = crate::parse(["stock", "--paused"].into_iter().map(Into::into))?;
    source.directory = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    source.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut desktop = Desktop::new(Some(source), &ctx)?;
    receive(&ctx, &mut desktop, None)?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert!(app.pace.paused, "unexpected automatic ticks");
    assert_eq!(app.dsp_blocks, Some(0));
    let initial = app.activity;
    assert_eq!(initial.dsp_sent, 12);
    assert_eq!(initial.dsp_replies, 3);
    assert_eq!(initial.dsp_timeouts, 0);
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Use frequency")?;
    click(&ctx, &mut desktop, "Set signal")?;
    receive(&ctx, &mut desktop, None)?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert!(app.dsp_blocks.is_some_and(|n| n > 0), "no live DSP blocks");
    assert!(
        app.activity.ticks > initial.ticks,
        "signal did not advance firmware"
    );
    click(&ctx, &mut desktop, "Audio")?;
    let _control = locate(&ctx, &mut desktop, "Enable speaker")?;
    for label in ["DCS 023", "FM + 88.5", "FM 1100", "Listen for 2 s"] {
        let _control = locate(&ctx, &mut desktop, label)?;
    }
    click(&ctx, &mut desktop, "WAV…")?;
    click(&ctx, &mut desktop, "Cancel")?;
    click(&ctx, &mut desktop, "FM 700")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Remove")?;
    receive(&ctx, &mut desktop, None)?;
    assert!(
        locate(&ctx, &mut desktop, "Remove").is_err(),
        "clip still present"
    );
    click(&ctx, &mut desktop, "Add carrier")?;
    receive(&ctx, &mut desktop, None)?;
    for label in ["AM 700", "LSB 1200", "USB 1200", "CW pitch"] {
        let _control = locate(&ctx, &mut desktop, label)?;
    }
    click(&ctx, &mut desktop, "CW +200")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Remove")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Lab")?;
    receive(&ctx, &mut desktop, None)?;
    for label in ["Advance", "Queue", "Set VBAT", "Send fix"] {
        let _control = locate(&ctx, &mut desktop, label)?;
    }
    for label in ["Send status", "CTCSS", "DCS", "More reports"] {
        assert!(
            locate(&ctx, &mut desktop, label).is_err(),
            "unexpected {label}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dsp_receiver_controls_step_only_the_temporary_guest() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.paused = true;
    setup.draft.dsp = DspMode::Timeout;
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    let initial = desktop.app.as_ref().context("no radio")?.activity;
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Lab")?;
    let _status = locate(&ctx, &mut desktop, "DSP startup timed out without a reply.")?;
    click(&ctx, &mut desktop, "Execution")?;
    let start = "Ready at +90    ARM tick 110    Carrier level 128";
    let mut step = |button, expected: &str| -> Result<(), Box<dyn std::error::Error>> {
        click(&ctx, &mut desktop, button)?;
        receive(&ctx, &mut desktop, None)?;
        assert_eq!(desktop.app.as_ref().context("no radio")?.activity, initial);
        let _label = locate(&ctx, &mut desktop, expected)?;
        if expected.starts_with("Block +172 ") {
            // The command arrived inside a ten-block step. Its row must
            // still show all 24 buffered words and the prior squelch.
            let frame = draw(&ctx, &mut desktop, Vec::new());
            assert!(
                frame.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text)
                    if text.galley.text().split_whitespace().eq([
                        "+170", "114", "off", "zero", "closed", "open", "24", "30",
                    ]))
                }),
                "lost TX or IRQ 29 at the closing edge"
            );
            frame.drop_without_applying_deltas();
        }
        Ok(())
    };
    step("Start DSP receiver", start)?;
    step("Drop carrier", "Restore carrier")?;
    for block in [101, 111, 121, 131, 141, 151] {
        let tick = 110 + (block - 90) / 20;
        step(
            "Step 10 blocks",
            &format!("Block +{block}    ARM tick {tick}    Carrier off"),
        )?;
    }
    step(
        "Inject impulse",
        "Block +152    ARM tick 113    Carrier off",
    )?;
    step(
        "Step 10 blocks",
        "Block +162    ARM tick 113    Carrier off",
    )?;
    step(
        "Step 10 blocks",
        "Block +172    ARM tick 114    Carrier off",
    )?;
    step("Step 1 block", "Block +173    ARM tick 114    Carrier off")?;
    step("Restore carrier", "Drop carrier")?;
    for block in [184, 194, 204, 214, 224, 234] {
        let tick = 110 + (block - 90) / 20;
        step(
            "Step 10 blocks",
            &format!("Block +{block}    ARM tick {tick}    Carrier level 128"),
        )?;
    }
    step("Reset receiver", start)?;
    step("Back to execution", "Start DSP receiver")?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dsp_report_keeps_stock_visible_when_edited_tag_is_invalid()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = Directory::temporary()?;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.patched = Some(dir.0.clone());
    setup.draft.compare = true;
    setup.draft.dsp = DspMode::Reply;
    let name = "DATA_00E0_0x00E00000.bin";
    let mut bytes = fs::read(setup.draft.directory.join(name))?;
    *bytes.get_mut(0x5_fff0).context("tag")? = 0;
    fs::write(dir.0.join(name), bytes)?;
    click(&ctx, &mut desktop, "Compare builds")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Execution")?;
    let report = dsp_text(&ctx, &mut desktop, "DSP startup report")?;
    let (stock, edited) = report
        .split_once("\n\nEdited\n")
        .context("no edited report")?;
    check(
        stock.starts_with("Stock\n") && stock.contains("Dp1.01.00R00"),
        stock,
    )?;
    check(edited.contains("invalid DSP tag"), edited)?;
    click(&ctx, &mut desktop, "Back to execution")?;
    click(&ctx, &mut desktop, "Save snapshot")?;
    receive(&ctx, &mut desktop, None)?;
    let _rewind = locate(&ctx, &mut desktop, "Rewind")?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn tools_scan_rewind_and_menu_search() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.paused = true;
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Profiles")?;
    let _field = locate(&ctx, &mut desktop, "New radio name")?;
    let _copy = locate(&ctx, &mut desktop, "Save a copy")?;
    click(&ctx, &mut desktop, "Signals")?;
    let _band = locate(&ctx, &mut desktop, "B   430.000000 MHz")?;
    for button in ["Set signal", "Start scan"] {
        click(&ctx, &mut desktop, button)?;
        receive(&ctx, &mut desktop, None).with_context(|| format!("after {button}"))?;
    }
    click(&ctx, &mut desktop, "Done")?;
    receive(&ctx, &mut desktop, Some(egui::Key::Space))?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert_eq!(app.keys.modes, [1, 0]);
    let ticks = app.activity.ticks;
    click(&ctx, &mut desktop, "Tools")?;
    let _band = locate(&ctx, &mut desktop, "A   144.075000 MHz")?;
    let _level = locate(&ctx, &mut desktop, "Level 128     Squelch OPEN")?;
    click(&ctx, &mut desktop, "Execution")?;
    click(&ctx, &mut desktop, "Save snapshot")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Signals")?;
    click(&ctx, &mut desktop, "Clear all")?;
    receive(&ctx, &mut desktop, None)?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert!(
        app.activity.ticks > ticks,
        "carrier removal never reached the guest"
    );
    click(&ctx, &mut desktop, "Execution")?;
    click(&ctx, &mut desktop, "Rewind")?;
    receive(&ctx, &mut desktop, None)?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert_eq!(app.activity.ticks, ticks);
    click(&ctx, &mut desktop, "Signals")?;
    let _level = locate(&ctx, &mut desktop, "Level 128     Squelch OPEN")?;
    click(&ctx, &mut desktop, "Stop scan")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Menus")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Find a number, group or title")?;
    // Resume starts below the visible rows. Only a working filter brings it into view.
    draw(&ctx, &mut desktop, vec![egui::Event::Text("resume".into())])
        .drop_without_applying_deltas();
    click(&ctx, &mut desktop, "130    TX/RX   /   Scan   /   Resume")?;
    receive(&ctx, &mut desktop, None)?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert!(!app.tools.open, "menu selection did not close Tools");
    let screen = app.screen.as_ref().context("missing LCD")?;
    assert_eq!(screen.state, thd75_emu::View::Item);
    assert_eq!(screen.code.as_deref(), Some("130"));
    Ok(())
}

fn receive(ctx: &Context, desktop: &mut Desktop, key: Option<egui::Key>) -> Result<()> {
    let app = desktop.app.as_mut().context("no active radio")?;
    let frame = crate::check_input(app, ctx, key)?;
    app.accept(ctx, frame)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn launch_idle_power_backup_and_restore() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Directory::temporary()?;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    std::thread::sleep(std::time::Duration::from_millis(60));
    ctx.run_ui(egui::RawInput::default(), |ui| desktop.draw(ui))
        .drop_without_applying_deltas();
    receive(&ctx, &mut desktop, None)?;
    let app = desktop.app.as_mut().context("lost active radio")?;
    assert!(app.activity.ticks > 110, "guest stayed idle");
    assert_eq!(app.source.dsp, DspMode::Firmware);
    assert!(
        app.dsp_blocks.is_some_and(|blocks| blocks >= 50),
        "no automatic DSP frames"
    );
    app.dispatch(&ctx, crate::Command::Pause)?;
    receive(&ctx, &mut desktop, Some(egui::Key::PageUp))?;
    receive(&ctx, &mut desktop, Some(egui::Key::F6))?;
    click(&ctx, &mut desktop, "Setup")?;
    desktop
        .setup
        .as_mut()
        .context("missing output setup")?
        .select(Field::Output, Some(dir.0.clone()));
    click(&ctx, &mut desktop, "Apply folder and resume")?;
    click(&ctx, &mut desktop, "Back up")?;
    receive(&ctx, &mut desktop, None)?;
    let file = dir.0.join("thd75-0001.d75");
    let bytes = fs::read(&file)?;
    assert_eq!(bytes.len(), Radio::CONFIG_SIZE);
    assert_eq!(
        bytes.get(0x400..0x404),
        Some(144_012_500_u32.to_le_bytes().as_slice())
    );
    click(&ctx, &mut desktop, "Setup")?;
    click(&ctx, &mut desktop, "Resume current radio")?;
    assert!(desktop.setup.is_none(), "setup did not close");
    click(&ctx, &mut desktop, "Setup")?;
    let setup = desktop.setup.as_mut().context("missing setup on return")?;
    setup.storage = Storage::Directory;
    setup.draft.profile = Some(dir.0.join("restored"));
    setup.select(Field::Import, Some(file));
    setup.replace = true;
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    let restored = desktop.app.as_ref().context("restore failed")?;
    assert!(restored.source.import.is_none(), "restore was left armed");
    assert_eq!(restored.dsp_blocks, Some(0));
    assert!(restored.pace.paused, "lost pause setting");
    assert!(
        dir.0.join("restored/radio.profile").is_file(),
        "missing profile"
    );
    click(&ctx, &mut desktop, "Back up")?;
    receive(&ctx, &mut desktop, None)?;
    let restored = fs::read(dir.0.join("thd75-0002.d75"))?;
    assert_eq!(restored.get(0x400..0x404), bytes.get(0x400..0x404));
    Ok(())
}

#[test]
fn compare_does_not_import_or_commit_a_profile() -> Result<(), Box<dyn std::error::Error>> {
    let mut setup = Setup::new(None);
    setup.draft.directory = env::current_dir()?;
    setup.draft.catalog = Some(CatalogPatch::Orange);
    setup.draft.compare = true;
    setup.draft.import = Some("old.d75".into());
    setup.draft.capture = Some("out".into());
    setup.storage = Storage::Directory;
    setup.draft.profile = Some("saved".into());
    let source = setup.source()?;
    assert!(
        source.paused
            && source.profile.is_none()
            && source.import.is_none()
            && source.capture.is_none(),
        "comparison leaked persistent paths"
    );
    setup.select(Field::Patch, Some("edits".into()));
    assert_eq!(setup.draft.catalog, None);
    setup.select(Field::Patch, None);
    assert!(!setup.draft.compare, "stock cannot compare to itself");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn paired_lcd_and_rewind() -> Result<(), Box<dyn std::error::Error>> {
    use egui::Key;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.catalog = Some(CatalogPatch::Orange);
    setup.replace = true;
    click(&ctx, &mut desktop, "Compare with stock")?;
    assert!(
        desktop.setup.as_ref().is_some_and(|s| !s.replace),
        "old restore left armed"
    );
    click(&ctx, &mut desktop, "Compare builds")?;
    receive(&ctx, &mut desktop, None)?;
    let pixels = |d: &Desktop| -> Result<usize> {
        Ok(d.app
            .as_ref()
            .and_then(|app| app.comparison.as_ref())
            .context("missing reference LCD")?
            .pixels())
    };
    assert_eq!(pixels(&desktop)?, 0);
    for label in ["Tools", "Execution", "Save snapshot"] {
        click(&ctx, &mut desktop, label)?;
    }
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Done")?;
    for key in [Key::M, Key::Num9, Key::Num0, Key::Num6] {
        receive(&ctx, &mut desktop, Some(key))?;
    }
    assert_eq!(pixels(&desktop)?, 466);
    for label in ["Stock", "Edited", "Changes", "Both"] {
        click(&ctx, &mut desktop, label)?;
    }
    for key in [Key::ArrowDown, Key::Enter, Key::M] {
        receive(&ctx, &mut desktop, Some(key))?;
    }
    assert!(pixels(&desktop)? > 40_000, "expected orange home screen");
    for label in ["Tools", "Execution", "Rewind"] {
        click(&ctx, &mut desktop, label)?;
    }
    receive(&ctx, &mut desktop, None)?;
    assert_eq!(pixels(&desktop)?, 0);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn edit_channels_and_browse_card() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.paused = true;
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Memories")?;
    for label in ["Read channels", "Store current", "Lock out", "Recall"] {
        click(&ctx, &mut desktop, label)?;
        receive(&ctx, &mut desktop, None).with_context(|| format!("after {label}"))?;
    }
    let _include = locate(&ctx, &mut desktop, "Include in scan")?;
    for label in ["Clear…", "Cancel", "Clear…", "Confirm"] {
        click(&ctx, &mut desktop, label)?;
    }
    receive(&ctx, &mut desktop, None)?;
    let _count = locate(&ctx, &mut desktop, "0 programmed")?;
    click(&ctx, &mut desktop, "Program scan")?;
    let _vfo = locate(&ctx, &mut desktop, "Start VFO scan")?;
    click(&ctx, &mut desktop, "Group links")?;
    let _group = locate(&ctx, &mut desktop, "Start group scan")?;
    click(&ctx, &mut desktop, "SD card")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "KENWOOD/")?;
    receive(&ctx, &mut desktop, None)?;
    let _file = locate(&ctx, &mut desktop, "TH-D75/")?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn lab_and_power_on_text() -> Result<(), Box<dyn std::error::Error>> {
    use egui::Key;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.paused = true;
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Tools")?;
    for label in [
        "Lab", "Queue", "Advance", "Send fix", "Lose fix", "Set VBAT",
    ] {
        click(&ctx, &mut desktop, label)?;
        receive(&ctx, &mut desktop, None).with_context(|| format!("after {label}"))?;
    }
    let _status = locate(&ctx, &mut desktop, "AMBE 0x01 · bit 7 clear")?;
    click(&ctx, &mut desktop, "Done")?;
    for key in [Key::M, Key::Num9, Key::Num0, Key::Num3] {
        receive(&ctx, &mut desktop, Some(key))?;
    }
    click(&ctx, &mut desktop, "Tools")?;
    click(&ctx, &mut desktop, "Execution")?;
    click(&ctx, &mut desktop, "Save snapshot")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Menus")?;
    click(&ctx, &mut desktop, "HELLO !!")?;
    let modifiers = egui::Modifiers::COMMAND;
    draw(
        &ctx,
        &mut desktop,
        vec![
            egui::Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            },
            egui::Event::Text("Local".into()),
        ],
    )
    .drop_without_applying_deltas();
    click(&ctx, &mut desktop, "Apply draft")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Tools")?;
    let _draft = locate(&ctx, &mut desktop, "Local")?;
    click(&ctx, &mut desktop, "Execution")?;
    click(&ctx, &mut desktop, "Rewind")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Menus")?;
    let _restored = locate(&ctx, &mut desktop, "HELLO !!")?;
    click(&ctx, &mut desktop, "Done")?;
    receive(&ctx, &mut desktop, Some(Key::Escape))?;
    receive(&ctx, &mut desktop, Some(Key::Enter))?;
    click(&ctx, &mut desktop, "Tools")?;
    let _original = locate(&ctx, &mut desktop, "HELLO !!")?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn paired_pf1_exercises_the_front_key() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.catalog = Some(CatalogPatch::ScreenCapture);
    setup.draft.compare = true;
    click(&ctx, &mut desktop, "Compare builds")?;
    receive(&ctx, &mut desktop, None)?;
    for label in ["Tools", "Execution", "Prepare PF1 and restart"] {
        click(&ctx, &mut desktop, label)?;
    }
    // The worker is still handling a linked backup and restart. Drive the
    // modal directly so the test cannot race its completion notification.
    let app = desktop.app.as_mut().context("missing linked session")?;
    let mut input = egui::RawInput::default();
    input.events.push(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    ctx.run_ui(input, |ui| {
        assert!(app.draw_tools(ui).is_none(), "submitted a second action");
    })
    .drop_without_applying_deltas();
    assert!(app.tools.open, "closed Tools during a transfer");
    receive(&ctx, &mut desktop, None)?;
    let changed = |d: &Desktop| -> Result<bool> {
        Ok(d.app
            .as_ref()
            .and_then(|app| app.comparison.as_ref())
            .context("missing comparison")?
            .sd_changed())
    };
    assert!(!changed(&desktop)?, "preparation altered the virtual card");
    click(&ctx, &mut desktop, "Done")?;
    receive(&ctx, &mut desktop, Some(egui::Key::Num9))?;
    assert!(changed(&desktop)?, "front PF1 had no effect on SD");
    Ok(())
}

#[test]
fn project_cancel_keeps_the_previous_build() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.catalog = Some(CatalogPatch::Orange);
    click(&ctx, &mut desktop, "Customize")?;
    click(&ctx, &mut desktop, "Ocean")?;
    click(&ctx, &mut desktop, "PF screen capture")?;
    click(&ctx, &mut desktop, "Cancel")?;
    let setup = desktop.setup.as_ref().context("missing setup")?;
    assert!(setup.editor.is_none(), "editor did not close");
    assert!(setup.draft.project.is_none(), "applied a cancelled recipe");
    assert_eq!(setup.draft.catalog, Some(CatalogPatch::Orange));
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn compare_display_project() -> Result<(), Box<dyn std::error::Error>> {
    use egui::Key;
    use thd75_emu::Project;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.replace = true;
    click(&ctx, &mut desktop, "Customize")?;
    click(&ctx, &mut desktop, "Theme on black")?;
    click(&ctx, &mut desktop, "Preview icons")?;
    click(&ctx, &mut desktop, "Separate icon color")?;
    click(&ctx, &mut desktop, "Ocean")?;
    click(&ctx, &mut desktop, "PF screen capture")?;
    click(&ctx, &mut desktop, "Hide icons")?;
    click(&ctx, &mut desktop, "Read titles")?;
    click(&ctx, &mut desktop, "Search by code or name")?;
    draw(&ctx, &mut desktop, vec![egui::Event::Text("101".into())]).drop_without_applying_deltas();
    click(&ctx, &mut desktop, "Beat Shift")?;
    draw(&ctx, &mut desktop, vec![egui::Event::Text(" Test".into())])
        .drop_without_applying_deltas();
    let dir = Directory::temporary()?;
    let recipe = dir.0.join("ocean.toml");
    click(&ctx, &mut desktop, "Save as a new .toml file")?;
    draw(
        &ctx,
        &mut desktop,
        vec![egui::Event::Text(recipe.display().to_string())],
    )
    .drop_without_applying_deltas();
    click(&ctx, &mut desktop, "Save as")?;
    let saved = Project::read(&recipe)?;
    assert_eq!(saved.theme, Some([8, 194, 234]));
    assert_eq!(saved.icons, Some(Project::ORANGE));
    assert!(saved.capture, "missing capture patch");
    assert_eq!(saved.titles.len(), 1);
    click(&ctx, &mut desktop, "Apply to setup")?;
    let setup = desktop.setup.as_ref().context("missing setup")?;
    assert_eq!(setup.draft.project.as_ref(), Some(&saved));
    assert!(!setup.replace, "stale restore consent");
    click(&ctx, &mut desktop, "Compare with stock")?;
    click(&ctx, &mut desktop, "Compare builds")?;
    receive(&ctx, &mut desktop, None)?;
    for key in [Key::M, Key::Num1, Key::Num0, Key::Num1] {
        receive(&ctx, &mut desktop, Some(key))?;
    }
    let app = desktop.app.as_ref().context("missing radio")?;
    let result = app.comparison.as_ref().context("missing reference LCD")?;
    assert!(result.pixels() > 0, "changed title did not reach the LCD");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_checks_and_exports_without_overwriting() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Directory::temporary()?;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.paused = true;
    setup.select(Field::Output, Some(dir.0.clone()));
    click(&ctx, &mut desktop, "Record a replay")?;
    click(&ctx, &mut desktop, "Start radio")?;
    receive(&ctx, &mut desktop, None)?;
    receive(&ctx, &mut desktop, Some(egui::Key::M))?;
    for label in ["Tools", "Execution", "Add replay checks"] {
        click(&ctx, &mut desktop, label)?;
    }
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Done")?;
    receive(&ctx, &mut desktop, Some(egui::Key::M))?;
    for label in ["Tools", "Execution", "Save replay"] {
        click(&ctx, &mut desktop, label)?;
    }
    receive(&ctx, &mut desktop, None)?;
    let saved = fs::read_to_string(dir.0.join("thd75-0001.txt"))?;
    assert!(
        saved.contains("expect:view:Grid") && saved.contains("expect:view:Home"),
        "missing transition"
    );
    for check in ["expect:settings:", "expect:sd:", "expect:lcd:"] {
        assert_eq!(saved.matches(check).count(), 2);
    }
    click(&ctx, &mut desktop, "Save replay")?;
    receive(&ctx, &mut desktop, None)?;
    assert_eq!(saved, fs::read_to_string(dir.0.join("thd75-0002.txt"))?);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn receive_aprs_position_in_lab_and_open_station_list() -> Result<(), Box<dyn std::error::Error>> {
    use egui::Key;
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.paused = true;
    setup.draft.dsp = DspMode::Reply;
    click(&ctx, &mut desktop, "Start radio")?;
    for key in [None, Some(Key::X), Some(Key::Num5)] {
        receive(&ctx, &mut desktop, key)?;
    }
    let app = desktop.app.as_ref().context("missing radio")?;
    let before = app.activity;
    let home = app.screen.as_ref().context("missing Home")?.rgb.clone();
    click(&ctx, &mut desktop, "Tools")?;
    for button in ["Lab", "Receive position"] {
        click(&ctx, &mut desktop, button)?;
        receive(&ctx, &mut desktop, None).with_context(|| format!("after {button}"))?;
    }
    let _status = locate(&ctx, &mut desktop, "AMBE 0x80 · simulated")?;
    click(&ctx, &mut desktop, "Done")?;
    let app = desktop.app.as_ref().context("missing popup")?;
    assert_eq!(app.activity.dsp_replies, before.dsp_replies + 1);
    assert!(
        app.screen.as_ref().context("missing LCD")?.rgb != home,
        "no received position on the LCD"
    );
    receive(&ctx, &mut desktop, Some(Key::Num5))?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert!(
        app.screen.as_ref().context("missing LCD")?.rgb == home,
        "dismissing the position did not restore Home"
    );
    receive(&ctx, &mut desktop, Some(Key::Num5))?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert_eq!(
        app.screen.as_ref().context("missing station list")?.state,
        thd75_emu::View::Panel
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn playback_controls_and_manual_takeover() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    setup.draft.boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    setup.draft.guide = Some(crate::playback::Guide::demo("aprs")?);
    click(&ctx, &mut desktop, "Open guide")?;
    receive(&ctx, &mut desktop, None)?;
    for _ in 0..2 {
        click(&ctx, &mut desktop, "Step")?;
        receive(&ctx, &mut desktop, None)?;
    }
    click(&ctx, &mut desktop, "Back")?;
    receive(&ctx, &mut desktop, None)?;
    draw(&ctx, &mut desktop, Vec::new()).drop_without_applying_deltas();
    receive(&ctx, &mut desktop, None)?;
    let _hint = locate(&ctx, &mut desktop, "tap:5")?;
    click(&ctx, &mut desktop, "Play")?;
    receive(&ctx, &mut desktop, None)?;
    click(&ctx, &mut desktop, "Pause")?;
    click(&ctx, &mut desktop, "Take over")?;
    let app = desktop.app.as_ref().context("missing radio")?;
    assert!(
        app.source.guide.is_none() && app.pace.paused,
        "free play must be paused"
    );
    receive(&ctx, &mut desktop, Some(egui::Key::M))?;
    assert_eq!(
        desktop.app.and_then(|a| a.screen).map(|s| s.state),
        Some(thd75_emu::View::Grid)
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn project_studio_edits_previews_and_exports() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    let mut desktop = Desktop::new(None, &ctx)?;
    let setup = desktop.setup.as_mut().context("missing setup")?;
    setup.draft.directory =
        PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    for label in ["Customize", "Artwork", "Ocean drawing", "Run startup"] {
        click(&ctx, &mut desktop, label)?;
    }
    let started = std::time::Instant::now();
    while locate(&ctx, &mut desktop, "V1.03 startup LCD").is_err() {
        check(
            started.elapsed() < std::time::Duration::from_secs(90),
            "startup preview never appeared",
        )?;
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    for label in [
        "First menu tile",
        "Ocean drawing",
        "Small icon",
        "Ocean drawing",
        "Reset slot",
        "Font",
        "8 × 16",
        "12 × 24",
        "PF assignments",
        "PF screen capture",
        "Clear assignments",
    ] {
        click(&ctx, &mut desktop, label)?;
    }
    let dir = Directory::temporary()?;
    let patch = dir.0.join("display.patch.toml");
    click(&ctx, &mut desktop, "Save as a new .toml file")?;
    draw(
        &ctx,
        &mut desktop,
        vec![egui::Event::Text(patch.display().to_string())],
    )
    .drop_without_applying_deltas();
    click(&ctx, &mut desktop, "Export patch")?;
    let text = fs::read_to_string(&patch)?;
    assert!(text.contains("[sections.IMAGE_DATA]"), "missing art pins");
    assert!(text.contains("[[changes]]"), "empty patch");
    click(&ctx, &mut desktop, "Apply to setup")?;
    let setup = desktop.setup.as_ref().context("missing setup")?;
    let project = setup.draft.project.as_ref().context("missing build")?;
    assert_eq!(project.artwork.len(), 2);
    assert!(project.capture, "PF patch was lost");
    Ok(())
}
