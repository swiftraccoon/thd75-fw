// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Broadcast FM Radio mode through the stock V1.03 DSP.
//!
//! The EDMA input routine splits serial columns `[0, 1, 2, 3, 4, 5]`
//! into lanes `[0, 2, 4, 1, 3, 5]`. Broadcast FM reads the third split
//! input, lane 2, so its serial input is column 1. Band A uses column 0
//! and band B uses column 3.

use std::f64::consts::TAU;

use super::super::{check_irqs, stock};
use crate::{DspMode, PanelKey, Radio, View, dsp, machine::num};
use anyhow::Result;

const BROADCAST_FREQUENCY: u64 = 0xc23e_4ec0;
const BROADCAST_SQUELCH: u64 = 0xc23e_4764;
const ADC: u64 = 0xc23e_41e4;
const GATE_A: u32 = 0x1182_9da5;
const GATE_B: u32 = 0x1182_9da6;
const GATE_BROADCAST: u32 = 0x1182_9da7;

fn pcm(value: f64) -> u32 {
    #[expect(clippy::cast_possible_truncation, reason = "fits in PCM16")]
    let sample = value.round() as i16;
    u32::from(sample.cast_unsigned()) << 16
}

fn samples(
    radio: &mut Radio,
    settle_ticks: u32,
    mut fill: impl FnMut(u32, &mut [u32; 6]),
) -> Result<Vec<i32>> {
    let mut samples = Vec::new();
    for bank in 0..(settle_ticks + 2) * 20 {
        let mut input = [0; 144];
        for (i, row) in (0..).zip(input.as_chunks_mut::<6>().0) {
            fill(bank * 24 + u32::try_from(i)?, row);
        }
        let output = radio.dsp_input(&input)?;
        if bank >= settle_ticks * 20 {
            samples.extend(dsp::serial_pcm(&output));
        }
    }
    Ok(samples)
}

fn energy(samples: &[i32]) -> f64 {
    samples.iter().map(|&v| f64::from(v).powi(2)).sum()
}

fn tone_fraction(samples: &[i32], hz: f64) -> Result<f64> {
    let energy = energy(samples);
    if energy == 0.0 {
        return Ok(0.0);
    }
    let step = TAU / f64::from(dsp::Block::PCM_RATE);
    let (mut sine, mut cosine) = (0.0, 0.0);
    for (i, &sample) in (0..).zip(samples) {
        let angle = step * f64::from(i);
        let (s, c) = (hz * angle).sin_cos();
        sine = f64::from(sample).mul_add(s, sine);
        cosine = f64::from(sample).mul_add(c, cosine);
    }
    let count = f64::from(u32::try_from(samples.len())?);
    Ok(2.0 * sine.mul_add(sine, cosine * cosine) / (count * energy))
}

fn measure(radio: &mut Radio, settle_ticks: u32) -> Result<(f64, f64, f64)> {
    let step = TAU / f64::from(dsp::Block::PCM_RATE);
    let samples = samples(radio, settle_ticks, |index, row| {
        let phase = step * f64::from(index);
        row[0] = pcm(1024.0 * (700.0 * phase).sin());
        row[3] = pcm(1024.0 * (1100.0 * phase).sin());
    })?;
    assert_eq!(samples.len(), 960, "unexpected measurement window");
    let energy = energy(&samples);
    Ok((
        energy,
        tone_fraction(&samples, 700.0)?,
        tone_fraction(&samples, 1100.0)?,
    ))
}

pub(super) fn measure_column(
    radio: &mut Radio,
    column: usize,
    hz: f64,
    settle_ticks: u32,
) -> Result<(f64, f64)> {
    assert!(column < 6, "invalid serial column {column}");
    let step = TAU / f64::from(dsp::Block::PCM_RATE);
    let samples = samples(radio, settle_ticks, |index, row| {
        let phase = step * f64::from(index);
        if let Some(slot) = row.get_mut(column) {
            *slot = pcm(1024.0 * (hz * phase).sin());
        }
    })?;
    assert_eq!(samples.len(), 960, "unexpected measurement window");
    Ok((energy(&samples), tone_fraction(&samples, hz)?))
}

fn broadcast_frequency(radio: &Radio) -> Result<u32> {
    num(&radio.cpu, BROADCAST_FREQUENCY, 4)
}

fn gates(radio: &Radio) -> Result<[u8; 3]> {
    Ok([
        u8::try_from(radio.dsp_memory(GATE_A, 1)?)?,
        u8::try_from(radio.dsp_memory(GATE_B, 1)?)?,
        u8::try_from(radio.dsp_memory(GATE_BROADCAST, 1)?)?,
    ])
}

