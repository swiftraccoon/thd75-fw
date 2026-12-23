// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Exercise the two stock VFOs in FM, independently of broadcast FM Radio.

mod equalizer;
mod throughput;

use std::f64::consts::TAU;

use super::stock;
use crate::{DspMode, Radio, dsp};
use anyhow::Result;

// Both serial inputs stay driven even with one or both squelches closed.
// The control changes each sine into the phase deviation of a 12 kHz
// carrier (FM index 1), keeping the same peak PCM16 amplitude.
fn sample(t: f64, hz: f64, modulated: bool) -> u32 {
    let tone = (TAU * hz * t).sin();
    let value = if modulated {
        (TAU * 12_000.0).mul_add(t, tone).sin()
    } else {
        tone
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "rounded sine scaled to ±1024 fits signed PCM16"
    )]
    let pcm = (1024.0 * value).round() as i16;
    u32::from(pcm.cast_unsigned()) << 16
}

fn receive(radio: &mut Radio, modulated: bool) -> Result<Vec<i32>> {
    tones(radio, [700.0, 1100.0], modulated)
}

fn tones(radio: &mut Radio, [a, b]: [f64; 2], modulated: bool) -> Result<Vec<i32>> {
    let mut samples = Vec::new();
    let before = radio.telemetry();
    for block in 0..160 {
        let mut input = [0; 144];
        for (row, i) in input.as_chunks_mut::<6>().0.iter_mut().zip(0..24) {
            let t = f64::from(block * 24 + i) / f64::from(dsp::Block::PCM_RATE);
            row[0] = sample(t, a, modulated);
            row[3] = sample(t, b, modulated);
        }
        let output = radio.dsp_input(&input)?;
        // Ignore 40 ms of filter settling. The remaining 40 ms contain
        // exactly 28 and 44 cycles, so the two projections are orthogonal.
        if block >= 80 {
            samples.extend(dsp::serial_pcm(&output));
        }
    }
    assert_eq!(samples.len(), 1920);
    assert_eq!(radio.telemetry().ticks, before.ticks + 8);
    assert_eq!(radio.telemetry().dsp_timeouts, 0);
    Ok(samples)
}

fn energy(samples: &[i32]) -> f64 {
    samples.iter().map(|&v| f64::from(v).powi(2)).sum()
}

fn tone_energy(samples: &[i32], hz: f64) -> f64 {
    let (mut sine, mut cosine) = (0.0, 0.0);
    for (i, &sample) in (0..).zip(samples) {
        let phase = TAU * hz * f64::from(i) / f64::from(dsp::Block::PCM_RATE);
        let (s, c) = phase.sin_cos();
        sine = f64::from(sample).mul_add(s, sine);
        cosine = f64::from(sample).mul_add(c, cosine);
    }
    2.0 * sine.mul_add(sine, cosine * cosine) / 1920.0
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_fm_mixes_only_open_audio_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    let home = radio.snapshot()?;
    radio.advance(12)?;
    assert_eq!(radio.squelch_open()?, [false, false]);
    assert!(receive(&mut radio, false)?.iter().all(|&v| v == 0));

    for (a, b) in [(true, false), (false, true), (true, true)] {
        radio.rewind(&home)?;
        if a {
            radio.set_signal(144_000_000, 128)?;
        }
        if b {
            radio.set_signal(430_000_000, 155)?;
        }
        radio.advance(12)?;
        assert_eq!(radio.squelch_open()?, [a, b]);
        let start = radio.snapshot()?;
        let audio = receive(&mut radio, false)?;
        let total = energy(&audio);
        let band_a = tone_energy(&audio, 700.0) / total;
        let band_b = tone_energy(&audio, 1100.0) / total;
        assert!(
            band_a + band_b > 0.99,
            "unexpected spectrum {band_a} {band_b}"
        );
        if a && b {
            assert!(
                band_a > 0.2 && band_b > 0.2,
                "unbalanced mix {band_a} {band_b}"
            );
        } else {
            let muted = if a { band_b } else { band_a };
            assert!(muted < 0.0001, "closed band contributed {muted}");
        }

        // Compare raw words before any WAV normalization. At these inputs
        // the guest passes audio and strongly attenuates the modulated IF.
        radio.rewind(&start)?;
        let control = receive(&mut radio, true)?;
        let relative = energy(&control) / total;
        assert!(
            relative < 0.0001,
            "12 kHz FM control energy ratio {relative}"
        );
    }
    Ok(())
}

