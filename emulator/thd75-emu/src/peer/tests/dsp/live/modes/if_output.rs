// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Menu 102 selects the USB output source in single-band B operation.
//! The editor lists AF (default), IF and Detect. All three choices use
//! serial TX column 0 (lane 6); the other three lanes stay zero. AF and
//! Detect follow the squelch and are silent without a carrier when the
//! squelch is closed, while IF is present with or without a carrier.
//! The guest IF output is a low-level baseband residual rather than a
//! 12 kHz IF signal. Column 0 is the DSP serial stream, not a claim about
//! a physical USB endpoint.

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::{env, fs};

use super::super::{check_irqs, stock};
use crate::machine::num;
use crate::{DspMode, Key, PanelKey, Radio, Snapshot, View, dsp};
use anyhow::{Context as _, Result, ensure};

/// Menu 102's saved choice in the guest settings mirror.
const USB_OUT_SETTING: u64 = 0xc0c0_1002;
const TONE_HZ: f64 = 1100.0;
const REPEATER_LIST_PATH: &str = "/KENWOOD/TH-D75/SETTINGS/RPT_LIST/TEST.tsv";
const REPEATER_HEADER: &str = concat!(
    "\u{feff}Wn\tWorld Region\tCn\tCountry\tGn\tGroup\tCallsign\tGateway\tLockout\t",
    "Name\tSub Name\tFrequency\tShift\tOffset\tMode\tUplink Tone\tDownlink Tone\t",
    "Position\tLat DD\tLat MM.mm\tN/S\tLon DDD\tLon MM.mm\tE/W\tTime Zone\t",
    "TH-D74A\tTH-D74E\tTH-D74\tAux 1\tAux 2\tAux 3\r\n",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbOutput {
    Af,
    If,
    Detect,
}

impl UsbOutput {
    const ALL: [Self; 3] = [Self::Af, Self::If, Self::Detect];

    const fn index(self) -> usize {
        match self {
            Self::Af => 0,
            Self::If => 1,
            Self::Detect => 2,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Af => "AF",
            Self::If => "IF",
            Self::Detect => "Detect",
        }
    }

    const fn carrier_independent(self) -> bool {
        matches!(self, Self::If)
    }
}

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Result<Self> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let path = env::temp_dir().join(format!("thd75-menu-102-{}-{nonce}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn enter_single_band_b(radio: &mut Radio) -> Result<()> {
    for key in [PanelKey::Ab, PanelKey::Function, PanelKey::Ab] {
        radio.tap(key)?;
    }
    assert_eq!(radio.active_band()?, 'B', "single-band B active");
    assert_eq!(
        radio.frequency_hz()?,
        430_000_000,
        "single-band B frequency"
    );
    assert_eq!(radio.screen()?.state, View::Home, "single-band B Home");
    Ok(())
}

fn single_band_b() -> Result<Radio> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(0)?, DspMode::Firmware)?;
    enter_single_band_b(&mut radio)?;
    Ok(radio)
}

fn open_profile_radio(profile: &Path, dsp: DspMode) -> Result<Radio> {
    let sections = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Radio::open(&sections, boot.as_deref(), None, dsp, Some(profile))
}

