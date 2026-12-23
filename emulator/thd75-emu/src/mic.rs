// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Simulated microphone PF and PTT inputs and guest-generated SD screenshots.

use anyhow::{Context, Result, bail, ensure};
use unicorn_engine::RegisterARM as Arm;

use crate::display::{self, HEIGHT, WIDTH};
use crate::machine::{Cpu, current, num, watch, word};
use crate::{DspMode, MicKey, PttState, Radio, View, devices, input, irq, peer};

// GPIO table 0xC0072230 entry 8 resolves to GP0[7]. Task 12 uses the
// descriptor at 0xC0192928 to debounce both edges. At Home the falling
// edge keys the transmitter and the same pin cancels a text editor.
const PTT_BIT: u32 = 1 << 7;

const SLOTS: u64 = 0xc0c0_107a;
const EVENT: u64 = 0xc23e_5628;
const TITLE: u64 = 0xc23e_207c;
const CURSOR: u64 = 0xc23e_525c;
const MOUNT: u64 = 0xc23e_5b39;
const ACTIVE: u64 = 0xc23e_5d64;
const SAMPLE: u64 = 0xc23e_41ec;
const STAGING: u64 = 0xc340_0000;
const HEADER: usize = 54;
const LENGTH: usize = HEADER + WIDTH * HEIGHT * 3;

#[derive(Clone, Default)]
pub(crate) struct Mic {
    pub(crate) transfers: u32,
    edges: Vec<(u64, u64)>,
    frame: Option<Vec<u8>>,
    recording: bool,
}

pub(crate) fn install(cpu: &mut Cpu<'_>) -> Result<()> {
    let _ = peer::monitor_dma(cpu)?;
    let _ = watch(cpu, 0xc00d_2efc, |cpu| {
        if cpu.get_data().devices.mic.recording {
            ensure!(current(cpu)? == 22, "unexpected microphone event sender");
            let edge = (cpu.reg_read(Arm::R0)?, cpu.reg_read(Arm::R1)?);
            cpu.get_data_mut().devices.mic.edges.push(edge);
        }
        Ok(())
    })?;
    let _ = watch(cpu, 0xc007_e7d0, |cpu| {
        if cpu.get_data().devices.mic.recording {
            ensure!(current(cpu)? == 6, "unexpected BMP writer task");
            let frame = display::frame(cpu)?;
            let previous = cpu.get_data_mut().devices.mic.frame.replace(frame);
            ensure!(previous.is_none(), "multiple screenshots during one press");
        }
        Ok(())
    })?;
    Ok(())
}

/// The two front-panel slots precede Mic PF1 through PF3 in the settings table.
pub(crate) fn assigned(cpu: &Cpu<'_>, key: MicKey) -> Result<bool> {
    Ok(num(cpu, SLOTS + 2 + u64::from(key as u8), 1)? == 31)
}

impl Radio {
    /// Press or release the simulated PTT key at Home.
    ///
    /// The firmware debounces `GP0[7]` and sends its transmit configuration
    /// sequence to the DSP. Microphone modulation remains unverified. Advance
    /// guest ticks with [`Radio::advance`] after both a press and a release so
    /// the firmware processes the transition and arms the opposite edge.
    ///
    /// # Errors
    ///
    /// Requires [`DspMode::Firmware`] and [`View::Home`]. Rejects a repeated
    /// press or release, an unarmed GPIO edge, an unexpected low half of the
    /// shared interrupt latch, unreadable guest state, and IRQ 42 delivery or
    /// acknowledgment failures.
    ///
    /// A failure before the GPIO write leaves the pin, latch and edges
    /// unchanged. If the latch write fails after the GPIO write, the pin is
    /// restored. If IRQ delivery fails, the pin is restored when the edge is
    /// still armed and the latch is restored. If the acknowledgment check
    /// fails after IRQ delivery, the pin remains at the new level and the
    /// latch is restored. The edge may already be consumed. A failed restore
    /// is reported together with the earlier error.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use thd75_emu::{DspMode, PttState, Radio};
    ///
    /// # fn main() -> anyhow::Result<()> {
    /// let mut radio = Radio::open(Path::new("stock"), None, None, DspMode::Firmware, None)?;
    /// radio.set_ptt(PttState::Down)?;
    /// radio.advance(4)?;
    /// radio.set_ptt(PttState::Up)?;
    /// radio.advance(4)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_ptt(&mut self, state: PttState) -> Result<()> {
        ensure!(self.dsp == DspMode::Firmware, "PTT requires DSP firmware");
        ptt(&mut self.cpu, state)
    }
}