// A carrier notification and a successful startup packet do not
// establish DV decoding. Compare the same input after a single MODE
// press on each band, with the other receiver closed.
#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_dv_carrier_does_not_pass_plain_fm_audio() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::PanelKey;
    let mut radio = Radio::start(stock()?)?;
    let home = radio.snapshot()?;
    for (hz, gates) in [(144_000_000, [true, false]), (430_000_000, [false, true])] {
        radio.rewind(&home)?;
        if gates[1] {
            radio.tap(PanelKey::Ab)?;
        }
        let tuned = radio.snapshot()?;
        for dv in [false, true] {
            radio.rewind(&tuned)?;
            if dv {
                radio.tap(PanelKey::Mode)?;
            }
            radio.advance(12)?;
            radio.set_signal(hz, 128)?;
            radio.advance(12)?;
            let audio = receive(&mut radio, false)?;
            assert_eq!(radio.squelch_open()?, gates, "carrier at {hz} Hz");
            if dv {
                assert!(
                    audio.iter().all(|&x| x == 0),
                    "analog leak in DV at {hz} Hz"
                );
                assert!(
                    radio
                        .dsp_startup_status()
                        .is_some_and(|s| !s.ambe_ready_bit())
                );
                let mut header = [0; 4];
                radio.cpu.mem_read(crate::peer::RX, &mut header)?;
                assert_eq!(header, [if gates[1] { 5 } else { 4 }, 0xad, 9, 0]);
            } else {
                assert!(energy(&audio) > 0.0, "missing FM control at {hz} Hz");
            }
        }
    }
    Ok(())
}

fn ctcss(hz: f64) -> impl Fn(u32) -> u32 {
    move |i| sample(f64::from(i) / f64::from(dsp::Block::PCM_RATE), hz, false)
}

// The first word at V1.03 DSP offset 0x48e40 encodes DCS 023.
// At the serial input the low bit arrives first and 1 is negative.
fn dcs(code: u32) -> impl Fn(u32) -> u32 {
    move |i| {
        let bit = i * 1344 / (10 * dsp::Block::PCM_RATE) % 23;
        let pcm = if (code >> bit) & 1 == 1 {
            -1024_i16
        } else {
            1024
        };
        u32::from(pcm.cast_unsigned()) << 16
    }
}

