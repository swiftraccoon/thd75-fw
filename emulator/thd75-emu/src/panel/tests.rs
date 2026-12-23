// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Stock front-panel tests verify the guest's state and rendered LCD.

use super::*;
use crate::Images;
use std::{
    collections::BTreeSet,
    env,
    path::{Path, PathBuf},
};

fn stock(dsp: DspMode) -> Result<Radio> {
    let dir = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Radio::with_dsp(Images::load(Path::new(&dir), boot.as_deref())?, dsp)
}

#[test]
fn physical_keys_and_aliases() -> Result<(), Box<dyn std::error::Error>> {
    let mut seen = BTreeSet::new();
    for name in
        "mode menu ab f moni up down left right enter 0 1 2 3 4 5 6 7 8 9 * #".split_whitespace()
    {
        let key = name.to_ascii_uppercase().parse::<PanelKey>()?;
        assert_eq!(name, key.to_string());
        assert!(seen.insert(key.scan()?), "duplicate switch {name}");
    }
    assert_eq!(seen.len(), 22);
    assert_eq!("VFO".parse::<PanelKey>()?, PanelKey::Digit(1));
    assert_eq!("MR".parse::<PanelKey>()?, PanelKey::Digit(2));
    assert_eq!("CALL".parse::<PanelKey>()?, PanelKey::Digit(3));
    assert!(PanelKey::Digit(10).scan().is_err());
    assert!("10".parse::<PanelKey>().is_err());
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn tuning_both_bands_and_key_repeat() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock(DspMode::Reply)?;
    let home = radio.frame_digest()?;
    assert_eq!(radio.active_band()?, 'A');
    assert_eq!(radio.frequency_hz()?, 144_000_000);
    assert!(radio.tap(PanelKey::Digit(10)).is_err());
    assert!(radio.tune(1_000_000).is_err());
    assert_eq!(radio.cpu.get_data().devices.key_irqs, 0);
    radio.tap(PanelKey::Up)?;
    assert_eq!(radio.frequency_hz()?, 144_012_500);
    assert_eq!(
        radio.frame_digest()?,
        "6cee4afc92df48b3a01f5a6228d2f4b0ad1d91ad9838e8ea34a43c13f7a5a945"
    );
    radio.tap(PanelKey::Down)?;
    assert_eq!(radio.frame_digest()?, home);
    radio.tap(PanelKey::Ab)?;
    assert_eq!(radio.active_band()?, 'B');
    radio.tune(432_100)?;
    assert_eq!(radio.frequency_hz()?, 432_100_000);
    assert_eq!(
        radio.frame_digest()?,
        "35161d0adbd8fed141bf86a6e0ae0496eff44fbbdde3080044fc3f44ef9605d6"
    );
    radio.tap(PanelKey::Ab)?;
    assert_eq!(radio.frequency_hz()?, 144_000_000);
    radio.hold(PanelKey::Up, 120)?;
    assert!(
        radio.frequency_hz()? > 144_012_500,
        "no repeated guest steps"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn hold_modifier_toggles_guest_lock() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock(DspMode::Reply)?;
    let home = radio.frame_digest()?;
    let initial = radio.cpu.get_data().devices.ticks;
    assert!(!radio.keypad_locked()?, "unexpected initial lock");
    radio.hold(PanelKey::Function, 120)?;
    assert!(radio.keypad_locked()?, "hold did not lock");
    assert!(radio.select_menu("800").is_err(), "menu opened under lock");
    assert!(radio.export_config().is_err(), "backup under lock");
    assert!(radio.set_fm_mode(true).is_err(), "FM shortcut under lock");
    assert!(radio.remount().is_err(), "remount under lock");
    assert_eq!(radio.cpu.get_data().devices.ticks, initial + 120);
    assert_eq!(radio.cpu.get_data().devices.key_irqs, 2);
    assert_eq!(
        radio.frame_digest()?,
        "16d7f551fda7c7e85f15d8a81369c22d14755ab822761e163e86aebaaeefc1e7"
    );
    radio.power_cycle()?;
    assert!(radio.keypad_locked()?, "lock lost on power cycle");
    radio.hold(PanelKey::Function, 120)?;
    assert!(!radio.keypad_locked()?, "hold did not unlock");
    assert_eq!(radio.frame_digest()?, home);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn store_and_recall_across_records() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock(DspMode::Reply)?;
    assert!(radio.store_memory(1000).is_err());
    assert!(radio.recall_memory(12).is_err());
    assert_eq!(radio.cpu.get_data().devices.key_irqs, 0);
    radio.tune(145_500)?;
    assert_eq!(
        radio.frame_digest()?,
        "a235ce53a446912e2b3644da6bc8a0012187dbfb7a22f04d6032ab36470e99d1"
    );
    radio.store_memory(12)?;
    radio.tap(PanelKey::Up)?;
    radio.store_memory(999)?;
    radio.recall_memory(12)?;
    assert_eq!(radio.memory_channel()?, Some(12));
    assert_eq!(radio.frequency_hz()?, 145_500_000);
    radio.recall_memory(999)?;
    assert_eq!(radio.memory_channel()?, Some(999));
    assert_eq!(radio.frequency_hz()?, 145_512_500);
    radio.tune(145_000)?;
    assert_eq!(radio.memory_channel()?, None);
    assert_eq!(radio.frequency_hz()?, 145_000_000);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn timeout_mode_rejects_high_level_tuning() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock(DspMode::Timeout)?;
    assert!(radio.tune(145_500).is_err());
    assert!(radio.store_memory(0).is_err());
    assert!(radio.recall_memory(0).is_err());
    assert_eq!(radio.cpu.get_data().devices.key_irqs, 0);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn edit_and_clear_channel_from_vfo_and_mr() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock(DspMode::Reply)?;
    assert_eq!(radio.memory_name(0)?, None);
    assert!(radio.rename_memory(0, "missing").is_err());
    assert!(radio.clear_memory(0).is_err());
    radio.store_memory(0)?;
    assert_eq!(radio.memory_name(0)?.as_deref(), Some(""));
    let sent = radio.cpu.get_data().devices.key_irqs;
    assert!(radio.rename_memory(0, "01234567890123456").is_err());
    assert!(radio.rename_memory(0, "bad\n").is_err());
    assert!(radio.rename_memory(0, "🙂").is_err());
    assert_eq!(radio.cpu.get_data().devices.key_irqs, sent);
    radio
        .rename_memory(0, "Club-144.000")
        .context("editing channel 0")?;
    assert_eq!(radio.memory_name(0)?.as_deref(), Some("Club-144.000"));
    radio.tap(PanelKey::Up)?;
    radio.store_memory(999)?;
    radio
        .rename_memory(999, "D75 / repeater 9")
        .context("editing channel 999")?;
    radio.recall_memory(0)?;
    assert_eq!(radio.frequency_hz()?, 144_000_000);
    radio
        .rename_memory(0, "aabB")
        .context("editing channel 0")?;
    radio.clear_memory(0).context("editing channel 0")?;
    assert_eq!(radio.memory_name(0)?, None);
    assert!(radio.recall_memory(0).is_err());
    assert_eq!(radio.memory_name(999)?.as_deref(), Some("D75 / repeater 9"));
    radio
        .rename_memory(999, "")
        .context("editing channel 999")?;
    assert_eq!(radio.memory_name(999)?.as_deref(), Some(""));
    radio.clear_memory(999).context("editing channel 999")?;
    assert_eq!(radio.memory_name(999)?, None);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn frequency_bands_and_broadcast_fm() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock(DspMode::Reply)?;
    radio.hold(PanelKey::Right, 120)?;
    assert_eq!(radio.frequency_hz()?, 430_000_000);
    radio.hold(PanelKey::Left, 120)?;
    assert_eq!(radio.frequency_hz()?, 144_000_000);
    radio.tap(PanelKey::Ab)?;
    radio.tune(90_000)?;
    assert_eq!(radio.frequency_hz()?, 90_000_000);
    assert_eq!(radio.screen()?.state, View::Home);
    radio.tap(PanelKey::Up)?;
    assert_eq!(radio.frequency_hz()?, 90_100_000);
    radio.tune(432_100)?;
    assert_eq!(radio.frequency_hz()?, 432_100_000);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn keyboard_chords_deliver_both_edges_in_order() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = stock(DspMode::Reply)?;
    let start = radio.telemetry().ticks;
    let key = PanelKey::Function;
    assert!(
        radio.chord(key, key, 1).is_err(),
        "accepted duplicate switch"
    );
    assert!(
        radio.chord(key, PanelKey::Digit(10), 1).is_err(),
        "accepted invalid switch"
    );
    assert_eq!(radio.cpu.get_data().devices.key_irqs, 0);
    let snapshot = radio.snapshot()?;
    radio.chord(key, PanelKey::Up, 5)?;
    assert_eq!(radio.cpu.get_data().devices.key_irqs, 2);
    assert_eq!(radio.telemetry().ticks, start + 5);
    let chord = radio.frame_digest()?;
    radio.rewind(&snapshot)?;
    // V1.03 honors F and ignores the simultaneous Up on this screen.
    // A sequential Up operates the function menu instead.
    radio.hold(key, 5)?;
    assert_eq!(radio.frame_digest()?, chord);
    radio.tap(PanelKey::Up)?;
    assert_ne!(radio.frame_digest()?, chord);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn text_uses_guest_alphabets_and_preserves_unsaved_tuning() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::Key;
    let mut radio = stock(DspMode::Reply)?;
    radio.tune(145_500)?;
    radio.set_signal(145_500_000, 128)?;
    radio.schedule_signal(500, 145_500_000, 0)?;
    let schedule = radio.signal_schedule();
    let original = radio.snapshot()?;
    let writes = radio.cpu.get_data().nor.bus_writes;
    for (code, limit, sample) in [
        ("201", 16, "Area 1"),
        ("500", 9, "TEST-1"),
        ("560", 32, "Hello"),
        ("562", 9, "TEST*"),
        ("564", 50, "01234567890123456789"),
        ("572", 9, "SYS"),
        ("583", 39, "AA,BB"),
        ("585", 5, "AA"),
        ("588", 5, "BB"),
        ("594", 59, "A,B*"),
        ("595", 35, "ABC"),
        ("903", 16, "Hi"),
    ] {
        radio.select_menu(code)?;
        radio.press(Key::Enter)?;
        if matches!(code, "201" | "560") {
            radio.press(Key::Enter)?;
        }
        assert_eq!(radio.text_limit()?, Some(limit), "{code}");
        let sent = radio.cpu.get_data().devices.key_irqs;
        assert!(
            radio.set_text_draft(&"A".repeat(limit + 1)).is_err(),
            "accepted long input at {code}"
        );
        if code == "500" {
            assert!(
                radio.set_text_draft("test").is_err(),
                "accepted lowercase call"
            );
        }
        assert_eq!(radio.cpu.get_data().devices.key_irqs, sent);
        radio
            .set_text_draft(sample)
            .with_context(|| format!("typing {sample} at {code}"))?;
        assert_eq!(radio.text_draft()?.as_deref(), Some(sample), "{code}");
        radio
            .cancel_edit()
            .with_context(|| format!("cancelling {code}"))?;
        assert!(original.is_current(&radio), "cancel restarted at {code}");
        assert_eq!(radio.screen()?.code.as_deref(), Some(code));
        assert_eq!(radio.screen()?.state, View::Item);
        assert_eq!(radio.cpu.get_data().nor.bus_writes, writes);
        radio.press(Key::Menu)?;
        assert_eq!(radio.frequency_hz()?, 145_500_000);
        assert_eq!(radio.signal_schedule(), schedule);
    }
    radio.power_cycle()?;
    assert_eq!(radio.frequency_hz()?, 145_500_000);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn alternate_text_editor_uses_its_three_character_cycle() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::Key;
    let dir = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut radio = Radio::with_dsp(
        Images::load(Path::new(&dir), boot.as_deref())?.with_boot_input(9)?,
        DspMode::Reply,
    )?;
    radio.select_menu("598")?;
    radio.press(Key::Enter)?;
    assert_eq!(radio.text_limit()?, Some(3));
    radio.set_text_draft("ABC")?;
    assert_eq!(radio.text_draft()?.as_deref(), Some("ABC"));
    radio.cancel_edit()?;
    assert_eq!(radio.screen()?.code.as_deref(), Some("598"));
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn tuning_step_and_menu_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    use crate::Key;
    let mut radio = stock(DspMode::Reply)?;
    // The factory input-0 VFO step rounds this entry. One step in
    // F → # selects a compatible spacing before re-entering the value.
    assert!(
        !radio.try_tune(145_440)?,
        "default step accepted 145.440 MHz"
    );
    for key in [
        PanelKey::Function,
        PanelKey::Hash,
        PanelKey::Up,
        PanelKey::Enter,
    ] {
        radio.tap(key)?;
    }
    radio.tune(145_440)?;
    assert_eq!(radio.frequency_hz()?, 145_440_000);
    let home = radio.frame_digest()?;
    radio.press(Key::Menu)?;
    for _ in 0..4 {
        radio.press(Key::Up)?;
    }
    // The SD Card selection remains pixel-identical to the same
    // recorded menu reached from the capture assignment in stock_tests.
    assert_eq!(
        radio.frame_digest()?,
        "e840fe09e89ab44de0804e56e6f318dd3736e6fe5167a64e5ff966e31c850caf"
    );
    radio.press(Key::Menu)?;
    assert_eq!(radio.frame_digest()?, home);
    Ok(())
}
