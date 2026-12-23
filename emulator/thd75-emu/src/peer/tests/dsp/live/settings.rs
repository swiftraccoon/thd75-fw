// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Startup with settings other than the factory defaults.

use super::{DspMode, Key, MIRROR, Radio, View, check_irqs, num, stock};
use crate::startup;
use anyhow::{Context as _, Result};

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_status_replaces_an_existing_settings_page_once()
-> Result<(), Box<dyn std::error::Error>> {
    let images = stock()?;
    let mut settings = startup::defaults(&images)?;
    // On input 0, the factory image leaves slot 0x29 of bank 0x84
    // unused. Give page E3 unrelated data without recording a status.
    let tag = settings.get_mut(0x20052..0x20054).context("page tag")?;
    assert_eq!(tag, [0xff; 2]);
    tag.copy_from_slice(&[0x3f, 0xe3]);
    let page = settings.get_mut(0x22900..0x22a00).context("page E3")?;
    assert_eq!(page, [0xff; 256]);
    *page.first_mut().context("missing first byte")? = 0x5a;
    let mut expected = [0xff; 256];
    expected[0] = 0x5a;
    expected[0xee] = 1;

    for (programs, writes) in [(4, 145), (0, 0)] {
        let cpu = startup::cold_start(&images, settings, None, DspMode::Firmware)?;
        let nor = &cpu.get_data().nor;
        assert_eq!((nor.transactions, nor.bus_writes), (programs, writes));
        assert_eq!(nor.active_page(0x84, 0xe3)?, Some(&expected));
        assert_eq!(num(&cpu, MIRROR, 1)?, 1);
        assert_eq!(cpu.get_data().devices.dsp_timeouts, 0);
        settings = nor.data.clone();
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_restarts_with_built_in_gps_off_and_on() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    for enabled in [0, 1] {
        radio.select_menu("400")?;
        for key in [Key::Enter, Key::Down, Key::Enter, Key::Menu] {
            radio.press(key)?;
        }
        radio.reload()?;
        assert_eq!(radio.screen()?.state, View::Home);
        assert_eq!(num(&radio.cpu, 0xc0c0_1100, 1)?, enabled);
        assert_eq!(radio.telemetry().uart_transfers, [25, enabled]);
        assert_eq!(radio.telemetry().uart_bytes, [74, 10 * u64::from(enabled)]);
        radio.advance(10)?;
        assert_eq!(radio.dsp_blocks(), Some(200));
        assert_eq!(radio.telemetry().dsp_sent, 30);
        assert_eq!(radio.telemetry().dsp_replies, 8);
        check_irqs(&radio);
    }
    Ok(())
}