fn ptt(cpu: &mut Cpu<'_>, state: PttState) -> Result<()> {
    let down = state == PttState::Down;
    ensure!(
        display::navigation(cpu)?.0 == View::Home,
        "PTT requires Home"
    );
    let pins = num(cpu, devices::GPIO_IN, 4)?;
    ensure!(
        (pins & PTT_BIT != 0) == down,
        if down {
            "PTT is already down"
        } else {
            "PTT is already up"
        }
    );
    let armed = |cpu: &Cpu<'_>| {
        let edges = &cpu.get_data().devices.bank0;
        (if down { edges.falling } else { edges.rising }) & PTT_BIT != 0
    };
    ensure!(armed(cpu), "PTT edge not armed");
    let latch = num(cpu, input::SHARED_LATCH, 4)?;
    ensure!(
        latch.trailing_zeros() >= 16,
        "unexpected PTT interrupt latch"
    );
    input::preflight_irq(cpu, input::SHARED_IRQ)?;
    word(cpu, devices::GPIO_IN, pins ^ PTT_BIT)?;
    if let Err(error) = word(cpu, input::SHARED_LATCH, latch | PTT_BIT) {
        let restored = word(cpu, devices::GPIO_IN, pins);
        return input::combine(Err(error), restored, "restore PTT GPIO");
    }
    let delivered = irq::deliver(cpu, input::SHARED_IRQ);
    let delivered_ok = delivered.is_ok();
    let outcome = delivered.and_then(|()| {
        ensure!(!armed(cpu), "PTT edge not acknowledged");
        Ok(())
    });
    let restore_pin = !delivered_ok && armed(cpu);
    let pin_restored = if restore_pin {
        word(cpu, devices::GPIO_IN, pins)
    } else {
        Ok(())
    };
    let latch_restored = word(cpu, input::SHARED_LATCH, latch);
    let outcome = input::combine(outcome, pin_restored, "restore PTT GPIO");
    input::combine(outcome, latch_restored, "restore PTT interrupt latch")
}

fn tap(cpu: &mut Cpu<'_>, scan: u8, event: u32) -> Result<()> {
    cpu.get_data_mut().display = display::Display::default();
    devices::scan(cpu, scan)?;
    ensure!(
        num(cpu, EVENT, 1)? == event,
        "unexpected screen after scan {scan:#x}"
    );
    Ok(())
}

/// Use the guest's 942, 943 or 944 menu to save Screen Capture in virtual NOR.
pub(crate) fn assign(cpu: &mut Cpu<'_>, key: MicKey) -> Result<()> {
    ensure!(num(cpu, EVENT, 1)? == 0, "assign microphone keys from Home");
    if assigned(cpu, key)? {
        return Ok(());
    }
    let index = key as u8;
    let mut slots = [0; 6];
    cpu.mem_read(SLOTS, &mut slots)?;
    let slot = slots
        .get_mut(2 + usize::from(index))
        .context("missing microphone slot")?;
    *slot = 31;
    let before = cpu.get_data().nor.activity();
    // Keypad scan codes for the last digit of menu 942, 943 or 944.
    let digit = match key {
        MicKey::Pf1 => 0x13,
        MicKey::Pf2 => 0x23,
        MicKey::Pf3 => 0x02,
    };
    for (scan, event) in [(0x32, 1), (0x21, 2), (0x02, 2), (digit, 3)] {
        tap(cpu, scan, event)?;
    }
    // A saved profile may start with any valid choice highlighted. In
    // 942–944 the Screen Capture entry is row 27, stored as function 31.
    let mut cursor = [0; 3];
    cpu.mem_read(CURSOR, &mut cursor)?;
    let [list, row, original] = cursor;
    ensure!(
        num(cpu, TITLE, 2)? == 197 + u32::from(index) && list == 107 + index && row == original,
        "unexpected microphone choice list"
    );
    // Disabled functions are skipped. For example, the factory list moves
    // directly from row 25 to row 27 when Down is pressed.
    let mut current = u32::from(row);
    while current != 27 {
        tap(cpu, if current < 27 { 0x42 } else { 0x43 }, 3)?;
        let next = num(cpu, CURSOR + 1, 1)?;
        ensure!(
            next.abs_diff(27) < current.abs_diff(27),
            "microphone choice moved away from Screen Capture"
        );
        current = next;
    }
    tap(cpu, 0x40, 2)?;
    tap(cpu, 0x32, 0)?;
    let nor = &cpu.get_data().nor;
    ensure!(
        !nor.is_pending() && nor.replaced_page(before) && cpu.mem_read_as_vec(SLOTS, 6)? == slots,
        "microphone assignment did not commit"
    );
    Ok(())
}

