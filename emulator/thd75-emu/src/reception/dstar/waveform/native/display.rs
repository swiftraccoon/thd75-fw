// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Native D-STAR call display tests. The stock V1.03 DSP receives the
//! encoded GMSK waveform and the guest renders the decoded callsign.

use super::*;
use crate::{DspMode, HEIGHT, Images, Key, PanelKey, Project, Radio, Screen, View, WIDTH};
use anyhow::{Context, Result};
use std::collections::BTreeMap;

const ARM_HEADER_A: u64 = 0xc23e_3a44;
const ARM_HEADER_B: u64 = 0xc23e_3a6e;
const ARM_UI_A: u64 = 0xc23e_2c30;
const ARM_UI_B: u64 = 0xc23e_2c54;
const ARM_CALL: u64 = 0xc23d_47c4;
const HISTORY: u64 = 0xc0c2_0000;
const HISTORY_BYTES: usize = 128;
const HEADER_BYTES: usize = 41;
const UI_BYTES: usize = 36;
const DIRECT_FIELD: &[u8] = b"DIRECT  DIRECT  CQCQCQ";
const CALLSIGN: &str = "W1AW";
const CALLSIGN_ALT: &str = "W1AX";
const SUFFIX: &str = "D75";
const SUFFIX_DISPLAY: &str = "/D75";
const TEXT: &str = "Hello from the lab!";
const START_BLOCK: u64 = 218;
const HEADER_END_BLOCK: u64 = 555;
const HEADER_DELIVERY_BLOCK: u64 = 557;
const CALL_END_BLOCK: u64 = 585;
const BLOCK_SAMPLES: usize = 24;
const GLYPH_WIDTH: usize = 12;
const GLYPH_HEIGHT: usize = 24;

const fn arm_header(band: Band) -> u64 {
    match band {
        Band::A => ARM_HEADER_A,
        Band::B => ARM_HEADER_B,
    }
}

const fn arm_ui(band: Band) -> u64 {
    match band {
        Band::A => ARM_UI_A,
        Band::B => ARM_UI_B,
    }
}

#[derive(Clone, PartialEq, Eq)]
struct CallScreen {
    origin: (usize, usize),
    prefix: Vec<[u8; 3]>,
    last: Vec<[u8; 3]>,
    suffix: Vec<[u8; 3]>,
}

/// Byte offsets of ink and background pixels within one 12 × 24 glyph cell.
struct Glyph {
    ink: Vec<usize>,
    blank: Vec<usize>,
}

fn feed_to_block(radio: &mut Radio, band: Band, samples: &[i16], target: u64) -> Result<()> {
    let current = radio.dsp_blocks().context("missing DSP block count")?;
    assert!(
        (START_BLOCK..=target).contains(&current),
        "unexpected DSP block {current} before block {target}"
    );
    let start = usize::try_from(current - START_BLOCK)? * BLOCK_SAMPLES;
    let end = usize::try_from(target - START_BLOCK)? * BLOCK_SAMPLES;
    let span = samples.get(start..end).context("short waveform")?;
    band.feed(radio, span)?;
    assert!(
        radio.dsp_blocks() == Some(target),
        "did not reach DSP block {target}"
    );
    Ok(())
}

fn read_screen(radio: &Radio) -> Result<Screen> {
    let screen = radio.screen()?;
    assert!(
        Screen::exported_digest(&screen.rgb, false)? == radio.frame_digest()?,
        "LCD differs from the framebuffer"
    );
    Ok(screen)
}

fn pixel(rgb: &[u8], x: usize, y: usize) -> Result<[u8; 3]> {
    let start = (y * WIDTH + x) * 3;
    let bytes = rgb.get(start..start + 3).context("short LCD")?;
    Ok(bytes.try_into()?)
}

fn space_glyph() -> Glyph {
    let mut blank = Vec::with_capacity(GLYPH_WIDTH * GLYPH_HEIGHT);
    for y in 0..GLYPH_HEIGHT {
        for x in 0..GLYPH_WIDTH {
            blank.push((y * WIDTH + x) * 3);
        }
    }
    Glyph {
        ink: Vec::new(),
        blank,
    }
}

fn glyph(project: &Project, images: &Images, ch: char) -> Result<Glyph> {
    if ch == ' ' {
        return Ok(space_glyph());
    }
    let bits = project.glyph(images, &format!("12_{}", u32::from(ch)))?;
    assert!(
        bits.len() == GLYPH_WIDTH * GLYPH_HEIGHT,
        "unexpected glyph size"
    );
    let mut ink = Vec::new();
    let mut blank = Vec::new();
    for (y, row) in bits.as_chunks::<GLYPH_WIDTH>().0.iter().enumerate() {
        for (x, &bit) in row.iter().enumerate() {
            let offset = (y * WIDTH + x) * 3;
            if bit {
                ink.push(offset);
            } else {
                blank.push(offset);
            }
        }
    }
    Ok(Glyph { ink, blank })
}

