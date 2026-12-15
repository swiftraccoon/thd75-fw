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

#[test]
#[ignore = "requires local V1.03 sections"]
fn menu_walk() -> Result<()> {
    use Key::*;
    let mut radio = stock()?;
    let home = radio.frame_digest()?;
    assert_eq!(
        home,
        "d6eb1014f27f43d993816603a1783c2d4933ffdce02dd10b94701981878d3f15"
    );
    let disk = images::digest(&radio.cpu.get_data().devices.card.disk);
    let settings = radio.cpu.get_data().nor.data.clone();
    let mut codes = BTreeSet::new();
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
                assert!(!screen.allows(Enter));
                if n > 0 && radio.frame_digest()? == first {
                    break;
                }
                ensure!(n < 16, "no wrap in {group}");
                let code = screen.code.context("missing code")?;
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
    assert_eq!(state.nor.bus_writes, 0);
    assert_eq!(codes.len(), 213);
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
fn fm_mode_save_cancel_and_cold_reload() -> Result<()> {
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
fn recorded_menu_bmps() -> Result<()> {
    use Key::*;
    let mut radio = stock()?;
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
