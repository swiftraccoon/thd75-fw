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
    ensure!(
        num(cpu, EVENT, 1)? == 0 && num(cpu, FS_STATE, 1)? == 2 && num(cpu, PRESENT, 1)? == 1,
        "remount requires a mounted card at Home"
    );
    let before = &cpu.get_data().devices.card;
    let previous = before.identifications;
    let disk = before.disk.clone();
    let writes = cpu.get_data().nor.bus_writes;
    unmount(cpu)?;
    edge(cpu, false)?;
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
    fn remount_preserves_guest_captures() -> Result<()> {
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
}