fn repeater_list(rows: &str) -> Vec<u8> {
    REPEATER_HEADER
        .encode_utf16()
        .chain(rows.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn physical_equivalent_receiver() -> Result<Radio> {
    let list = repeater_list(concat!(
        "1\tTest\t1\tLab\t1\tBench\tN0CALL B\tN0CALL G\tOff\tAzureTest\tRoom1\t",
        "442.9625\t-\t5\tDigital\tOff\tOff\tInvalid\t0\t0\tN\t0\t0\tE\t+00:00\tOn\tOff\tOff\tZZZ\tLAB\t\r\n",
    ));
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    radio.sd_import(REPEATER_LIST_PATH, &list)?;
    radio.select_menu("812")?;
    for _ in 0..3 {
        radio.tap(PanelKey::Enter)?;
    }
    assert!(
        crate::card::restart_prompt(&radio.cpu)?,
        "guest declined repeater list"
    );
    radio.tap(PanelKey::Ab)?;
    let screen = radio.screen()?;
    assert_eq!(screen.state, View::Home, "after import restart: {screen:?}");
    radio.select_menu("930")?;
    radio.press(Key::Enter)?;
    radio.press(Key::Down)?;
    radio.save_edit()?;
    radio.press(Key::Menu)?;
    radio.advance(400)?;
    radio.connect_virtual_peer()?;
    radio.select_menu("400")?;
    radio.press(Key::Enter)?;
    radio.press(Key::Down)?;
    radio.save_edit()?;
    radio.press(Key::Menu)?;
    radio.tune(146_940)?;
    for _ in 0..2 {
        radio.tap(PanelKey::Function)?;
        radio.tap(PanelKey::Menu)?;
    }
    radio.tap(PanelKey::Function)?;
    radio.tap(PanelKey::Digit(7))?;
    radio.tap(PanelKey::Digit(7))?;
    radio.tune(162_425)?;
    for _ in 0..2 {
        radio.tap(PanelKey::Function)?;
        radio.tap(PanelKey::Menu)?;
    }
    radio.tap(PanelKey::Mode)?;
    radio.tap(PanelKey::Function)?;
    radio.tap(PanelKey::Mode)?;
    radio.tap(PanelKey::Digit(5))?;
    radio.hold(PanelKey::Up, 120)?;
    radio.turn(3)?;
    radio.tap(PanelKey::Enter)?;
    radio.tap(PanelKey::Enter)?;
    assert_eq!(radio.active_band()?, 'A', "DR band A active");
    assert_eq!(
        radio.receiver_frequencies()?,
        [442_962_500, 440_000_000],
        "DR frequency"
    );
    radio.tap(PanelKey::Ab)?;
    radio.tune(145_240)?;
    radio.tap(PanelKey::Function)?;
    radio.tap(PanelKey::Monitor)?;
    radio.turn(-2)?;
    radio.tap(PanelKey::Enter)?;
    radio.tap(PanelKey::Function)?;
    radio.tap(PanelKey::Ab)?;
    assert_eq!(radio.active_band()?, 'B', "single-band B active");
    assert_eq!(radio.frequency_hz()?, 145_240_000, "band B frequency");
    Ok(radio)
}

fn assert_physical_receiver(radio: &Radio) -> Result<()> {
    assert_eq!(
        radio.receiver_frequencies()?,
        [442_962_500, 145_240_000],
        "CAT frequencies"
    );
    assert_eq!(radio.active_band()?, 'B', "active band B");
    assert_eq!(
        radio.screen()?.state,
        View::Home,
        "Home after single-band B"
    );
    let tune_a = radio.cpu.mem_read_as_vec(0xc23e_3700, 40)?;
    let tune_b = radio.cpu.mem_read_as_vec(0xc23e_3728, 40)?;
    assert_eq!(
        tune_a.get(9).copied().map(|b| b >> 4),
        Some(7),
        "band A DR mode"
    );
    assert_eq!(
        tune_b.get(9).copied().map(|b| b >> 4),
        Some(0),
        "band B FM mode"
    );
    assert_eq!(tune_a.get(8).copied(), Some(0), "band A 5 kHz step");
    assert_eq!(tune_b.get(8).copied(), Some(0), "band B 5 kHz step");
    assert_eq!(num(&radio.cpu, 0xc23e_204b, 1)?, 2, "band A squelch 2");
    assert_eq!(num(&radio.cpu, 0xc23e_205b, 1)?, 0, "band B squelch 0");
    assert_eq!(num(&radio.cpu, 0xc23e_2043, 1)?, 2, "band A DR selection");
    assert_eq!(num(&radio.cpu, 0xc23e_2053, 1)?, 0, "band B VFO selection");
    assert_eq!(num(&radio.cpu, 0xc221_4abc, 1)?, 0, "guest AG default 0");
    assert_eq!(
        radio.squelch_open()?,
        [false, true],
        "SQ 0 opens B without carrier"
    );
    Ok(())
}

fn assert_menu_102_label(radio: &Radio) -> Result<()> {
    let entry = radio
        .menu_catalog()?
        .into_iter()
        .find(|entry| entry.code == "102")
        .context("missing menu 102")?;
    assert_eq!(entry.label, "USB Out Select", "menu 102 label");
    Ok(())
}

fn save_menu_102_choice(radio: &mut Radio, choice: UsbOutput) -> Result<String> {
    radio.select_menu("102")?;
    assert_eq!(radio.screen()?.state, View::Item, "menu 102 item");
    assert_eq!(
        radio.screen()?.code.as_deref(),
        Some("102"),
        "menu 102 code"
    );
    assert!(
        radio.screen()?.can_enter,
        "menu 102 unavailable in single-band B"
    );
    radio.press(Key::Enter)?;
    assert_eq!(radio.screen()?.state, View::Editor, "menu 102 editor");
    for _ in 0..choice.index() {
        radio.press(Key::Down)?;
    }
    let editor = radio.frame_digest()?;
    radio.press(Key::Enter)?;
    assert_eq!(radio.screen()?.state, View::Item, "menu 102 saved item");
    radio.press(Key::Menu)?;
    assert_eq!(radio.screen()?.state, View::Home, "menu 102 Home");
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        u32::try_from(choice.index())?,
        "menu 102 saved setting for {}",
        choice.label()
    );
    Ok(editor)
}

fn select_usb_output(radio: &mut Radio, choice: UsbOutput) -> Result<String> {
    drop(save_menu_102_choice(radio, choice)?);
    radio.frame_digest()
}

fn tone_input(bank: u32, hz: f64) -> [u32; 144] {
    let step = TAU / f64::from(dsp::Block::PCM_RATE);
    let mut input = [0; 144];
    for (i, row) in (0..).zip(input.as_chunks_mut::<6>().0) {
        let phase = step * f64::from(bank * 24 + i);
        let value = 1024.0 * (hz * phase).sin();
        #[expect(clippy::cast_possible_truncation, reason = "fits in PCM16")]
        let sample = value.round() as i16;
        // Band B is serial input column 3; PCM16 sits in the high halfword.
        row[3] = u32::from(sample.cast_unsigned()) << 16;
    }
    input
}

fn measure_lanes(radio: &mut Radio, hz: f64, settle_banks: u32) -> Result<[Vec<i32>; 4]> {
    let mut lanes: [Vec<i32>; 4] = std::array::from_fn(|_| Vec::new());
    for bank in 0..settle_banks + 20 {
        let input = tone_input(bank, hz);
        let output = radio.dsp_input(&input)?;
        if bank >= settle_banks {
            for row in output.as_chunks::<4>().0 {
                for (lane, &word) in lanes.iter_mut().zip(row) {
                    lane.push(word.cast_signed());
                }
            }
        }
    }
    Ok(lanes)
}

fn nonzero(words: &[i32]) -> usize {
    words.iter().filter(|&&word| word != 0).count()
}

fn assert_other_lanes_zero(lanes: &[Vec<i32>; 4], label: &str) {
    for (lane, words) in lanes.iter().enumerate().skip(1) {
        assert_eq!(nonzero(words), 0, "{label} lane {lane}");
    }
}

#[derive(Debug)]
struct Stats {
    rms: f64,
    peak_hz: f64,
    tone_fraction: f64,
}

fn tone_energy(samples: &[i32], hz: f64) -> f64 {
    let (mut sine, mut cosine) = (0.0, 0.0);
    for (i, &sample) in (0..).zip(samples) {
        let phase = TAU * hz * f64::from(i) / f64::from(dsp::Block::PCM_RATE);
        let (s, c) = phase.sin_cos();
        sine = f64::from(sample).mul_add(s, sine);
        cosine = f64::from(sample).mul_add(c, cosine);
    }
    let n = f64::from(u32::try_from(samples.len()).unwrap_or(u32::MAX));
    2.0 * sine.mul_add(sine, cosine * cosine) / (n * n)
}

fn stats(samples: &[i32], tone_hz: f64) -> Result<Stats> {
    ensure!(!samples.is_empty(), "empty sample window");
    let n = f64::from(u32::try_from(samples.len())?);
    let rms = (samples.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / n).sqrt();
    let tone = tone_energy(samples, tone_hz);
    let tone_fraction = if rms > 0.0 { tone / (rms * rms) } else { 0.0 };
    let mut best = (0.0, 0.0);
    for hz in (0..=24_000).step_by(50) {
        let energy = tone_energy(samples, f64::from(hz));
        if energy > best.0 {
            best = (energy, f64::from(hz));
        }
    }
    Ok(Stats {
        rms,
        peak_hz: best.1,
        tone_fraction,
    })
}

fn assert_af_detect_spectrum(samples: &[i32], label: &str) -> Result<()> {
    let s = stats(samples, TONE_HZ)?;
    assert!(s.rms > 10_000.0, "{label} RMS {}", s.rms);
    assert!(
        (s.peak_hz - TONE_HZ).abs() < 1.0,
        "{label} peak {}",
        s.peak_hz
    );
    assert!(
        s.tone_fraction > 0.99,
        "{label} tone fraction {}",
        s.tone_fraction
    );
    Ok(())
}

fn assert_if_spectrum(samples: &[i32], label: &str) -> Result<()> {
    let s = stats(samples, TONE_HZ)?;
    assert!((0.0..1000.0).contains(&s.rms), "{label} RMS {}", s.rms);
    assert!(
        s.tone_fraction < 0.01,
        "{label} tone fraction {}",
        s.tone_fraction
    );
    assert!(
        (0.0..4000.0).contains(&s.peak_hz),
        "{label} peak {}",
        s.peak_hz
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_menu_102_carrier_gates_and_spectra_discriminate_outputs()
-> Result<(), Box<dyn std::error::Error>> {
    let default_home = single_band_b()?.frame_digest()?;
    let mut homes = Vec::new();
    for choice in UsbOutput::ALL {
        let mut outputs = Vec::new();
        for carrier in [false, true] {
            let mut radio = single_band_b()?;
            assert_menu_102_label(&radio)?;
            let home = select_usb_output(&mut radio, choice)?;
            if !carrier {
                if choice == UsbOutput::Af {
                    assert_eq!(home, default_home, "default menu 102 choice is not AF");
                }
                homes.push(home);
            }
            if carrier {
                radio.set_signal(430_000_000, 128)?;
            }
            radio.advance(26)?;
            assert_eq!(
                radio.squelch_open()?,
                [false, carrier],
                "unexpected squelch for {} carrier {carrier}",
                choice.label()
            );
            let lanes = measure_lanes(&mut radio, TONE_HZ, 40)?;
            let active = lanes.first().context("missing serial lane 0")?;
            assert_eq!(active.len(), 480, "unexpected sample count");
            assert_other_lanes_zero(&lanes, choice.label());
            if choice.carrier_independent() || carrier {
                assert!(
                    nonzero(active) > 0,
                    "silent column 0 for {} carrier {carrier}",
                    choice.label()
                );
            } else {
                assert_eq!(
                    nonzero(active),
                    0,
                    "{} leaked without carrier",
                    choice.label()
                );
            }
            let label = format!("{} carrier {carrier}", choice.label());
            if choice == UsbOutput::If {
                assert_if_spectrum(active, &label)?;
            } else if carrier {
                assert_af_detect_spectrum(active, &label)?;
            }
            outputs.push(active.clone());
            check_irqs(&radio);
        }
        let [closed, open] = outputs.as_slice() else {
            return Err(
                anyhow::anyhow!("missing carrier comparison for {}", choice.label()).into(),
            );
        };
        if choice.carrier_independent() {
            assert_eq!(
                closed,
                open,
                "{} output changed with carrier",
                choice.label()
            );
        } else {
            assert_ne!(closed, open, "{} output ignored carrier", choice.label());
        }
    }
    let [af_home, if_home, detect_home] = homes.as_slice() else {
        return Err(anyhow::anyhow!("missing Home frame comparison").into());
    };
    assert_ne!(af_home, if_home, "AF and IF Home frames share a frame");
    assert_ne!(
        af_home, detect_home,
        "AF and Detect Home frames share a frame"
    );
    assert_ne!(
        if_home, detect_home,
        "IF and Detect Home frames share a frame"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_menu_102_editor_moves_between_af_if_and_detect()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = single_band_b()?;
    assert_menu_102_label(&radio)?;
    radio.select_menu("102")?;
    assert_eq!(radio.screen()?.state, View::Item, "menu 102 item");
    assert_eq!(
        radio.screen()?.code.as_deref(),
        Some("102"),
        "menu 102 code"
    );
    assert!(
        radio.screen()?.can_enter,
        "menu 102 unavailable in single-band B"
    );
    radio.press(Key::Enter)?;
    assert_eq!(radio.screen()?.state, View::Editor, "menu 102 editor");
    let af = radio.frame_digest()?;
    radio.press(Key::Down)?;
    let if_output = radio.frame_digest()?;
    radio.press(Key::Down)?;
    let detect = radio.frame_digest()?;
    assert_ne!(af, if_output, "menu 102 AF and IF choices share a frame");
    assert_ne!(
        if_output, detect,
        "menu 102 IF and Detect choices share a frame"
    );
    assert_ne!(af, detect, "menu 102 AF and Detect choices share a frame");
    radio.press(Key::Up)?;
    assert_eq!(
        radio.frame_digest()?,
        if_output,
        "menu 102 Up did not return to IF"
    );
    radio.press(Key::Up)?;
    assert_eq!(
        radio.frame_digest()?,
        af,
        "menu 102 Up did not return to AF"
    );
    radio.press(Key::Down)?;
    radio.press(Key::Down)?;
    radio.press(Key::Enter)?;
    assert_eq!(radio.screen()?.state, View::Item, "menu 102 saved item");
    radio.press(Key::Menu)?;
    assert_eq!(radio.screen()?.state, View::Home, "menu 102 Home");
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        u32::try_from(UsbOutput::Detect.index())?,
        "menu 102 saved Detect"
    );
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_menu_102_reverses_from_if_to_af_and_detect()
-> Result<(), Box<dyn std::error::Error>> {
    for target in [UsbOutput::Af, UsbOutput::Detect] {
        let mut reference = single_band_b()?;
        let target_closed_home = select_usb_output(&mut reference, target)?;
        reference.set_signal(430_000_000, 128)?;
        reference.advance(26)?;
        let target_open_home = reference.frame_digest()?;
        let target_lanes = measure_lanes(&mut reference, TONE_HZ, 40)?;
        check_irqs(&reference);

        for open in [false, true] {
            let mut radio = single_band_b()?;
            let if_home = select_usb_output(&mut radio, UsbOutput::If)?;
            assert_ne!(
                if_home,
                target_closed_home,
                "IF Home frame matched {} before reversal (open {open})",
                target.label()
            );
            if open {
                radio.set_signal(430_000_000, 128)?;
                radio.advance(26)?;
            }
            assert_eq!(
                radio.squelch_open()?,
                [false, open],
                "unexpected IF squelch before reversal for {} open {open}",
                target.label()
            );
            radio.select_menu("102")?;
            assert_eq!(radio.screen()?.state, View::Item, "menu 102 item");
            radio.press(Key::Enter)?;
            assert_eq!(radio.screen()?.state, View::Editor, "menu 102 editor");
            if target == UsbOutput::Af {
                radio.press(Key::Up)?;
            } else {
                radio.press(Key::Down)?;
            }
            radio.press(Key::Enter)?;
            assert_eq!(radio.screen()?.state, View::Item, "menu 102 saved item");
            radio.press(Key::Menu)?;
            assert_eq!(radio.screen()?.state, View::Home, "menu 102 Home");
            assert_eq!(
                num(&radio.cpu, USB_OUT_SETTING, 1)?,
                u32::try_from(target.index())?,
                "reversed menu 102 setting for {} open {open}",
                target.label()
            );
            let expected_home = if open {
                &target_open_home
            } else {
                &target_closed_home
            };
            assert_eq!(
                &radio.frame_digest()?,
                expected_home,
                "reversed Home frame for {} open {open}",
                target.label()
            );
            assert_eq!(
                radio.squelch_open()?,
                [false, open],
                "squelch changed during reversal for {} open {open}",
                target.label()
            );
            if !open {
                radio.set_signal(430_000_000, 128)?;
            }
            radio.advance(26)?;
            assert_eq!(
                radio.squelch_open()?,
                [false, true],
                "target squelch did not open for {} open {open}",
                target.label()
            );
            let lanes = measure_lanes(&mut radio, TONE_HZ, 40)?;
            assert_eq!(
                lanes,
                target_lanes,
                "reversed serial output for {} open {open}",
                target.label()
            );
            check_irqs(&radio);
        }
    }
    Ok(())
}

fn assert_menu_102_editor(radio: &mut Radio, expected: &str, context: &str) -> Result<()> {
    radio.select_menu("102")?;
    assert_eq!(radio.screen()?.state, View::Item, "menu 102 item {context}");
    assert_eq!(
        radio.screen()?.code.as_deref(),
        Some("102"),
        "menu 102 code {context}"
    );
    radio.press(Key::Enter)?;
    assert_eq!(
        radio.screen()?.state,
        View::Editor,
        "menu 102 editor {context}"
    );
    assert_eq!(
        radio.frame_digest()?,
        expected,
        "menu 102 editor frame {context}"
    );
    radio.cancel_edit()?;
    radio.press(Key::Menu)?;
    Ok(())
}

fn profile_menu_102_persistence() -> Result<()> {
    let sandbox = Sandbox::new()?;
    let profile = sandbox.0.join("radio");
    let mut first = open_profile_radio(&profile, DspMode::Timeout)?;
    enter_single_band_b(&mut first)?;
    first.select_menu("102")?;
    first.press(Key::Enter)?;
    first.press(Key::Down)?;
    first.press(Key::Down)?;
    let profile_editor = first.frame_digest()?;
    first.press(Key::Enter)?;
    first.press(Key::Menu)?;
    first.power_cycle()?;
    assert_eq!(
        num(&first.cpu, USB_OUT_SETTING, 1)?,
        2,
        "profile menu 102 before drop"
    );
    drop(first);
    let mut second = open_profile_radio(&profile, DspMode::Timeout)?;
    assert_eq!(second.screen()?.state, View::Home, "profile Home");
    assert_eq!(second.active_band()?, 'B', "profile active band");
    assert_eq!(second.frequency_hz()?, 430_000_000, "profile frequency");
    assert_eq!(num(&second.cpu, USB_OUT_SETTING, 1)?, 2, "profile menu 102");
    assert_menu_102_editor(&mut second, &profile_editor, "after profile reopen")?;
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn menu_102_persists_through_power_cycle_reload_and_profile()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(0)?, DspMode::Timeout)?;
    enter_single_band_b(&mut radio)?;
    assert_menu_102_label(&radio)?;
    radio.select_menu("102")?;
    radio.press(Key::Enter)?;
    radio.press(Key::Down)?;
    radio.press(Key::Down)?;
    let detect_editor = radio.frame_digest()?;
    radio.press(Key::Enter)?;
    radio.press(Key::Menu)?;
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        2,
        "saved Detect before power cycle"
    );
    radio.power_cycle()?;
    assert_eq!(radio.screen()?.state, View::Home, "Home after power cycle");
    assert_eq!(radio.active_band()?, 'B', "active band after power cycle");
    assert_eq!(
        radio.frequency_hz()?,
        430_000_000,
        "frequency after power cycle"
    );
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        2,
        "menu 102 after power cycle"
    );
    assert_menu_102_editor(&mut radio, &detect_editor, "after power cycle")?;
    radio.reload()?;
    assert_eq!(radio.screen()?.state, View::Home, "Home after reload");
    assert_eq!(radio.active_band()?, 'B', "active band after reload");
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        2,
        "menu 102 after reload"
    );
    profile_menu_102_persistence()?;
    Ok(())
}