fn cell_matches(rgb: &[u8], base: usize, glyph: &Glyph) -> Result<bool> {
    let background = rgb.get(base..base + 3).context("short LCD")?;
    let mut ink: Option<&[u8]> = None;
    for &offset in &glyph.ink {
        let color = rgb
            .get(base + offset..base + offset + 3)
            .context("short LCD")?;
        if color == background {
            return Ok(false);
        }
        match ink {
            None => ink = Some(color),
            Some(expected) if expected != color => return Ok(false),
            Some(_) => {}
        }
    }
    for &offset in &glyph.blank {
        let color = rgb
            .get(base + offset..base + offset + 3)
            .context("short LCD")?;
        if color != background {
            return Ok(false);
        }
    }
    Ok(true)
}

fn find_text(
    rgb: &[u8],
    project: &Project,
    images: &Images,
    text: &str,
) -> Result<Vec<(usize, usize)>> {
    let glyphs = text
        .chars()
        .map(|ch| glyph(project, images, ch))
        .collect::<Result<Vec<_>>>()?;
    let text_width = glyphs.len() * GLYPH_WIDTH;
    assert!(
        text_width <= WIDTH && GLYPH_HEIGHT <= HEIGHT,
        "text does not fit LCD"
    );
    let mut matches = Vec::new();
    for y in 0..=HEIGHT - GLYPH_HEIGHT {
        for x in 0..=WIDTH - text_width {
            let base = (y * WIDTH + x) * 3;
            let mut fits = true;
            for (index, glyph) in glyphs.iter().enumerate() {
                if !cell_matches(rgb, base + index * GLYPH_WIDTH * 3, glyph)? {
                    fits = false;
                    break;
                }
            }
            if fits {
                matches.push((x, y));
            }
        }
    }
    Ok(matches)
}

fn assert_text_once(
    rgb: &[u8],
    project: &Project,
    images: &Images,
    text: &str,
    name: &str,
) -> Result<(usize, usize)> {
    let matches = find_text(rgb, project, images, text)?;
    assert!(
        matches.len() == 1,
        "{name}: expected one {text:?} match, found {matches:?}"
    );
    matches.first().copied().context("missing text match")
}

fn assert_text_absent(
    rgb: &[u8],
    project: &Project,
    images: &Images,
    text: &str,
    name: &str,
) -> Result<()> {
    let matches = find_text(rgb, project, images, text)?;
    assert!(
        matches.is_empty(),
        "{name}: unexpected {text:?} match at {matches:?}"
    );
    Ok(())
}

fn glyph_region(rgb: &[u8], origin: (usize, usize), count: usize) -> Result<Vec<[u8; 3]>> {
    let mut out = Vec::with_capacity(count * GLYPH_WIDTH * GLYPH_HEIGHT);
    for y in origin.1..origin.1 + GLYPH_HEIGHT {
        let start = (y * WIDTH + origin.0) * 3;
        let row = rgb
            .get(start..start + count * GLYPH_WIDTH * 3)
            .context("short LCD")?;
        out.extend_from_slice(row.as_chunks::<3>().0);
    }
    Ok(out)
}

fn inspect_call_screen(
    rgb: &[u8],
    project: &Project,
    images: &Images,
    callsign: &str,
    name: &str,
) -> Result<CallScreen> {
    let origin = assert_text_once(rgb, project, images, callsign, name)?;
    let suffix_origin = assert_text_once(rgb, project, images, SUFFIX_DISPLAY, name)?;
    assert!(
        suffix_origin.1 == origin.1 && suffix_origin.0 > origin.0,
        "{name}: suffix is not on the same line after the callsign"
    );
    let count = callsign.chars().count();
    assert!(count >= 2, "{name}: callsign too short");
    let prefix = glyph_region(rgb, origin, count - 1)?;
    let last_origin = (origin.0 + (count - 1) * GLYPH_WIDTH, origin.1);
    let last = glyph_region(rgb, last_origin, 1)?;
    let suffix = glyph_region(rgb, suffix_origin, SUFFIX_DISPLAY.chars().count())?;
    Ok(CallScreen {
        origin,
        prefix,
        last,
        suffix,
    })
}

fn callsign_field(source: &str) -> Vec<u8> {
    format!("{source:<8}{SUFFIX:<4}").into_bytes()
}

