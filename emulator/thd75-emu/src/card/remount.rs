// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Menu 820 followed by a pair of simulated card-detect edges.

use anyhow::{Result, ensure};
use unicorn_engine::HookType;

use crate::devices::{CARD_PIN, FS_STATE, scan};
use crate::machine::{Cpu, hook, num, word};
use crate::{View, display, irq};

const EVENT: u64 = 0xc23e_5628;
const PRESENT: u64 = 0xc23e_5c29;
const LATCH: u64 = CARD_PIN + 20;
const DETECT: u32 = 0x400;

pub(super) fn observe(cpu: &mut Cpu<'_>) -> Result<()> {
    let _ = hook(
        cpu,
        HookType::MEM_WRITE,
        LATCH,
        LATCH,
        |cpu, _, _, width, value| {
            let card = &mut cpu.get_data_mut().devices.card;
            ensure!(
                width == 4 && value == i64::from(DETECT) && !card.latch_cleared,
                "unexpected card latch clear"
            );
            card.latch_cleared = true;
            Ok(())
        },
    )?;
    Ok(())
}

fn tap(cpu: &mut Cpu<'_>, key: u8, expected: u32) -> Result<()> {
    cpu.get_data_mut().display = display::Display::default();
    scan(cpu, key)?;
    ensure!(
        num(cpu, EVENT, 1)? == expected,
        "unexpected card menu after scan {key:#x}"
    );
    Ok(())
}

fn unmount(cpu: &mut Cpu<'_>) -> Result<()> {
    for (key, event) in [(0x32, 1), (0x11, 2), (0x13, 2)] {
        tap(cpu, key, event)?;
    }
    let (view, code, _) = display::navigation(cpu)?;
    ensure!(
        view == View::Item && code.as_deref() == Some("820"),
        "expected menu 820, saw {view:?} {code:?}"
    );
    cpu.get_data_mut().devices.card.confirmation = None;
    tap(cpu, 0x10, 7)?;
    ensure!(num(cpu, FS_STATE, 1)? == 3, "guest did not start unmount");
    let pending = display::frame(cpu)?;
    irq::advance(cpu, 100)?;
    ensure!(
        display::frame(cpu)? == pending && cpu.get_data().devices.card.confirmation.is_none(),
        "premature unmount confirmation"
    );
    irq::advance(cpu, 1)?;
    let devices = &cpu.get_data().devices;
    ensure!(
        devices.card.confirmation == Some(devices.ticks)
            && display::frame(cpu)? != pending
            && num(cpu, EVENT, 1)? == 7,
        "missing unmount confirmation"
    );
    tap(cpu, 0x31, 0)?;
    ensure!(
        num(cpu, FS_STATE, 1)? == 3,
        "card still mounted after menu 820"
    );
    Ok(())
}

/// The guest arms the next edge and debounces card detection over four ticks.
fn edge(cpu: &mut Cpu<'_>, present: bool) -> Result<()> {
    let enable = CARD_PIN + if present { 4 } else { 12 };
    let pins = num(cpu, CARD_PIN, 4)?;
    ensure!(
        (pins & DETECT != 0) != present && num(cpu, enable, 4)? & DETECT != 0,
        "card-detect edge not armed"
    );
    cpu.get_data_mut().devices.card.latch_cleared = false;
    word(cpu, CARD_PIN, pins ^ DETECT)?;
    word(cpu, LATCH, DETECT)?;
    irq::deliver(cpu, irq::CARD)?;
    ensure!(
        cpu.get_data().devices.card.latch_cleared && num(cpu, enable, 4)? & DETECT == 0,
        "card-detect edge not acknowledged"
    );
    word(cpu, LATCH, 0)?;
    irq::advance(cpu, 3)?;
    ensure!(
        num(cpu, PRESENT, 1)? == u32::from(!present)
            && num(cpu, FS_STATE, 1)? == if present { 0 } else { 3 },
        "early card-detect transition"
    );
    irq::advance(cpu, 1)?;
    ensure!(
        num(cpu, PRESENT, 1)? == u32::from(present) && num(cpu, FS_STATE, 1)? == 0,
        "card-detect transition missing"
    );
    Ok(())
}

/// Reinsert the very same in-memory disk, preserving the running CPU.
pub(crate) fn remount(cpu: &mut Cpu<'_>) -> Result<()> {
    replace(cpu, None)
}