pub(crate) fn drain(cpu: &mut Cpu<'_>, sample: u8) -> Result<()> {
    for _ in 0..24 {
        if num(cpu, peer::BUS, 1)? != 2 {
            break;
        }
        match num(cpu, peer::REQUEST, 2)? {
            1 => peer::complete(cpu, None, sample)?,
            5 => peer::complete(cpu, Some(&peer::SETUP), sample)?,
            17 => {
                peer::complete(cpu, Some(peer::SAMPLE_REQUEST.as_flattened()), sample)?;
                ensure!(
                    num(cpu, SAMPLE, 4)? == u32::from(sample),
                    "sample did not reach guest"
                );
            }
            n => bail!("unexpected microphone transfer length {n}"),
        }
    }
    ensure!(num(cpu, peer::BUS, 1)? == 1, "microphone bus still busy");
    Ok(())
}

pub(crate) fn cycle(cpu: &mut Cpu<'_>, sample: u8, step: usize) -> Result<()> {
    drain(cpu, sample)?;
    irq::deliver(cpu, 76)?;
    if step.is_multiple_of(4) {
        irq::system_tick(cpu)?;
    }
    Ok(())
}

/// Each simulated clock services pending guest DMA requests first. The guest
/// consumes channel 2 and debounces both the press and the release.
fn edge(cpu: &mut Cpu<'_>, sample: u8, target: u8) -> Result<()> {
    for step in 0..80 {
        cycle(cpu, sample, step)?;
        if num(cpu, ACTIVE, 1)? == u32::from(target) {
            return Ok(());
        }
    }
    bail!("microphone sample {sample} did not produce edge {target}")
}

fn bitmap_pixels(bitmap: &[u8]) -> Result<&[u8]> {
    ensure!(bitmap.len() == LENGTH, "invalid capture length");
    let (header, data) = bitmap
        .split_first_chunk::<HEADER>()
        .context("missing BMP header")?;
    ensure!(
        &header[..2] == b"BM"
            && header[2..6] == u32::try_from(LENGTH)?.to_le_bytes()
            && header[10..14] == u32::try_from(HEADER)?.to_le_bytes()
            && header[14..18] == 40u32.to_le_bytes()
            && header[18..22] == u32::try_from(WIDTH)?.to_le_bytes()
            && header[22..26] == u32::try_from(HEIGHT)?.to_le_bytes()
            && header[26..34] == [1, 0, 24, 0, 0, 0, 0, 0]
            && header[34..38] == u32::try_from(data.len())?.to_le_bytes(),
        "invalid guest BMP header"
    );
    Ok(data)
}

/// Expand the same shifted components used by the V1.03 writer. Reject
/// arbitrary desktop BMPs with a different color encoding.
pub(crate) fn decode(bitmap: &[u8]) -> Result<Vec<u8>> {
    let data = bitmap_pixels(bitmap)?;
    let mut frame = Vec::with_capacity(WIDTH * HEIGHT * 2);
    for row in data.as_chunks::<{ WIDTH * 3 }>().0.iter().rev() {
        for &[b, g, r] in row.as_chunks::<3>().0 {
            ensure!(
                b.is_multiple_of(8) && g.is_multiple_of(4) && r.is_multiple_of(8),
                "expected a V1.03 RGB565 capture"
            );
            let px = u16::from(b >> 3) | (u16::from(g >> 2) << 5) | (u16::from(r >> 3) << 11);
            frame.extend(px.to_le_bytes());
        }
    }
    Ok(frame)
}