fn setup_radio(band: Band) -> Result<Radio> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    band.receiver(&mut radio)?;
    Ok(radio)
}

fn assert_history_empty(radio: &Radio, callsign: &str, name: &str) -> Result<()> {
    let history = radio.cpu.mem_read_as_vec(HISTORY, HISTORY_BYTES)?;
    assert!(
        !history
            .windows(callsign.len())
            .any(|window| window == callsign.as_bytes()),
        "{name}: callsign in history"
    );
    Ok(())
}

fn assert_arm_state(
    radio: &Radio,
    screen: &Screen,
    band: Band,
    header: &[u8; HEADER_BYTES],
    callsign: &str,
    name: &str,
    expected_sent: u32,
) -> Result<()> {
    let field = callsign_field(callsign);
    let copy = radio.cpu.mem_read_as_vec(arm_header(band), HEADER_BYTES)?;
    assert!(
        copy.as_slice() == header.as_slice(),
        "{name}: ARM header copy differs from encoder header"
    );
    let other = band.other();
    assert!(
        radio
            .cpu
            .mem_read_as_vec(arm_header(other), HEADER_BYTES)?
            .iter()
            .all(|&byte| byte == 0),
        "{name}: opposite ARM header copy changed"
    );
    for (label, address) in [("band UI", arm_ui(band)), ("shared call", ARM_CALL)] {
        let ui = radio.cpu.mem_read_as_vec(address, UI_BYTES)?;
        assert!(
            ui.starts_with(&field),
            "{name}: {label} does not start with the callsign field"
        );
        assert!(
            ui.windows(DIRECT_FIELD.len())
                .any(|window| window == DIRECT_FIELD),
            "{name}: {label} does not show the DIRECT/CQCQCQ metadata"
        );
    }
    let other_ui = radio.cpu.mem_read_as_vec(arm_ui(other), UI_BYTES)?;
    assert!(
        !other_ui
            .windows(field.len())
            .any(|window| window == field.as_slice()),
        "{name}: opposite band UI contains the callsign field"
    );
    assert_history_empty(radio, callsign, name)?;
    assert!(screen.state == View::Home, "{name}: left Home");
    let transfer = radio.telemetry();
    assert!(
        transfer.dsp_replies == 15 && transfer.dsp_sent == expected_sent,
        "{name}: unexpected DSP transfer counts: replies {}, sent {}",
        transfer.dsp_replies,
        transfer.dsp_sent
    );
    check_irqs(radio)
}

fn assert_no_arm_state(
    radio: &Radio,
    screen: &Screen,
    band: Band,
    callsign: &str,
    name: &str,
) -> Result<()> {
    for address in [arm_header(band), arm_header(band.other())] {
        assert!(
            radio
                .cpu
                .mem_read_as_vec(address, HEADER_BYTES)?
                .iter()
                .all(|&byte| byte == 0),
            "{name}: ARM header copy at {address:#010x} is not zero"
        );
    }
    for (label, address) in [("band UI", arm_ui(band)), ("shared call", ARM_CALL)] {
        let ui = radio.cpu.mem_read_as_vec(address, UI_BYTES)?;
        assert!(
            !ui.windows(callsign.len())
                .any(|window| window == callsign.as_bytes()),
            "{name}: {label} contains the callsign without a valid header"
        );
    }
    assert_history_empty(radio, callsign, name)?;
    assert!(
        screen.state == View::Home,
        "{name}: left Home without a valid header"
    );
    check_irqs(radio)
}

fn valid_case(
    band: Band,
    callsign: &str,
    project: &Project,
    images: &Images,
) -> Result<(CallScreen, CallScreen)> {
    let call = DirectCall::with_text(callsign, SUFFIX, TEXT)?;
    let header = call.header_bytes()?;
    let samples = call.waveform(1200)?;
    let mut radio = setup_radio(band)?;
    feed_to_block(&mut radio, band, &samples, HEADER_END_BLOCK)?;
    feed_to_block(&mut radio, band, &samples, HEADER_DELIVERY_BLOCK)?;
    let name = format!("{callsign} {} block {HEADER_DELIVERY_BLOCK}", band.name());
    let screen557 = read_screen(&radio)?;
    assert_arm_state(&radio, &screen557, band, &header, callsign, &name, 32)?;
    let call557 = inspect_call_screen(&screen557.rgb, project, images, callsign, &name)?;
    feed_to_block(&mut radio, band, &samples, CALL_END_BLOCK)?;
    let name = format!("{callsign} {} block {CALL_END_BLOCK}", band.name());
    let screen585 = read_screen(&radio)?;
    // The call-end path sends one more DSP command by block 585.
    assert_arm_state(&radio, &screen585, band, &header, callsign, &name, 33)?;
    let call585 = inspect_call_screen(&screen585.rgb, project, images, callsign, &name)?;
    assert!(
        call585.origin == call557.origin,
        "{name}: callsign moved between blocks {HEADER_DELIVERY_BLOCK} and {CALL_END_BLOCK}"
    );
    assert!(
        call585.prefix == call557.prefix
            && call585.last == call557.last
            && call585.suffix == call557.suffix,
        "{name}: rendered callsign changed between blocks {HEADER_DELIVERY_BLOCK} and {CALL_END_BLOCK}"
    );
    radio.tap(PanelKey::Left)?;
    let home = read_screen(&radio)?;
    assert!(home.state == View::Home, "{name}: Left left Home");
    assert_text_absent(&home.rgb, project, images, callsign, &name)?;
    Ok((call557, call585))
}