/// Exchange card bytes only after menu 820 completes and the removal
/// edge is acknowledged. Watch for writes during ejection and insertion.
pub(super) fn replace(cpu: &mut Cpu<'_>, replacement: Option<Vec<u8>>) -> Result<()> {
    ensure!(
        num(cpu, EVENT, 1)? == 0 && num(cpu, FS_STATE, 1)? == 2 && num(cpu, PRESENT, 1)? == 1,
        "remount requires a mounted card at Home"
    );
    let before = &cpu.get_data().devices.card;
    let previous = before.identifications;
    let mut disk = before.disk.clone();
    // With FM Radio Mode on, V1.03 arms timer 0x57 on entry to Home.
    // It expires after 91 ticks and can persist one page and two words.
    // Let the guest finish that work before checking remount in isolation.
    if crate::fm_enabled(cpu)? {
        irq::advance(cpu, 91)?;
        ensure!(
            !cpu.get_data().nor.is_pending() && crate::fm_enabled(cpu)? && num(cpu, EVENT, 1)? == 0,
            "unexpected guest state after FM startup"
        );
    }
    let writes = cpu.get_data().nor.bus_writes;
    unmount(cpu)?;
    edge(cpu, false)?;
    if let Some(new) = replacement {
        let card = &mut cpu.get_data_mut().devices.card;
        ensure!(card.disk == disk, "card changed before removal");
        disk = new;
        card.disk.clone_from(&disk);
        card.dirty = true;
    }
    edge(cpu, true)?;
    irq::advance(cpu, 1)?;
    ensure!(num(cpu, FS_STATE, 1)? == 0, "premature remount");
    irq::advance(cpu, 1)?;
    let card = &cpu.get_data().devices.card;
    ensure!(
        num(cpu, FS_STATE, 1)? == 2
            && num(cpu, EVENT, 1)? == 0
            && card.identifications == previous + 1,
        "guest did not remount the card"
    );
    ensure!(
        card.disk == disk && cpu.get_data().nor.bus_writes == writes,
        "remount changed the card or settings"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{env, path::PathBuf};

    use super::*;
    use crate::{DspMode, Images, Key, MicKey, Radio};
    use anyhow::Context;

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn remount_preserves_guest_captures() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        for mode in [DspMode::Timeout, DspMode::Reply] {
            let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, mode)?;
            radio.press(Key::Menu)?;
            assert!(radio.remount().is_err());
            radio.press(Key::Menu)?;
            let start = radio.cpu.get_data().devices.ticks;
            radio.remount()?;
            assert_eq!(radio.cpu.get_data().devices.ticks, start + 111);
            radio.assign_capture(MicKey::Pf1)?;
            let first = radio.capture(MicKey::Pf1)?;
            let files = radio.cpu.get_data().devices.card.captures()?;
            assert_eq!(files.len(), 1);
            let ticks = radio.cpu.get_data().devices.ticks;
            radio.remount()?;
            let devices = &radio.cpu.get_data().devices;
            assert_eq!(devices.ticks, ticks + 111);
            assert_eq!(devices.irq_counts.get(&irq::CARD), Some(&4));
            assert_eq!(devices.card.identifications, 3);
            assert_eq!(devices.card.captures()?, files);
            assert_eq!(radio.screen()?.state, View::Home);
            assert_eq!(radio.capture(MicKey::Pf1)?, first);
            assert_eq!(radio.cpu.get_data().devices.card.captures()?.len(), 2);
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn remount_after_enabling_fm() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        for (mode, restart) in [(DspMode::Timeout, false), (DspMode::Reply, true)] {
            let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, mode)?;
            radio.set_fm_mode(true)?;
            if restart {
                radio.reload()?;
            }
            let before = radio.cpu.get_data();
            let disk = before.devices.card.disk.clone();
            let writes = before.nor.bus_writes;
            let transactions = before.nor.transactions;
            radio.remount()?;
            let state = radio.cpu.get_data();
            assert_eq!(state.nor.bus_writes - writes, 141);
            assert_eq!(state.nor.transactions - transactions, 3);
            assert!(state.devices.card.disk == disk, "SD changed during remount");
            assert!(radio.fm_mode()?);
            assert_eq!(radio.screen()?.state, View::Home);
            let nor = state.nor.data.clone();
            radio.remount()?;
            let state = radio.cpu.get_data();
            assert!(state.nor.data == nor, "settings changed on second remount");
            assert!(
                state.devices.card.disk == disk,
                "SD changed on second remount"
            );
            assert!(radio.fm_mode()?);
        }
        Ok(())
    }
}