fn assert_sq0_menu_102(radio: &mut Radio, sq0: &Snapshot) -> Result<()> {
    for choice in UsbOutput::ALL {
        radio.rewind(sq0)?;
        drop(select_usb_output(radio, choice)?);
        radio.advance(26)?;
        assert_eq!(
            radio.squelch_open()?,
            [false, true],
            "SQ 0 {} squelch",
            choice.label()
        );
        let lanes = measure_lanes(radio, TONE_HZ, 40)?;
        let active = lanes.first().context("missing lane 0")?;
        assert_other_lanes_zero(&lanes, choice.label());
        if choice == UsbOutput::If {
            assert_if_spectrum(active, "SQ 0 IF")?;
        } else {
            assert_af_detect_spectrum(active, "SQ 0 AF/Detect")?;
        }
        check_irqs(radio);
    }
    Ok(())
}

fn assert_sq2_menu_102(radio: &mut Radio, sq2: &Snapshot) -> Result<()> {
    for choice in UsbOutput::ALL {
        radio.rewind(sq2)?;
        drop(select_usb_output(radio, choice)?);
        radio.advance(26)?;
        assert_eq!(
            radio.squelch_open()?,
            [false, false],
            "SQ 2 {} squelch",
            choice.label()
        );
        let lanes = measure_lanes(radio, TONE_HZ, 40)?;
        let active = lanes.first().context("missing lane 0")?;
        assert_other_lanes_zero(&lanes, choice.label());
        if choice == UsbOutput::If {
            assert_if_spectrum(active, "SQ 2 IF")?;
        } else {
            assert_eq!(
                nonzero(active),
                0,
                "SQ 2 {} leaked without carrier",
                choice.label()
            );
        }
        check_irqs(radio);
    }
    Ok(())
}