fn control_case(
    band: Band,
    label: &str,
    samples: &[i16],
    project: &Project,
    images: &Images,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut radio = setup_radio(band)?;
    let baseline = read_screen(&radio)?;
    assert!(
        baseline.state == View::Home,
        "{label} {}: baseline left Home",
        band.name()
    );
    feed_to_block(&mut radio, band, samples, HEADER_END_BLOCK)?;
    feed_to_block(&mut radio, band, samples, HEADER_DELIVERY_BLOCK)?;
    let name = format!("{label} {} block {HEADER_DELIVERY_BLOCK}", band.name());
    let screen557 = read_screen(&radio)?;
    assert!(
        screen557.rgb == baseline.rgb,
        "{name}: control differs from the Home baseline"
    );
    assert_no_arm_state(&radio, &screen557, band, CALLSIGN, &name)?;
    assert_text_absent(&screen557.rgb, project, images, CALLSIGN, &name)?;
    feed_to_block(&mut radio, band, samples, CALL_END_BLOCK)?;
    let name = format!("{label} {} block {CALL_END_BLOCK}", band.name());
    let screen585 = read_screen(&radio)?;
    assert!(
        screen585.rgb == baseline.rgb,
        "{name}: control differs from the Home baseline"
    );
    assert_no_arm_state(&radio, &screen585, band, CALLSIGN, &name)?;
    assert_text_absent(&screen585.rgb, project, images, CALLSIGN, &name)?;
    Ok((screen557.rgb, screen585.rgb))
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_renders_callsign_glyphs_from_557_through_585()
-> Result<(), Box<dyn std::error::Error>> {
    let images = stock()?;
    let project = Project::default();
    let call = DirectCall::with_text(CALLSIGN, SUFFIX, TEXT)?;
    let damaged = call.invalid_pfcs_waveform(1200)?;
    let silence = vec![0_i16; call.waveform(1200)?.len()];
    let mut screens: BTreeMap<(&str, &str), (CallScreen, CallScreen)> = BTreeMap::new();
    for band in [Band::A, Band::B] {
        for callsign in [CALLSIGN, CALLSIGN_ALT] {
            let pair = valid_case(band, callsign, &project, &images)?;
            assert!(
                screens.insert((band.name(), callsign), pair).is_none(),
                "{}: duplicate screen for {callsign}",
                band.name()
            );
        }
        let first = screens
            .get(&(band.name(), CALLSIGN))
            .context("missing first callsign screen")?;
        let second = screens
            .get(&(band.name(), CALLSIGN_ALT))
            .context("missing second callsign screen")?;
        for (a, b) in [(&first.0, &second.0), (&first.1, &second.1)] {
            assert!(
                a.origin == b.origin,
                "{}: callsigns rendered at different origins",
                band.name()
            );
            assert!(
                a.prefix == b.prefix,
                "{}: shared callsign prefix glyphs differ",
                band.name()
            );
            assert!(
                a.last != b.last,
                "{}: differing callsign glyphs match",
                band.name()
            );
            assert!(
                a.suffix == b.suffix,
                "{}: suffix glyphs differ between callsigns",
                band.name()
            );
        }
        let damaged_screens = control_case(band, "damaged", &damaged, &project, &images)?;
        let silence_screens = control_case(band, "silence", &silence, &project, &images)?;
        assert!(
            damaged_screens == silence_screens,
            "{}: damaged and silence controls differ",
            band.name()
        );
    }
    for callsign in [CALLSIGN, CALLSIGN_ALT] {
        let band_a = screens
            .get(&(Band::A.name(), callsign))
            .context("missing band A screen")?;
        let band_b = screens
            .get(&(Band::B.name(), callsign))
            .context("missing band B screen")?;
        for (a, b) in [(&band_a.0, &band_b.0), (&band_a.1, &band_b.1)] {
            assert!(
                a.origin == b.origin,
                "{callsign}: callsign origin differs between bands"
            );
            assert!(
                a.prefix == b.prefix && a.last == b.last && a.suffix == b.suffix,
                "{callsign}: rendered callsign differs between bands"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_call_display_ui_settings_and_history_panel_path()
-> Result<(), Box<dyn std::error::Error>> {
    let images = stock()?;
    let project = Project::default();
    let call = DirectCall::with_text(CALLSIGN, SUFFIX, TEXT)?;
    let samples = call.waveform(1200)?;
    let mut radio = setup_radio(Band::A)?;
    feed_to_block(&mut radio, Band::A, &samples, HEADER_END_BLOCK)?;
    feed_to_block(&mut radio, Band::A, &samples, CALL_END_BLOCK)?;
    let call_screen = read_screen(&radio)?;
    assert!(call_screen.state == View::Home, "call screen left Home");
    drop(inspect_call_screen(
        &call_screen.rgb,
        &project,
        &images,
        CALLSIGN,
        "ui settings call",
    )?);
    radio.tap(PanelKey::Left)?;
    let home = read_screen(&radio)?;
    assert!(home.state == View::Home, "Left left Home");
    assert_text_absent(&home.rgb, &project, &images, CALLSIGN, "after Left")?;
    radio.select_menu("600")?;
    radio.press(Key::Enter)?;
    let history = read_screen(&radio)?;
    assert!(
        history.state == View::Panel && history.code.as_deref() == Some("600"),
        "RX History panel did not open"
    );
    assert!(
        radio.dsp_blocks() == Some(CALL_END_BLOCK),
        "RX History navigation advanced the DSP"
    );
    let _ = assert_text_once(&history.rgb, &project, &images, "No Data", "RX History")?;
    assert_text_absent(&history.rgb, &project, &images, CALLSIGN, "RX History")?;
    radio.press(Key::Menu)?;
    assert!(
        read_screen(&radio)?.state == View::Home,
        "RX History did not return Home"
    );
    radio.select_menu("919")?;
    radio.press(Key::Enter)?;
    let readout = read_screen(&radio)?;
    assert!(
        readout.state == View::Editor && readout.code.as_deref() == Some("919"),
        "Callsign Readout editor did not open"
    );
    assert!(
        radio.dsp_blocks() == Some(CALL_END_BLOCK),
        "Callsign Readout navigation advanced the DSP"
    );
    let standard = assert_text_once(
        &readout.rgb,
        &project,
        &images,
        "Standard",
        "Callsign Readout",
    )?;
    let phonetics = find_text(&readout.rgb, &project, &images, "Phonetics")?;
    assert!(
        phonetics.len() == 2,
        "Callsign Readout: expected two Phonetics choices, found {phonetics:?}"
    );
    let other = phonetics
        .first()
        .copied()
        .context("missing Phonetics choice")?;
    let standard_bg = pixel(&readout.rgb, standard.0, standard.1)?;
    let other_bg = pixel(&readout.rgb, other.0, other.1)?;
    assert!(
        standard_bg != other_bg,
        "Callsign Readout: Standard is not the highlighted choice"
    );
    radio.cancel_edit()?;
    radio.press(Key::Menu)?;
    assert!(
        read_screen(&radio)?.state == View::Home,
        "Callsign Readout did not return Home"
    );
    assert_history_empty(&radio, CALLSIGN, "after Callsign Readout")?;
    Ok(())
}

#[test]
fn space_glyph_requires_background_pixels() -> Result<(), Box<dyn std::error::Error>> {
    let glyph = space_glyph();
    let mut rgb = vec![0_u8; WIDTH * HEIGHT * 3];
    for y in 0..GLYPH_HEIGHT {
        for x in 0..GLYPH_WIDTH {
            let start = (y * WIDTH + x) * 3;
            rgb.get_mut(start..start + 3)
                .context("short LCD")?
                .copy_from_slice(&[0x10, 0x20, 0x30]);
        }
    }
    assert!(
        cell_matches(&rgb, 0, &glyph)?,
        "uniform space cell should match"
    );
    let offset = (5 * WIDTH + 5) * 3;
    rgb.get_mut(offset..offset + 3)
        .context("short LCD")?
        .copy_from_slice(&[0xff, 0xff, 0xff]);
    assert!(
        !cell_matches(&rgb, 0, &glyph)?,
        "space cell with an ink pixel should not match"
    );
    Ok(())
}