fn tune_broadcast(radio: &mut Radio, khz: u32) -> Result<()> {
    radio.tap(PanelKey::Ab)?;
    radio.tap(PanelKey::Digit(1))?;
    radio.tap(PanelKey::Enter)?;
    for digit in format!("{khz:06}").bytes() {
        radio.tap(PanelKey::Digit(digit - b'0'))?;
    }
    Ok(())
}

fn tuned_radio() -> Result<Radio> {
    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    radio.tune(145_500)?;
    radio.tap(PanelKey::Ab)?;
    radio.tune(433_500)?;
    radio.tap(PanelKey::Ab)?;
    assert_eq!(
        radio.receiver_frequencies()?,
        [145_500_000, 433_500_000],
        "unexpected VFO frequencies"
    );
    Ok(radio)
}

// Collect the four broadcast status publications while the guest settles
// its FM Radio timer. The sequence numbers depend on earlier traffic.
fn settle_broadcast_status(radio: &mut Radio, blocks: usize) -> Result<Vec<(u8, u8, u8)>> {
    let mut count = radio.telemetry().dsp_replies;
    let mut events = Vec::new();
    for _ in 0..blocks {
        let _output = radio.dsp_input(&[0; 144])?;
        let replies = radio.telemetry().dsp_replies;
        if replies != count {
            assert_eq!(replies, count + 1, "unexpected DSP reply count");
            let mut packet = [0; 20];
            radio.cpu.mem_read(crate::peer::RX, &mut packet)?;
            let [
                group,
                command,
                sequence,
                length,
                first,
                second,
                ref padding @ ..,
            ] = packet;
            if group == 1 {
                assert_eq!(length, 1, "broadcast status length");
                assert_eq!(second, 0, "broadcast status second byte");
                assert!(
                    padding.iter().all(|&byte| byte == 0),
                    "broadcast status padding"
                );
                events.push((command, sequence, first));
            }
            count = replies;
        }
        if events.len() >= 4 && num(&radio.cpu, 0xc23e_5d22, 2)? == 0 {
            break;
        }
    }
    Ok(events)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_broadcast_status_reaches_arm_and_tunes_broadcast_frequency()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = tuned_radio()?;
    radio.set_fm_mode(true)?;
    assert!(radio.fm_mode()?, "FM Radio Mode did not enable");
    let events = settle_broadcast_status(&mut radio, 3200)?;
    assert_eq!(events.len(), 4, "broadcast status events {events:?}");
    assert_eq!(
        events
            .iter()
            .map(|&(command, _, _)| command)
            .collect::<Vec<_>>(),
        [0x90, 0x92, 0x90, 0x92],
        "broadcast status commands"
    );
    assert_eq!(
        events
            .iter()
            .map(|&(_, _, payload)| payload)
            .collect::<Vec<_>>(),
        [1, 1, 0, 0],
        "broadcast status payloads"
    );
    for (i, event) in events.iter().enumerate() {
        if let Some(previous) = i.checked_sub(1).and_then(|j| events.get(j)) {
            assert_eq!(
                event.1,
                previous.1.wrapping_add(1),
                "broadcast status sequence"
            );
        }
    }
    assert_eq!(
        num(&radio.cpu, 0xc23e_5d22, 2)?,
        0,
        "broadcast timer still pending"
    );
    assert_eq!(
        broadcast_frequency(&radio)?,
        87_900_000,
        "unexpected default broadcast frequency"
    );

    tune_broadcast(&mut radio, 90_000)?;
    assert_eq!(
        broadcast_frequency(&radio)?,
        90_000_000,
        "broadcast frequency did not tune"
    );
    assert_eq!(
        radio.receiver_frequencies()?,
        [145_500_000, 433_500_000],
        "broadcast tuning changed a VFO receiver"
    );
    assert_eq!(radio.screen()?.state, View::Home, "expected Home");
    assert!(radio.fm_mode()?, "FM Radio Mode did not persist");
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_broadcast_mode_mutes_vfo_and_column_one_audio()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = tuned_radio()?;
    radio.set_fm_mode(true)?;
    radio.advance(200)?;
    assert_eq!(
        num(&radio.cpu, 0xc23e_5d22, 2)?,
        0,
        "broadcast timer still pending"
    );
    radio.set_signal(145_500_000, 128)?;
    radio.set_signal(433_500_000, 128)?;
    radio.advance(26)?;
    assert_eq!(
        radio.squelch_open()?,
        [true, true],
        "VFO squelch did not open"
    );
    assert_eq!(
        radio.meter_samples()?,
        [128, 128],
        "VFO meters did not follow signals"
    );
    assert_eq!(gates(&radio)?, [0, 0, 0], "VFO gates not closed");
    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert_eq!(energy, 0.0, "FM Radio Mode leaked VFO audio");
    assert_eq!((f700, f1100), (0.0, 0.0), "unexpected VFO spectrum");
    let (column_one, fraction) = measure_column(&mut radio, 1, 700.0, 20)?;
    assert_eq!(column_one, 0.0, "broadcast column leaked into VFO mix");
    assert_eq!(fraction, 0.0, "broadcast column tone fraction");

    // Returning to the normal VFO mix restores both tones.
    radio.set_fm_mode(false)?;
    radio.advance(26)?;
    assert_eq!(
        radio.squelch_open()?,
        [true, true],
        "VFO squelch did not stay open after return"
    );
    assert_eq!(
        radio.meter_samples()?,
        [128, 128],
        "VFO meters did not stay open after return"
    );
    assert_eq!(
        radio.dsp_memory(0x1182_9da5, 2)?,
        0x0101,
        "VFO gates did not return"
    );
    let (energy, f700, f1100) = measure(&mut radio, 20)?;
    assert!(energy > 0.0, "FM mode off produced no audio");
    assert!(f700 > 0.2, "700 Hz fraction {f700}");
    assert!(f1100 > 0.2, "1100 Hz fraction {f1100}");
    assert!(
        f700 + f1100 > 0.99,
        "unexpected mixed spectrum {f700} {f1100}"
    );
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_broadcast_tuning_keeps_column_one_muted() -> Result<(), Box<dyn std::error::Error>>
{
    let mut radio = tuned_radio()?;
    radio.set_fm_mode(true)?;
    radio.advance(200)?;
    assert_eq!(
        num(&radio.cpu, 0xc23e_5d22, 2)?,
        0,
        "broadcast timer still pending"
    );

    // Tuning the broadcast receiver opens the VFO gates on the guest, but
    // the broadcast gate stays closed because the receiver model supplies
    // only A/B ADC channels. The broadcast squelch record at 0xc23e4764
    // therefore remains closed and column 1 stays silent.
    tune_broadcast(&mut radio, 90_000)?;
    radio.set_signal(90_000_000, 128)?;
    radio.set_signal(145_500_000, 128)?;
    radio.set_signal(433_500_000, 128)?;
    radio.advance(26)?;
    assert_eq!(
        broadcast_frequency(&radio)?,
        90_000_000,
        "broadcast frequency did not tune"
    );
    assert_eq!(
        radio.receiver_frequencies()?,
        [145_500_000, 433_500_000],
        "broadcast tuning changed a VFO receiver"
    );
    assert_eq!(
        radio.squelch_open()?,
        [true, true],
        "VFO squelch did not stay open"
    );
    assert_eq!(
        radio.meter_samples()?,
        [128, 128],
        "VFO meters did not stay open"
    );
    assert_eq!(gates(&radio)?, [1, 1, 0], "unexpected tuned gates");
    assert_eq!(
        num(&radio.cpu, BROADCAST_SQUELCH, 1)?,
        0,
        "broadcast squelch unexpectedly open"
    );
    assert_eq!(
        num(&radio.cpu, ADC + 4 * 17, 4)?,
        0,
        "broadcast ADC channel 17 unexpectedly driven"
    );
    assert_eq!(
        num(&radio.cpu, ADC + 4 * 18, 4)?,
        0,
        "broadcast ADC channel 18 unexpectedly driven"
    );
    let (vfo_energy, f700, f1100) = measure(&mut radio, 20)?;
    assert!(
        vfo_energy > 0.0,
        "tuned broadcast state produced no VFO audio"
    );
    assert!(f700 > 0.2, "700 Hz fraction {f700}");
    assert!(f1100 > 0.2, "1100 Hz fraction {f1100}");
    assert!(
        f700 + f1100 > 0.99,
        "unexpected tuned spectrum {f700} {f1100}"
    );
    let (column_one, _) = measure_column(&mut radio, 1, 700.0, 20)?;
    assert!(
        column_one < vfo_energy * 1e-6,
        "broadcast column leaked {column_one} of {vfo_energy}"
    );
    check_irqs(&radio);
    Ok(())
}
