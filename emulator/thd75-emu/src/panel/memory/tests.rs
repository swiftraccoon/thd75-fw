// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Observe guest selections and actual scan movement on a stock image.

use super::*;
use crate::DspMode;
use std::{env, path::PathBuf};

fn stock() -> Result<Radio> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Radio::open(&dir, boot.as_deref(), None, DspMode::Reply, None)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn property_edits_persist_and_lockout_excludes_a_carrier() -> Result<(), Box<dyn std::error::Error>>
{
    let mut r = stock()?;
    assert!(
        r.memory_channels()?.is_empty(),
        "expected blank channel list"
    );
    r.store_memory(12)?;
    r.tune(144_025)?;
    r.store_memory(13)?;
    r.tune(144_050)?;
    r.store_memory(14)?;
    // In V1.03, entering properties via F, MR, MENU replaced this
    // channel with the current VFO (144.050 MHz) on the way to Rename.
    r.rename_memory(13, "ABC")?;
    r.set_memory_group(13, 29)?;
    r.set_memory_lockout(13, true)?;
    let expected = MemoryChannel {
        number: 13,
        frequency_hz: 144_025_000,
        name: "ABC".to_owned(),
        group: 29,
        locked_out: true,
    };
    let rows = r.memory_channels()?;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.get(1), Some(&expected));
    r.power_cycle()?;
    assert_eq!(r.memory_channels()?, rows);
    r.recall_memory(12)?;
    r.set_signal(144_025_000, 128)?;
    r.start_scan()?;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..20 {
        r.advance(3)?;
        let _new = seen.insert(r.memory_channel()?);
    }
    assert_eq!(seen, [Some(12), Some(14)].into());
    r.stop_scan()?;
    r.set_memory_lockout(13, false)?;
    r.recall_memory(12)?;
    r.start_scan()?;
    r.advance(30)?;
    assert_eq!(r.memory_channel()?, Some(13));
    assert_eq!(r.squelch_open()?, [true, false]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn group_link_filters_channels_and_clears_at_menu_203() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    r.store_memory(12)?;
    r.tune(144_025)?;
    r.store_memory(112)?;
    r.tune(144_050)?;
    r.store_memory(13)?;
    r.set_group_link(29, Some(0))?;
    assert_eq!(r.group_links()?.last(), Some(&Some(0)));
    r.recall_memory(12)?;
    // Slot 29 persists but its presence alone does not enable group links
    // on V1.03. The same assignment in the previous slot starts mode 7.
    assert!(r.try_start_group_scan()?, "ordinary scan declined");
    assert_eq!(r.scan_modes()?, [4, 0]);
    r.stop_scan()?;
    r.set_group_link(29, None)?;
    r.set_group_link(28, Some(29))?;
    r.set_group_link(28, Some(0))?;
    r.recall_memory(12)?;
    r.set_signal(144_025_000, 128)?;
    assert!(r.try_start_group_scan()?, "group link scan declined");
    assert_eq!(r.scan_modes()?, [7, 0]);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..20 {
        r.advance(3)?;
        let _new = seen.insert(r.memory_channel()?);
    }
    assert_eq!(seen, [Some(12), Some(13)].into());
    r.scan_direction(false)?;
    assert_eq!(r.scan_modes()?, [0x17, 0]);
    r.stop_scan()?;
    assert_eq!(r.scan_modes()?, [0; 2]);
    r.set_group_link(28, None)?;
    assert_eq!(r.group_links()?, [None; 30]);
    assert!(r.try_start_group_scan()?, "ordinary memory scan declined");
    assert_eq!(r.scan_modes()?, [4, 0]);
    r.stop_scan()?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn program_scan_wraps_between_guest_limits_and_reverses() -> Result<(), Box<dyn std::error::Error>>
{
    let mut r = stock()?;
    r.store_program_limit(49, true)?;
    assert_eq!(r.program_limits(49)?, (None, Some(144_000_000)));
    r.tune(144_050)?;
    r.store_program_limit(0, false)?;
    r.tune(144_125)?;
    r.store_program_limit(0, true)?;
    r.power_cycle()?;
    assert_eq!(r.program_limits(0)?, (Some(144_050_000), Some(144_125_000)));
    r.tune(144_075)?;
    r.start_scan()?;
    assert_eq!(r.scan_modes()?, [2, 0]);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..18 {
        r.advance(5)?;
        let _new = seen.insert(r.frequency_hz()?);
    }
    assert_eq!(seen.first(), Some(&144_050_000));
    assert_eq!(seen.last(), Some(&144_125_000));
    r.scan_direction(false)?;
    assert_eq!(r.scan_modes()?, [0x12, 0]);
    r.scan_direction(true)?;
    assert_eq!(r.scan_modes()?, [2, 0]);
    r.stop_scan()?;
    r.tune(145_000)?;
    r.start_scan()?;
    assert_eq!(r.scan_modes()?, [1, 0]);
    r.scan_direction(false)?;
    let previous = r.frequency_hz()?;
    r.advance(10)?;
    assert!(r.frequency_hz()? < previous, "scan still ascending");
    Ok(r.stop_scan()?)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn band_a_declines_wfm_at_home_and_in_a_mixed_memory_list() -> Result<(), Box<dyn std::error::Error>>
{
    let mut r = stock()?;
    r.tap(PanelKey::Ab)?;
    r.tune(90_000)?;
    r.store_memory(1)?;
    r.tap(PanelKey::Ab)?;
    let vfo = r.frequency_hz()?;
    assert!(!r.try_recall_memory(1)?, "WFM entered MR on band A");
    assert_eq!(r.memory_channel()?, None);
    assert_eq!(r.frequency_hz()?, vfo);

    r.store_memory(2)?;
    assert!(!r.try_recall_memory(1)?, "WFM recalled on band A");
    assert_eq!(r.memory_channel()?, None);
    assert_eq!(r.frequency_hz()?, vfo);
    assert!(r.try_recall_memory(2)?, "compatible memory declined");
    assert!(r.recall_memory(1).is_err(), "strict recall accepted WFM");
    assert_eq!(r.memory_channel()?, Some(2));
    r.tap(PanelKey::Ab)?;
    r.recall_memory(1)?;
    assert_eq!(r.frequency_hz()?, 90_000_000);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn invalid_inputs_do_not_press_guest_keys() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    assert!(
        r.scan_direction(false).is_err(),
        "changed direction with scan off"
    );
    assert!(r.try_start_group_scan().is_err(), "accepted VFO group scan");
    assert!(r.set_memory_group(12, 30).is_err(), "accepted group 30");
    assert!(
        r.set_memory_lockout(12, true).is_err(),
        "locked empty memory"
    );
    assert!(r.set_memory_lockout(1000, true).is_err(), "locked L0");
    assert!(r.set_group_link(30, None).is_err(), "accepted link slot 30");
    assert!(
        r.set_group_link(0, Some(30)).is_err(),
        "accepted linked group 30"
    );
    assert!(r.store_program_limit(50, false).is_err(), "accepted L50");
    assert!(
        r.validate_memory_name("A\nB").is_err(),
        "accepted control character"
    );
    assert_eq!(r.cpu.get_data().devices.key_irqs, 0);
    Ok(())
}