/// The stock BMP writer shifts RGB565 components left without rescaling.
fn verify(frame: &[u8], bitmap: &[u8]) -> Result<()> {
    ensure!(
        frame.len() == WIDTH * HEIGHT * 2 && bitmap.len() == LENGTH,
        "invalid frame size"
    );
    let data = bitmap_pixels(bitmap)?;
    let rows = frame.as_chunks::<{ WIDTH * 2 }>().0;
    let pixels = rows.iter().rev().flat_map(|row| row.as_chunks::<2>().0);
    for (pair, actual) in pixels.zip(data.as_chunks::<3>().0) {
        let px = u16::from_le_bytes(*pair);
        let wanted = [
            u8::try_from(px & 31)? << 3,
            u8::try_from((px >> 5) & 63)? << 2,
            u8::try_from(px >> 11)? << 3,
        ];
        ensure!(*actual == wanted, "capture differs from the displayed LCD");
    }
    Ok(())
}

/// Return bytes read from the new file on the virtual card. No host file IO.
pub(crate) fn capture(cpu: &mut Cpu<'_>, key: MicKey) -> Result<Vec<u8>> {
    ensure!(
        assigned(cpu, key)?,
        "assign Screen Capture to the microphone key first"
    );
    let state = num(cpu, EVENT, 1)?;
    ensure!(
        matches!(state, 0..=6 | 8 | 32 | 36 | 68..=71)
            && num(cpu, MOUNT, 1)? == 2
            && num(cpu, ACTIVE, 1)? == 255,
        "screen, card or microphone not ready"
    );
    let frame = display::frame(cpu)?;
    let title = num(cpu, TITLE, 2)?;
    let cursor = cpu.mem_read_as_vec(CURSOR, 3)?;
    let writes = cpu.get_data().nor.bus_writes;
    let before = cpu.get_data().devices.card.captures()?;
    let mic = &mut cpu.get_data_mut().devices.mic;
    mic.frame = None;
    mic.edges.clear();
    mic.recording = true;
    // Synthetic ADC values inside each key's detection band. A sample of
    // 255 returns the input to idle on release.
    let sample = match key {
        MicKey::Pf1 => 64,
        MicKey::Pf2 => 101,
        MicKey::Pf3 => 140,
    };
    let ident = 22 + key as u8;
    let result = edge(cpu, sample, ident).and_then(|()| {
        ensure!(
            cpu.get_data().devices.mic.frame.is_some(),
            "no BMP on microphone press"
        );
        edge(cpu, 255, 255)
    });
    cpu.get_data_mut().devices.mic.recording = false;
    result?;
    let mic = &cpu.get_data().devices.mic;
    let id = u64::from(ident);
    ensure!(
        mic.edges == [(id, 1), (id, 0)],
        "unexpected microphone events"
    );
    // Home indicators can change while the firmware debounces the
    // microphone. Compare the BMP to the LCD at the actual writer call.
    let captured = mic.frame.as_deref().context("missing captured frame")?;
    if state != 0 {
        ensure!(captured == frame, "LCD changed before BMP write");
    }
    ensure!(
        display::frame(cpu)? == captured,
        "LCD changed on microphone release"
    );
    ensure!(num(cpu, TITLE, 2)? == title, "capture changed title");
    ensure!(
        cpu.mem_read_as_vec(CURSOR, 3)? == cursor,
        "capture changed cursor"
    );
    ensure!(num(cpu, EVENT, 1)? == state, "capture changed view");
    ensure!(num(cpu, MOUNT, 1)? == 2, "card detached during capture");
    ensure!(
        cpu.get_data().nor.bus_writes == writes,
        "capture changed settings"
    );
    let mut after = cpu.get_data().devices.card.captures()?;
    for (name, contents) in before {
        ensure!(
            after.remove(&name) == Some(contents),
            "prior capture changed"
        );
    }
    ensure!(after.len() == 1, "expected one new SD capture");
    let bitmap = after.into_values().next().context("missing capture")?;
    verify(captured, &bitmap)?;
    ensure!(
        cpu.mem_read_as_vec(STAGING, LENGTH)? == bitmap,
        "staged BMP differs from SD"
    );
    Ok(bitmap)
}

#[cfg(test)]
mod tests {
    use std::{env, path::PathBuf};

    use super::*;
    use crate::images::digest;
    use crate::{DspMode, Images, Key, Radio, View};

