// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compare physical TH-D75 tuning observations with the stock V1.03
//! receiver. Input 8 provides the grids we need. Its regional mapping
//! is unknown. Panel actions exercise the firmware without a CAT link.

use super::{check_irqs, num, stock};
use crate::{DspMode, PanelKey, Radio};
use anyhow::Result;

fn change_step(radio: &mut Radio, detents: i16) -> Result<()> {
    radio.tap(PanelKey::Function)?;
    radio.tap(PanelKey::Hash)?;
    radio.turn(detents)?;
    radio.tap(PanelKey::Enter)
}

// K01 1.03.AZM SF/MD writes on band B stored separate RX step and mode
// bytes on MCP page 7. Compare those bytes after using F → # and MODE.
// The live tuning record packs RX (high) and TX (low) in one byte.
fn check_band_b(radio: &Radio, offset: u8, steps: u8, mode: u8) -> Result<()> {
    let tuning = crate::panel::TUNING + 40;
    assert_eq!(num(&radio.cpu, tuning + 8, 1)?, u32::from(steps));
    assert_eq!(num(&radio.cpu, tuning + 9, 1)? >> 4, u32::from(mode));
    let page = radio.cpu.mem_read_as_vec(0xc0c0_0700, 256)?;
    let start = usize::from(offset);
    assert_eq!(
        page.get(start..start + 2),
        Some([steps >> 4, mode].as_slice()),
        "band B settings at page 7 + {offset:#x}"
    );
    assert!(
        radio.cpu.get_data().nor.committed_page(0x80, 7, &page),
        "settings page 7 differs from its active NOR copy"
    );
    check_irqs(radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_band_b_persists_receive_steps_and_modes_by_interval()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    radio.tap(PanelKey::Ab)?;

    // RX 5, 10 and 20 kHz with TX unchanged at 5 kHz.
    radio.tune(145_240)?;
    check_band_b(&radio, 0x30, 0x00, 0)?;
    change_step(&mut radio, 2)?;
    check_band_b(&radio, 0x30, 0x40, 0)?;
    change_step(&mut radio, 3)?;
    check_band_b(&radio, 0x30, 0x70, 0)?;

    // RX 50 and 25 kHz with TX unchanged at 50 kHz.
    radio.tune(180_750)?;
    check_band_b(&radio, 0x34, 0xaa, 0)?;
    change_step(&mut radio, -2)?;
    check_band_b(&radio, 0x34, 0x8a, 0)?;

    // The physical checks covered FM and DV at all three frequencies
    // and USB at 446 MHz. Cycle through all six modes on the panel,
    // then leave a different mode saved for each interval.
    for (khz, offset, steps, saved_mode) in [
        (145_240, 0x30, 0x70, 0),
        (223_020, 0x38, 0x77, 1),
        (446_000, 0x48, 0x08, 4),
    ] {
        radio.tune(khz)?;
        if khz == 446_000 {
            // Match the physical 5 kHz RX grid. This guest retains
            // its default 25 kHz TX step at 446 MHz.
            change_step(&mut radio, -6)?;
        }
        check_band_b(&radio, offset, steps, 0)?;
        for mode in [1, 2, 3, 4, 5, 0].into_iter().chain(1..=saved_mode) {
            radio.tap(PanelKey::Mode)?;
            radio.advance(10)?;
            check_band_b(&radio, offset, steps, mode)?;
        }
    }

    // A cold reload discards the running VFO. Re-enter the interval
    // and check the saved selection, including DV after UP at 223.020.
    radio.reload()?;
    radio.tap(PanelKey::Ab)?;
    for (khz, offset, steps, mode, next) in [
        (145_240, 0x30, 0x70, 0, 145_260_000),
        (180_750, 0x34, 0x8a, 0, 180_775_000),
        (223_020, 0x38, 0x77, 1, 223_040_000),
        (446_000, 0x48, 0x08, 4, 446_005_000),
    ] {
        radio.tune(khz)?;
        check_band_b(&radio, offset, steps, mode)?;
        radio.tap(PanelKey::Up)?;
        assert_eq!(radio.receiver_frequencies()?, [144_000_000, next]);
        check_band_b(&radio, offset, steps, mode)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_off_grid_entry_matches_physical_vfo_rounding()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    // The physical VFO write landed below the requested APRS frequency
    // on the 25 kHz grid. The 5 kHz grid accepted it exactly.
    change_step(&mut radio, 6)?;
    assert!(!radio.try_tune(144_390)?, "25 kHz grid accepted 144.390");
    assert_eq!(radio.receiver_frequencies()?, [144_375_000, 440_000_000]);
    radio.turn(1)?;
    assert_eq!(radio.frequency_hz()?, 144_400_000);
    change_step(&mut radio, -6)?;
    radio.tune(144_390)?;
    assert_eq!(radio.receiver_frequencies()?, [144_390_000, 440_000_000]);
    radio.turn(1)?;
    assert_eq!(radio.frequency_hz()?, 144_395_000);
    check_irqs(&radio);
    Ok(())
}

fn select_band(radio: &mut Radio, band: char) -> Result<()> {
    if radio.active_band()? != band {
        radio.tap(PanelKey::Ab)?;
    }
    assert_eq!(radio.active_band()?, band, "active band {band}");
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_dial_matches_physical_receive_steps_on_both_bands()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    let home = radio.snapshot()?;
    // The K01 1.03.AZM checks used short FQ writes and UP at 223.020.
    // Compare only the start, one RX step up and return. The CAT mode,
    // reverse, TX step and saved-mode side effects are outside this test.
    // Each row gives the band, start in kHz, step selector movement from
    // the default step in that interval, RX step in Hz and the other
    // band's frequency in kHz. Each row restores the boot snapshot and
    // sets the other band explicitly, so rows do not depend on order.
    for (band, khz, detents, step, other_khz) in [
        ('A', 146_900, 0, 5_000, 440_000),
        ('A', 223_000, 0, 20_000, 440_000),
        ('A', 446_000, 0, 25_000, 440_000),
        ('A', 446_000, -3, 12_500, 440_000),
        ('B', 145_240, 0, 5_000, 446_000),
        ('B', 145_240, 2, 10_000, 446_000),
        ('B', 145_240, 5, 20_000, 446_000),
        ('B', 180_750, 0, 50_000, 446_000),
        ('B', 180_750, -2, 25_000, 446_000),
        ('B', 223_020, 0, 20_000, 446_000),
        ('B', 446_000, -6, 5_000, 446_000),
    ] {
        radio.rewind(&home)?;
        let other = if band == 'A' { 'B' } else { 'A' };
        select_band(&mut radio, other)?;
        radio.tune(other_khz)?;
        select_band(&mut radio, band)?;
        radio.tune(khz)?;
        if detents != 0 {
            change_step(&mut radio, detents)?;
        }
        let hz = khz * 1_000;
        let other_hz = other_khz * 1_000;
        let pair = |rx| {
            if band == 'A' {
                [rx, other_hz]
            } else {
                [other_hz, rx]
            }
        };
        assert_eq!(radio.receiver_frequencies()?, pair(hz));
        radio.turn(1)?;
        assert_eq!(radio.receiver_frequencies()?, pair(hz + step));
        radio.turn(-1)?;
        assert_eq!(radio.receiver_frequencies()?, pair(hz));
        check_irqs(&radio);
    }
    Ok(())
}