fn assert_sq2_carrier_menu_102(radio: &mut Radio, sq2: &Snapshot) -> Result<()> {
    for choice in [UsbOutput::Af, UsbOutput::Detect] {
        radio.rewind(sq2)?;
        drop(select_usb_output(radio, choice)?);
        radio.set_signal(145_240_000, 128)?;
        radio.advance(26)?;
        assert_eq!(
            radio.squelch_open()?,
            [false, true],
            "SQ 2 carrier {} squelch",
            choice.label()
        );
        let lanes = measure_lanes(radio, TONE_HZ, 40)?;
        let active = lanes.first().context("missing lane 0")?;
        assert_af_detect_spectrum(active, "SQ 2 carrier AF/Detect")?;
        assert_other_lanes_zero(&lanes, choice.label());
        check_irqs(radio);
    }
    radio.rewind(sq2)?;
    drop(select_usb_output(radio, UsbOutput::If)?);
    radio.advance(26)?;
    assert_eq!(
        radio.squelch_open()?,
        [false, false],
        "SQ 2 IF closed squelch"
    );
    let closed = measure_lanes(radio, TONE_HZ, 40)?;
    let closed_active = closed.first().context("missing lane 0")?;
    assert_if_spectrum(closed_active, "SQ 2 IF")?;
    assert_other_lanes_zero(&closed, "SQ 2 IF");
    radio.set_signal(145_240_000, 128)?;
    radio.advance(26)?;
    assert_eq!(
        radio.squelch_open()?,
        [false, true],
        "SQ 2 carrier IF squelch"
    );
    let open = measure_lanes(radio, TONE_HZ, 40)?;
    let active = open.first().context("missing lane 0")?;
    assert_if_spectrum(active, "SQ 2 carrier IF")?;
    assert_other_lanes_zero(&open, "SQ 2 carrier IF");
    check_irqs(radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_physical_equivalent_receiver_menu_102_squelch_and_agc()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = physical_equivalent_receiver()?;
    radio.advance(26)?;
    assert_physical_receiver(&radio)?;
    assert_menu_102_label(&radio)?;
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        0,
        "menu 102 AF default"
    );
    let sq0 = radio.snapshot()?;
    radio.tap(PanelKey::Function)?;
    radio.tap(PanelKey::Monitor)?;
    radio.turn(2)?;
    radio.tap(PanelKey::Enter)?;
    radio.advance(26)?;
    assert_eq!(num(&radio.cpu, 0xc23e_205b, 1)?, 2, "band B squelch 2");
    assert_eq!(
        radio.squelch_open()?,
        [false, false],
        "SQ 2 closes B without carrier"
    );
    let sq2 = radio.snapshot()?;
    assert_sq0_menu_102(&mut radio, &sq0)?;
    assert_sq2_menu_102(&mut radio, &sq2)?;
    assert_sq2_carrier_menu_102(&mut radio, &sq2)?;
    radio.rewind(&sq0)?;
    radio.select_menu("102")?;
    radio.press(Key::Enter)?;
    radio.press(Key::Down)?;
    radio.press(Key::Down)?;
    radio.press(Key::Enter)?;
    radio.press(Key::Menu)?;
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        2,
        "physical menu 102 Detect"
    );
    assert_eq!(
        radio.screen()?.state,
        View::Home,
        "physical Home after Detect"
    );
    check_irqs(&radio);
    Ok(())
}