    #[test]
    fn bmp_matches_bottom_up_bgr_and_pixel_depth() -> Result<(), Box<dyn std::error::Error>> {
        let mut frame = vec![0; WIDTH * HEIGHT * 2];
        let rows = frame.as_chunks_mut::<{ WIDTH * 2 }>().0;
        rows.first_mut().context("first LCD row")?[..2].copy_from_slice(&0xf800u16.to_le_bytes());
        rows.last_mut().context("last LCD row")?[..2].copy_from_slice(&0x07ffu16.to_le_bytes());
        let mut bitmap = vec![0; LENGTH];
        let (header, data) = bitmap
            .split_first_chunk_mut::<HEADER>()
            .context("BMP header")?;
        header[..2].copy_from_slice(b"BM");
        for (offset, number) in [
            (2, LENGTH),
            (10, 54),
            (14, 40),
            (18, WIDTH),
            (22, HEIGHT),
            (34, LENGTH - 54),
        ] {
            header
                .get_mut(offset..offset + 4)
                .context("BMP field")?
                .copy_from_slice(&u32::try_from(number)?.to_le_bytes());
        }
        header[26] = 1;
        header[28] = 24;
        let rows = data.as_chunks_mut::<{ WIDTH * 3 }>().0;
        rows.first_mut().context("first BMP row")?[..3].copy_from_slice(&[248, 252, 0]);
        rows.last_mut().context("last BMP row")?[2] = 248;
        verify(&frame, &bitmap)?;
        assert_eq!(decode(&bitmap)?, frame);
        *bitmap.get_mut(HEADER).context("first BMP byte")? = 255;
        assert!(verify(&frame, &bitmap).is_err());
        bitmap.truncate(HEADER);
        assert!(verify(&frame, &bitmap).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn guest_card_screenshots() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        for mode in [DspMode::Timeout, DspMode::Reply] {
            let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, mode)?;
            assert!(radio.capture(MicKey::Pf1).is_err());
            for key in MicKey::ALL {
                radio.assign_capture(key)?;
                radio.assign_capture(key)?;
                assert!(radio.assigned(key)?);
            }
            assert_eq!(radio.cpu.get_data().nor.bus_writes, 435);
            let hashes = [
                "8bb746c415bf5f39443e5be8157e31c38d3b74d2dd724831bf3f675710f59fda",
                "5c63b2fb1fd781f3d295f6b52bdc9197247bfa905e3652c311072a2bdf9c0b4c",
                "eaf66aa0250c958a36af58ada81a63f0c6955c4f19d513559c5c7f4f44b72d91",
            ];
            for (key, hash) in MicKey::ALL.into_iter().zip(hashes) {
                let mut bmp = radio.capture(key)?;
                assert_eq!(
                    digest(&bmp),
                    "101a3743e01c46da73c9b64c6335085d8adb92440c9b570f35a1415cd2344994"
                );
                assert_eq!(digest(&radio.cpu.get_data().devices.card.disk), hash);
                *bmp.last_mut().context("empty guest BMP")? ^= 1;
                assert!(verify(&display::frame(&radio.cpu)?, &bmp).is_err());
            }
            let old = radio.cpu.get_data().devices.card.captures()?;
            assert_eq!(old.len(), 3);
            radio.reload()?;
            assert_eq!(radio.cpu.get_data().devices.card.captures()?, old);
            for key in MicKey::ALL {
                assert!(radio.assigned(key)?);
            }
            let home = radio.capture(MicKey::Pf1)?;
            assert_eq!(
                digest(&radio.cpu.get_data().devices.card.disk),
                "c4df5cfe9b9512949da4780890320f0353fda857d84eb298a912d386436c4cdd"
            );
            for (key, view) in [
                (Key::Menu, View::Grid),
                (Key::Enter, View::Group),
                (Key::Enter, View::Item),
            ] {
                radio.press(key)?;
                let before = radio.screen()?;
                assert_eq!(before.state, view);
                assert!(radio.assign_capture(MicKey::Pf1).is_err());
                let image = radio.capture(MicKey::Pf1)?;
                assert_ne!(image, home);
                let after = radio.screen()?;
                assert_eq!(before.code, after.code);
                assert_eq!(before.state, after.state);
                assert_eq!(before.can_enter, after.can_enter);
            }
            assert_eq!(radio.cpu.get_data().devices.card.captures()?.len(), 7);
            assert_eq!(radio.cpu.get_data().nor.bus_writes, 0);
        }
        Ok(())
    }
}
