// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Local parity checks. Only irreversible digests of the reference outputs
//! are retained here. Supply the stock files explicitly to run these tests.

use super::*;
use anyhow::Context;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env,
    path::{Path, PathBuf},
};

fn stock() -> Result<Radio> {
    let dir = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Radio::with_dsp(
        Images::load(Path::new(&dir), boot.as_deref())?,
        if env::var_os("THD75_REPLY").is_some() {
            DspMode::Reply
        } else {
            DspMode::Timeout
        },
    )
}

// Exercise checked Enter without assuming one cancel key for all dialogs.
// Rewind leaves the rest of the walk on the original, unedited menu.
fn check_title(radio: &mut Radio, code: &str) -> Result<()> {
    let saved = radio.snapshot()?;
    radio
        .press(Key::Enter)
        .with_context(|| format!("entering {code}"))?;
    let dialog = radio.screen()?;
    assert!(
        matches!(dialog.state, View::Editor | View::Panel),
        "{code}: {dialog:?}"
    );
    assert_eq!(dialog.code.as_deref(), Some(code));
    radio.rewind(&saved)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn menu_walk() -> Result<(), Box<dyn std::error::Error>> {
    Ok(walk_titles(stock()?)?)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn firmware_dsp_menu_walk() -> Result<(), Box<dyn std::error::Error>> {
    let dir = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let images = Images::load(Path::new(&dir), boot.as_deref())?;
    Ok(walk_titles(Radio::start(images)?)?)
}

fn walk_titles(mut radio: Radio) -> Result<()> {
    use Key::*;
    // The live DSP can commit the missing AMBE status before Home.
    let initial_writes = radio.cpu.get_data().nor.bus_writes;
    let home = radio.frame_digest()?;
    assert_eq!(
        home,
        "d6eb1014f27f43d993816603a1783c2d4933ffdce02dd10b94701981878d3f15"
    );
    let disk = images::digest(&radio.cpu.get_data().devices.card.disk);
    let settings = radio.cpu.get_data().nor.data.clone();
    let mut codes = BTreeSet::new();
    let mut unavailable = Vec::new();
    let mut hash = Sha256::new();
    radio.press(Menu)?;
    for (index, count) in [9, 4, 2, 2, 10, 6, 2, 5, 10].into_iter().enumerate() {
        let grid = radio.frame_digest()?;
        for row in 0..count {
            radio.press(if row == 0 { Enter } else { Down })?;
            let parent = radio.screen()?;
            let group = format!("{}{row}-", index + 1);
            assert_eq!(parent.state, View::Group);
            assert_eq!(parent.code.as_deref(), Some(group.as_str()));
            if group == "71-" {
                assert!(!parent.can_enter);
                assert!(radio.press(Enter).is_err());
                continue;
            }
            radio
                .press(Enter)
                .with_context(|| format!("opening {group}"))?;
            let first = radio.frame_digest()?;
            for n in 0..=16 {
                let screen = radio.screen()?;
                assert_eq!(screen.state, View::Item);
                assert_eq!(screen.allows(Enter), screen.can_enter);
                if n > 0 && radio.frame_digest()? == first {
                    break;
                }
                ensure!(n < 16, "no wrap in {group}");
                let code = screen.code.context("missing code")?;
                if screen.can_enter {
                    check_title(&mut radio, &code)?;
                } else {
                    unavailable.push(code.clone());
                }
                ensure!(codes.insert(code.clone()), "duplicate menu {code}");
                hash.update(code.as_bytes());
                hash.update(display::frame(&radio.cpu)?);
                radio
                    .press(Down)
                    .with_context(|| format!("scrolling from {code}"))?;
            }
            radio.press(Left)?;
            assert_eq!(radio.screen()?.rgb, parent.rgb);
        }
        radio.press(Left)?;
        assert_eq!(radio.frame_digest()?, grid);
        radio.press(Right)?;
        eprintln!(
            "Icon {} complete, {} screens checked",
            index + 1,
            codes.len()
        );
    }
    radio.press(Menu)?;
    assert_eq!(radio.frame_digest()?, home);
    let state = radio.cpu.get_data();
    assert_eq!(state.devices.key_irqs, 381); // 71- is unavailable and receives no scan.
    assert_eq!(images::digest(&state.devices.card.disk), disk);
    assert_eq!(state.nor.data, settings);
    assert_eq!(state.nor.bus_writes, initial_writes);
    if radio.dsp == DspMode::Firmware {
        assert_eq!(radio.telemetry().dsp_timeouts, 0);
    } else {
        assert_eq!(initial_writes, 0);
    }
    assert_eq!(codes.len(), 213);
    assert_eq!(
        unavailable,
        [
            "102", "134", "411", "800", "801", "802", "803", "810", "811", "812", "813", "820",
            "830", "931", "932", "933", "934", "935", "999",
        ]
    );
    let catalog = radio.menu_catalog()?;
    assert_eq!(catalog.len(), 221);
    assert_eq!(
        codes,
        catalog
            .into_iter()
            .filter(|entry| entry.visible)
            .map(|entry| entry.code)
            .collect()
    );
    // SHA-256 over the three ASCII code bytes followed by 86,400 raw LCD
    // bytes per item, in guest navigation order, across all nine icons.
    assert_eq!(
        images::hex(&hash.finalize()),
        "58751e18948e2fcd2a20bf63d9f46fdcf8dc643404297cdf5f0a399ff3f1cc7e"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn fm_mode_save_cancel_and_cold_reload() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock()?;
    let disk = images::digest(&radio.cpu.get_data().devices.card.disk);
    let saved = radio.cpu.get_data().nor.data.clone();
    for (confirm, expected) in [(false, 0), (true, 1), (true, 0)] {
        let before = radio.cpu.get_data().nor.bus_writes;
        if confirm {
            radio.set_fm_mode(expected == 1)?;
        } else {
            radio.edit_fm(true, false)?;
        }
        assert_eq!(machine::num(&radio.cpu, 0xc23e_5714, 1)?, expected);
        assert_eq!(
            radio.cpu.get_data().nor.bus_writes - before,
            if confirm { 145 } else { 0 }
        );
        if !confirm {
            assert_eq!(radio.cpu.get_data().nor.data, saved);
        }
        assert_eq!(radio.screen()?.state, View::Home);
        radio.reload()?;
        assert_eq!(machine::num(&radio.cpu, 0xc23e_5714, 1)?, expected);
        assert_eq!(
            radio
                .menu_catalog()?
                .iter()
                .any(|entry| entry.visible && entry.code == "710"),
            expected == 1
        );
        if expected == 1 {
            if radio.dsp == DspMode::Reply {
                assert_eq!(radio.cpu.get_data().devices.peer.sent, 14);
                assert_eq!(radio.cpu.get_data().devices.irq_counts.get(&11), Some(&53));
            }
            assert_eq!(
                radio.frame_digest()?,
                "3091133d271b4d63bea2e43d1c00d969f400532adf7be07bd56fda174662a755"
            );
        }
        radio.press(Key::Menu)?;
        // Jump by number. The grid can remember a different icon after a save.
        radio.cpu.get_data_mut().display = display::Display::default();
        devices::scan(&mut radio.cpu, 0x01)?;
        assert_eq!(radio.screen()?.code.as_deref(), Some("70-"));
        radio.press(Key::Down)?;
        let group = radio.screen()?;
        assert_eq!(group.code.as_deref(), Some("71-"));
        assert_eq!(group.can_enter, expected == 1);
        if expected == 1 {
            radio.press(Key::Enter)?;
            assert_eq!(radio.screen()?.code.as_deref(), Some("710"));
            assert_eq!(
                radio.frame_digest()?,
                "689b21cd2782ea06d484e894ebb5afda1dfaa6e1dbc81834357a7bceacd86602"
            );
            radio.press(Key::Enter)?;
            assert_eq!(radio.screen()?.state, View::Panel);
            assert_eq!(radio.screen()?.code.as_deref(), Some("710"));
            radio.press(Key::Left)?;
            radio.press(Key::Left)?;
        }
        radio.press(Key::Left)?;
        radio.press(Key::Menu)?;
        assert_eq!(
            images::digest(&radio.cpu.get_data().devices.card.disk),
            disk
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recorded_menu_bmps() -> Result<(), Box<dyn std::error::Error>> {
    Ok(check_menu_bmps(stock()?)?)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn firmware_dsp_recorded_menu_bmps() -> Result<(), Box<dyn std::error::Error>> {
    let dir = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let radio = Radio::open(
        Path::new(&dir),
        boot.as_deref(),
        None,
        DspMode::Firmware,
        None,
    )?;
    Ok(check_menu_bmps(radio)?)
}

fn check_menu_bmps(mut radio: Radio) -> Result<()> {
    use Key::*;
    radio.assign_capture(MicKey::Pf1)?;
    // Selecting 942 leaves the Configuration icon selected. Three upward
    // movements on the grid reach the same SD Card selection as the recording.
    for key in [Menu, Up, Up, Up] {
        radio.press(key)?;
    }
    let menu = "a2d8f3ddf59005d87c13ebe623d6c6da23689f9c6babbff13244ba0e1ad69cd4";
    assert_eq!(images::digest(&radio.capture(MicKey::Pf1)?), menu);
    for (key, expected) in [
        (
            Up,
            "7da2e7da2aca685fa9a976b8b9a01b82ebffdc916089219810299081611e57ec",
        ),
        (Down, menu),
        (
            Left,
            "5bfd1efca9c44520ae08343cce36c39f74a614992a499b2c5b94122be89219da",
        ),
        (Right, menu),
        (
            Enter,
            "92bf4756347a2e1a76a97910bce017ba57b06167dfbd857adfcd047ce35cab96",
        ),
    ] {
        radio.press(key)?;
        assert_eq!(images::digest(&radio.capture(MicKey::Pf1)?), expected);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn editor_save_cancel_and_reload() -> Result<(), Box<dyn std::error::Error>> {
    use Key::*;
    let mut radio = stock()?;
    for (code, steps) in [
        ("101", vec![Down]),
        ("901", vec![Up]),
        ("100", vec![Up, Enter, Up]),
        ("903", vec![]),
        ("906", vec![Down]),
    ] {
        radio.select_menu(code)?;
        let original = radio.cpu.get_data().nor.data.clone();

        for save in [false, true] {
            radio.press(Enter)?;
            assert_eq!(radio.screen()?.state, View::Editor, "{code}");
            assert_eq!(radio.screen()?.code.as_deref(), Some(code));
            for &key in &steps {
                radio.press(key)?;
            }
            if code == "903" {
                radio.tap(PanelKey::Digit(2))?;
                radio.tap(PanelKey::Digit(3))?;
            }
            if save {
                radio.press(Enter)?;
                assert_eq!(radio.screen()?.state, View::Item, "{code}");
                assert!(
                    radio.cpu.get_data().nor.data != original,
                    "{code} did not save"
                );
                let saved = radio.cpu.get_data().nor.data.clone();
                radio.reload()?;
                radio.select_menu(code)?;
                assert!(
                    radio.cpu.get_data().nor.data == saved,
                    "lost saved settings for {code}"
                );
                radio.press(Menu)?;
            } else {
                radio.cancel_edit()?;
                assert_eq!(radio.screen()?.state, View::Item, "{code}");
                assert_eq!(radio.screen()?.code.as_deref(), Some(code));
                assert!(
                    radio.cpu.get_data().nor.data == original,
                    "cancel wrote settings for {code}"
                );
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn numeric_shortcuts_report_the_current_editor() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock()?;
    for code in ["101", "901", "903", "906", "700"] {
        radio.press(Key::Menu)?;
        for digit in code.bytes() {
            radio.tap(PanelKey::Digit(digit - b'0'))?;
        }
        assert_eq!(radio.screen()?.code.as_deref(), Some(code));
        assert_eq!(radio.screen()?.state, View::Editor);
        radio.cancel_edit()?;
        assert_eq!(radio.screen()?.code.as_deref(), Some(code));
        radio.press(Key::Menu)?;
    }
    for key in [
        PanelKey::Menu,
        PanelKey::Digit(1),
        PanelKey::Digit(0),
        PanelKey::Digit(2),
    ] {
        radio.tap(key)?;
    }
    let disabled = radio.screen()?;
    assert_eq!(disabled.code.as_deref(), Some("102"));
    assert!(!disabled.can_enter, "disabled shortcut became editable");
    radio.press(Key::Menu)?;
    radio.select_menu("999")?;
    assert!(radio.press(Key::Enter).is_err(), "Enter activated Reset");
    assert_eq!(radio.screen()?.state, View::Item);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn capture_from_a_custom_assignment_and_text_editor() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock()?;
    radio.select_menu("942")?;
    radio.press(Key::Enter)?;
    for _ in 0..4 {
        radio.press(Key::Up)?;
    }
    radio.press(Key::Enter)?;
    radio.reload()?;
    radio.assign_capture(MicKey::Pf1)?;
    radio.select_menu("903")?;
    radio.press(Key::Enter)?;
    let before = radio.frame_digest()?;
    let bmp = radio.capture(MicKey::Pf1)?;
    assert!(bmp.starts_with(b"BM"), "guest did not write a BMP");
    assert_eq!(radio.frame_digest()?, before);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn capture_after_retuning_and_recalling_memory() -> Result<(), Box<dyn std::error::Error>> {
    let stock = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut radio = Radio::open(&stock, boot.as_deref(), None, DspMode::Reply, None)?;
    radio.assign_capture(MicKey::Pf1)?;
    radio.tune(145_500)?;
    radio.store_memory(12)?;
    radio.recall_memory(12)?;
    let bitmap = radio.capture(MicKey::Pf1)?;
    assert!(bitmap.starts_with(b"BM"), "missing BMP after memory recall");
    assert_eq!(radio.frequency_hz()?, 145_500_000);
    assert_eq!(radio.memory_channel()?, Some(12));
    assert_eq!(radio.screen()?.state, View::Home);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn alternate_boot_menus() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    // Each group has additional trailing titles on one set of inputs.
    for (input, additional) in [
        (12, &["105", "136", "946"][..]),
        (15, &["596", "597", "598", "599"][..]),
    ] {
        let mut radio =
            Radio::open_with_input(&path, boot.as_deref(), None, DspMode::Reply, None, input)?;
        let entries = radio.menu_catalog()?;
        assert_eq!(
            entries.iter().filter(|e| e.visible).count(),
            213 + additional.len()
        );
        for &code in additional {
            let entry = entries
                .iter()
                .find(|item| item.code == code)
                .context("missing title")?;
            assert!(entry.visible, "{code} hidden for boot input {input}");
            radio.select_menu(code)?;
            assert_eq!(radio.screen()?.code.as_deref(), Some(code));
            assert_eq!(
                machine::num(&radio.cpu, 0xc23e_207c, 2)?,
                u32::from(entry.index)
            );
            assert_eq!(radio.screen()?.can_enter, code != "946", "{code}");
            radio.press(Key::Menu)?;
        }
        assert_eq!(radio.cpu.get_data().nor.bus_writes, 0);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn checklist_toggle_cancel_and_commit() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock()?;
    for code in ["181", "406", "509", "551", "631", "911", "960"] {
        radio.select_menu(code)?;
        let before = radio.cpu.get_data().nor.bus_writes;
        for save in [false, true] {
            radio.press(Key::Enter)?;
            radio.press(Key::Down)?;
            radio.press(Key::Enter)?;
            assert_eq!(radio.screen()?.state, View::Editor, "{code}");
            assert_eq!(radio.cpu.get_data().nor.bus_writes, before);
            if save {
                radio.save_edit()?;
            } else {
                radio.cancel_edit()?;
            }
            assert_eq!(radio.screen()?.state, View::Item, "{code}");
            assert_eq!(radio.screen()?.code.as_deref(), Some(code));
            assert_eq!(
                radio.cpu.get_data().nor.bus_writes - before,
                if save { 145 } else { 0 }
            );
        }
        radio.press(Key::Menu)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn nested_audio_clock_and_group_editors() -> Result<(), Box<dyn std::error::Error>> {
    use Key::*;
    let mut radio = stock()?;
    radio.select_menu("950")?;
    let date = radio.rtc_time()?;
    for key in [Enter, Up, Right, Right] {
        radio.press(key)?;
    }
    radio.cancel_edit()?;
    assert_eq!(radio.rtc_time()?, date);
    radio.press(Enter)?;
    radio.press(Up)?;
    radio.save_edit()?;
    assert_eq!(radio.rtc_time()?, "2026-12-15 13:21:00");
    radio.press(Menu)?;
    for code in ["910", "912", "913", "201"] {
        radio.select_menu(code)?;
        let before = radio.cpu.get_data().nor.bus_writes;
        radio.press(Enter)?;
        radio.press(Down)?;
        if code != "910" {
            radio.press(Enter)?;
            if code == "201" {
                radio.tap(PanelKey::Digit(3))?;
            } else {
                radio.press(Down)?;
            }
        }
        radio.save_edit()?;
        assert_eq!(radio.cpu.get_data().nor.bus_writes - before, 145, "{code}");
        if code != "910" {
            assert_eq!(radio.screen()?.state, View::Editor, "{code}");
            radio.press(Left)?;
        }
        assert_eq!(radio.screen()?.state, View::Item, "{code}");
        assert_eq!(radio.screen()?.code.as_deref(), Some(code));
        radio.press(Menu)?;
    }

    // USB Out Select becomes editable in single-band B operation.
    for key in [PanelKey::Ab, PanelKey::Function, PanelKey::Ab] {
        radio.tap(key)?;
    }
    radio.select_menu("102")?;
    radio.press(Enter)?;
    assert_eq!(radio.screen()?.state, View::Editor);
    Ok(radio.cancel_edit()?)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn list_and_information_dialogs_keep_their_menu_number() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock()?;
    for code in ["200", "300", "840", "922", "991"] {
        radio.select_menu(code)?;
        radio.press(Key::Enter)?;
        assert_eq!(radio.screen()?.state, View::Panel, "{code}");
        assert_eq!(radio.screen()?.code.as_deref(), Some(code));
        assert!(radio.save_edit().is_err(), "accepted save on {code}");
        radio.press(Key::Left)?;
        assert_eq!(radio.screen()?.state, View::Item);
        radio.press(Key::Menu)?;
    }
    assert_eq!(radio.cpu.get_data().nor.bus_writes, 0);
    Ok(())
}

const RECORDING_FOLDER: &str = "/KENWOOD/TH-D75/REC";

fn firmware_images() -> Result<Images> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    Images::load(&dir, boot.as_deref())
}

fn firmware_stock() -> Result<Radio> {
    Radio::with_dsp(firmware_images()?, DspMode::Firmware)
}

fn recording_tone(hz: f64) -> Vec<i16> {
    (0..dsp::Block::PCM_RATE)
        .map(|i| {
            let phase = std::f64::consts::TAU * hz * f64::from(i) / f64::from(dsp::Block::PCM_RATE);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a 12,000 amplitude test tone fits signed PCM16"
            )]
            let sample = (12_000.0 * phase.sin()).round() as i16;
            sample
        })
        .collect()
}

fn start_recording(radio: &mut Radio) -> Result<()> {
    radio.select_menu("301")?;
    for key in [Key::Enter, Key::Down, Key::Enter, Key::Menu] {
        radio.press(key)?;
    }
    Ok(())
}

fn stop_recording(radio: &mut Radio) -> Result<()> {
    radio.select_menu("301")?;
    for key in [Key::Enter, Key::Up, Key::Enter, Key::Menu] {
        radio.press(key)?;
    }
    Ok(())
}

fn recorded_files(radio: &Radio) -> Result<Vec<SdEntry>> {
    Ok(radio
        .sd_entries(RECORDING_FOLDER)?
        .into_iter()
        .filter(|entry| !entry.directory)
        .collect())
}

fn record_wav_with(images: Images, ticks: u16) -> Result<Vec<u8>> {
    let mut radio = Radio::with_dsp(images, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_dsp_audio(144_000_000, &recording_tone(700.0))?;
    start_recording(&mut radio)?;
    radio.advance(ticks)?;
    stop_recording(&mut radio)?;
    let files = recorded_files(&radio)?;
    let file = files.first().context("missing recording file")?;
    radio.sd_read(&format!("{RECORDING_FOLDER}/{}", file.name))
}

fn record_wav(ticks: u16) -> Result<Vec<u8>> {
    record_wav_with(firmware_images()?, ticks)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn recording_exports_complete_buffers_and_menu_300_lists_files()
-> Result<(), Box<dyn std::error::Error>> {
    let mut empty = firmware_stock()?;
    empty.select_menu("300")?;
    empty.press(Key::Enter)?;
    assert_eq!(empty.screen()?.state, View::Panel, "empty recording list");
    assert_eq!(
        empty.screen()?.code.as_deref(),
        Some("300"),
        "empty recording list code"
    );
    let empty_frame = empty.frame_digest()?;
    empty.press(Key::Left)?;
    empty.press(Key::Menu)?;

    let one = record_wav(150)?;
    assert_eq!(one.len(), 44 + 32_000, "1.5 s recording length");
    assert!(one.starts_with(b"RIFF"), "missing RIFF header");
    assert_eq!(one.get(8..12), Some(b"WAVE".as_slice()), "missing WAVE tag");
    assert_eq!(
        one.get(36..40),
        Some(b"data".as_slice()),
        "missing data chunk"
    );

    let two = record_wav(250)?;
    assert_eq!(two.len(), 44 + 64_000, "2.5 s recording length");

    let mut early = firmware_stock()?;
    early.set_signal(144_000_000, 128)?;
    early.set_dsp_audio(144_000_000, &recording_tone(700.0))?;
    start_recording(&mut early)?;
    early.advance(50)?;
    stop_recording(&mut early)?;
    let early_files = recorded_files(&early)?;
    assert_eq!(early_files.len(), 1, "early stop file count");
    let early_file = early_files.first().context("missing early recording")?;
    assert_eq!(early_file.size, 44, "early stop wrote a payload");
    let early_wav = early.sd_read(&format!("{RECORDING_FOLDER}/{}", early_file.name))?;
    assert_eq!(early_wav.len(), 44, "early stop WAV length");
    assert_eq!(
        early_wav.get(40..44),
        Some(0_u32.to_le_bytes().as_slice()),
        "early stop data chunk length"
    );

    let mut radio = firmware_stock()?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_dsp_audio(144_000_000, &recording_tone(700.0))?;
    start_recording(&mut radio)?;
    radio.advance(150)?;
    stop_recording(&mut radio)?;
    let files = recorded_files(&radio)?;
    assert_eq!(files.len(), 1, "expected one recording");
    assert_eq!(
        files.first().context("missing recording")?.name,
        "14122026_132158.wav",
        "default recording filename"
    );
    radio.select_menu("300")?;
    radio.press(Key::Enter)?;
    assert_eq!(radio.screen()?.state, View::Panel, "recording list");
    assert_ne!(
        radio.frame_digest()?,
        empty_frame,
        "recording list did not show the file"
    );
    radio.press(Key::Left)?;
    radio.press(Key::Menu)?;
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn recording_reset_and_boot_export_identical_wavs() -> Result<(), Box<dyn std::error::Error>> {
    let reset = record_wav(150)?;
    let reset_again = record_wav(150)?;
    assert_eq!(reset, reset_again, "reset recordings differ");
    if let Some(boot) = env::var_os("THD75_BOOT").filter(|value| !value.is_empty()) {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
        let boot_images = Images::load(&dir, Some(Path::new(&boot)))?;
        let boot_wav = record_wav_with(boot_images, 150)?;
        assert_eq!(reset, boot_wav, "reset and boot recordings differ");
    }
    Ok(())
}