// Drive one serial lane and inspect messages after the ARM has consumed
// them. The ARM clears the high bit of the group byte in the shared row.
fn tone_reports(
    radio: &mut Radio,
    group: u8,
    input_sample: impl Fn(u32) -> u32,
    blocks: u32,
) -> Result<Vec<u8>> {
    let mut count = radio.telemetry().dsp_replies;
    let mut levels = Vec::new();
    for block in 0..blocks {
        let mut input = [0; 144];
        for (row, i) in input.as_chunks_mut::<6>().0.iter_mut().zip(0..24) {
            let word = input_sample(block * 24 + i);
            if group == 4 {
                row[0] = word;
            } else {
                row[3] = word;
            }
        }
        let _frame = radio.dsp_input(&input)?;
        let replies = radio.telemetry().dsp_replies;
        if replies != count {
            assert_eq!(replies, count + 1);
            let mut message = [0; 6];
            radio.cpu.mem_read(crate::peer::RX, &mut message)?;
            assert_eq!(&message[..4], &[group, 0x90, count.to_le_bytes()[0], 1]);
            assert_eq!(message[5], 0);
            levels.push(message[4]);
            count = replies;
        }
    }
    Ok(levels)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_fm_tone_squelch_follows_the_selected_band() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::PanelKey;

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    let home = radio.snapshot()?;
    for (group, frequency) in [(4, 144_000_000), (5, 430_000_000)] {
        radio.rewind(&home)?;
        radio.set_signal(frequency, 128)?;
        if group == 5 {
            radio.tap(PanelKey::Ab)?;
        }
        radio.tap(PanelKey::Digit(8))?;
        radio.tap(PanelKey::Digit(8))?;
        let (requests, closed, open, carrier) = if group == 4 {
            (
                [(1, 8), (0, 0)],
                [Some(false), None],
                [Some(true), None],
                [true, false],
            )
        } else {
            (
                [(0, 0), (1, 8)],
                [None, Some(false)],
                [None, Some(true)],
                [false, true],
            )
        };
        assert_eq!(radio.dsp_tone_requests()?, requests);
        let start = radio.snapshot()?;

        // Code 8 selects 88.5 Hz. The same input level at 123 Hz should
        // leave the gate closed and produce no channel 90h reports.
        assert_eq!(tone_reports(&mut radio, group, ctcss(123.0), 500)?, []);
        assert_eq!(radio.tone_matches()?, closed);
        radio.rewind(&start)?;
        assert_eq!(tone_reports(&mut radio, group, ctcss(88.5), 500)?, [1, 2]);
        assert_eq!(radio.tone_matches()?, open);
        assert_eq!(tone_reports(&mut radio, group, |_| 0, 400)?, [1, 0]);
        assert_eq!(radio.tone_matches()?, closed);
        // The third tap switches to DCS. Use the same carrier and the
        // opposite input polarity as a control for the matched code.
        radio.tap(PanelKey::Digit(8))?;
        let request = if group == 4 {
            [(2, 0), (0, 0)]
        } else {
            [(0, 0), (2, 0)]
        };
        assert_eq!(radio.dsp_tone_requests()?, request);
        let start = radio.snapshot()?;
        assert_eq!(tone_reports(&mut radio, group, dcs(!0x76_3813), 500)?, [1]);
        assert_eq!(radio.tone_matches()?, [None, None]);
        radio.rewind(&start)?;
        assert_eq!(
            tone_reports(&mut radio, group, dcs(0x76_3813), 500)?,
            [1, 2]
        );
        assert_eq!(radio.tone_matches()?, open);
        radio.tap(PanelKey::Digit(8))?;
        assert_eq!(radio.dsp_tone_requests()?.map(|(mode, _)| mode), [0, 0]);
        assert_eq!(radio.tone_matches()?, [None, None]);
        assert_eq!(radio.squelch_open()?, carrier);
        assert_eq!(radio.telemetry().dsp_timeouts, 0);
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_fm_adjusts_ctcss_and_dcs_independently() -> Result<(), Box<dyn std::error::Error>> {
    use crate::PanelKey::{Digit, Enter, Function, Up};

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    for key in [Digit(8), Digit(8), Function, Digit(8), Up, Enter] {
        radio.tap(key)?;
    }
    assert_eq!(radio.dsp_tone_requests()?[0], (1, 9));
    assert_eq!(tone_reports(&mut radio, 4, ctcss(91.5), 500)?, [1, 2]);
    assert_eq!(radio.tone_matches()?[0], Some(true));

    // With CTCSS locked, the next TONE tap leaves a nonzero byte at
    // +1. DCS still uses its own index at +2, initially 023.
    radio.tap(Digit(8))?;
    assert_eq!(radio.dsp_tone_requests()?[0], (2, 0));
    for key in [Function, Digit(8), Up, Enter] {
        radio.tap(key)?;
    }
    assert_eq!(radio.dsp_tone_requests()?[0], (2, 1));
    let start = radio.snapshot()?;
    assert_eq!(tone_reports(&mut radio, 4, dcs(0x76_3813), 500)?, [1]);
    radio.rewind(&start)?;
    // The next word at DSP offset 0x48e44 encodes 025.
    assert_eq!(tone_reports(&mut radio, 4, dcs(0x6b_7815), 500)?, [1, 2]);
    assert_eq!(radio.tone_matches()?[0], Some(true));
    assert_eq!(radio.telemetry().dsp_timeouts, 0);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_fm_squelches_simultaneous_tones_independently()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::PanelKey::{Ab, Digit};

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_signal(430_000_000, 155)?;
    for key in [Digit(8), Digit(8), Ab, Digit(8), Digit(8), Digit(8)] {
        radio.tap(key)?;
    }
    radio.advance(20)?;
    assert_eq!(radio.dsp_tone_requests()?, [(1, 8), (2, 0)]);
    let start = radio.snapshot()?;
    for (a, b) in [(true, true), (false, true), (true, false), (false, false)] {
        radio.rewind(&start)?;
        let code_a = ctcss(if a { 88.5 } else { 123.0 });
        let code_b = dcs(if b { 0x76_3813 } else { !0x76_3813 });
        let mut audio = Vec::new();
        for block in 0..700 {
            let mut input = [0; 144];
            for (row, i) in input.as_chunks_mut::<6>().0.iter_mut().zip(0..24) {
                let index = block * 24 + i;
                let t = f64::from(index) / f64::from(dsp::Block::PCM_RATE);
                // The upper halfword holds signed PCM. Audio plus the
                // subaudible code stays within ±5120 on each lane.
                row[0] = (sample(t, 700.0, false) << 2).wrapping_add(code_a(index));
                row[3] = (sample(t, 1100.0, false) << 2).wrapping_add(code_b(index));
            }
            let output = radio.dsp_input(&input)?;
            if block >= 620 {
                audio.extend(dsp::serial_pcm(&output));
            }
        }
        assert_eq!(radio.squelch_open()?, [true, true]);
        assert_eq!(radio.tone_matches()?, [Some(a), Some(b)]);
        assert_eq!(radio.telemetry().dsp_timeouts, 0);
        if a || b {
            let total = energy(&audio);
            for (active, hz) in [(a, 700.0), (b, 1100.0)] {
                let fraction = tone_energy(&audio, hz) / total;
                assert!(
                    if active {
                        fraction > 0.15
                    } else {
                        fraction < 0.001
                    },
                    "tone {hz} Hz fraction {fraction} with gates {a} {b}"
                );
            }
        } else {
            assert!(
                audio.iter().all(|&x| x == 0),
                "leak through both closed gates"
            );
        }
    }
    Ok(())
}