fn assert_menu_102_cold_boot_state(
    radio: &mut Radio,
    choice: UsbOutput,
    editor: &str,
    dsp: DspMode,
    context: &str,
) -> Result<()> {
    assert_eq!(radio.screen()?.state, View::Home, "Home {context}");
    assert_eq!(radio.active_band()?, 'B', "active band {context}");
    assert_eq!(radio.frequency_hz()?, 430_000_000, "frequency {context}");
    assert_eq!(
        num(&radio.cpu, USB_OUT_SETTING, 1)?,
        u32::try_from(choice.index())?,
        "menu 102 setting {context}"
    );
    assert_menu_102_editor(radio, editor, context)?;
    let status = radio
        .dsp_startup_status()
        .context("missing startup status")?;
    assert_eq!(status.mode, dsp, "startup mode {context}");
    if dsp == DspMode::Firmware {
        assert!(
            radio.dsp_blocks().is_some(),
            "missing DSP session {context}"
        );
        radio.set_signal(430_000_000, 128)?;
        radio.advance(26)?;
        assert_eq!(radio.squelch_open()?, [false, true], "squelch {context}");
        let lanes = measure_lanes(radio, TONE_HZ, 40)?;
        let active = lanes.first().context("missing lane 0")?;
        assert_other_lanes_zero(&lanes, choice.label());
        if choice == UsbOutput::If {
            assert_if_spectrum(active, "cold boot IF")?;
        } else {
            assert_af_detect_spectrum(active, "cold boot AF/Detect")?;
        }
    } else {
        assert!(
            radio.dsp_blocks().is_none(),
            "unexpected DSP session {context}"
        );
    }
    check_irqs(radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn menu_102_cold_boot_preserves_af_if_and_detect_in_firmware_and_reply()
-> Result<(), Box<dyn std::error::Error>> {
    for choice in UsbOutput::ALL {
        for dsp in [DspMode::Firmware, DspMode::Reply] {
            let sandbox = Sandbox::new()?;
            let profile = sandbox.0.join("radio");
            let mut first = open_profile_radio(&profile, dsp)?;
            enter_single_band_b(&mut first)?;
            assert_menu_102_label(&first)?;
            let editor = save_menu_102_choice(&mut first, choice)?;
            first.power_cycle()?;
            assert_menu_102_cold_boot_state(
                &mut first,
                choice,
                &editor,
                dsp,
                &format!("{} {dsp:?} after power cycle", choice.label()),
            )?;
            drop(first);
            let mut second = open_profile_radio(&profile, dsp)?;
            assert_menu_102_cold_boot_state(
                &mut second,
                choice,
                &editor,
                dsp,
                &format!("{} {dsp:?} after profile reopen", choice.label()),
            )?;
        }
    }
    Ok(())
}
