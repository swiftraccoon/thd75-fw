// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Native APRS receive checks in firmware DSP mode.

use super::{check_irqs, stock};
use crate::{AprsReport, DspMode, PanelKey, Radio, Snapshot, View, dsp};
use anyhow::{Context as _, Result};
use std::ops::Range;

const RATE: u32 = dsp::Block::PCM_RATE;
const APRS_HZ: u32 = 144_000_000;

fn feed(radio: &mut Radio, samples: &[i16]) -> Result<String> {
    let mut digest = dsp::BlockDigest::default();
    for chunk in samples.chunks(24) {
        let mut input = [0; 144];
        for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(chunk) {
            row[0] = u32::from(sample.cast_unsigned()) << 16;
        }
        digest.update_tx(&radio.dsp_input(&input)?);
    }
    for _ in 0..40 {
        digest.update_tx(&radio.dsp_input(&[0; 144])?);
    }
    Ok(digest.finish())
}

fn read_words<const N: usize>(radio: &Radio, base: u32) -> Result<[u32; N]> {
    let mut words = [0; N];
    for (index, word) in words.iter_mut().enumerate() {
        let address = base + 4 * u32::try_from(index)?;
        *word = u32::try_from(radio.dsp_memory(address, 4)?)?;
    }
    Ok(words)
}

fn filter_block(radio: &Radio) -> Result<[u32; 96]> {
    let mut words = [0_u32; 96];
    for (word, sample) in words.iter_mut().zip(read_words::<24>(radio, 0x1182_d3c8)?) {
        *word = sample;
    }
    Ok(words)
}

fn afsk_report() -> Result<AprsReport> {
    "aprs:N0CALL:40100000:-76200000".parse()
}

// Pad the shorter waveform with silence so all three feeds have the same
// length and their digests are comparable.
fn afsk_waveforms() -> Result<(Vec<i16>, Vec<i16>, Vec<i16>)> {
    let report = afsk_report()?;
    let frame = report.ax25_frame();
    let mut samples = AprsReport::bell202(&frame, RATE)?;
    let mut corrupt = frame;
    let last = corrupt.last_mut().context("short AX.25 frame")?;
    *last ^= 1;
    let mut damaged = AprsReport::bell202(&corrupt, RATE)?;
    let len = samples.len().max(damaged.len());
    samples.resize(len, 0);
    damaged.resize(len, 0);
    let silence = vec![0_i16; len];
    Ok((samples, damaged, silence))
}

fn enable_aprs(radio: &mut Radio) -> Result<()> {
    let before = radio.dsp_blocks().context("missing DSP block count")?;
    radio.tap(PanelKey::Function)?;
    radio.tap(PanelKey::Digit(5))?;
    let expected = before.checked_add(20).context("DSP block count overflow")?;
    assert_eq!(radio.dsp_blocks(), Some(expected), "enable did not advance");
    assert_reset_pending(radio)?;
    assert_eq!(
        radio.dsp_memory(0x1183_5b50 + 0x248, 1)?,
        0,
        "shared filter ready before reset"
    );
    Ok(())
}

fn assert_reset_pending(radio: &Radio) -> Result<()> {
    assert_eq!(
        radio.dsp_memory(0x1182_d5a8 + 56, 4)?,
        0x01ff_000f,
        "pending channel reset flags"
    );
    Ok(())
}

fn assert_reset_consumed(radio: &Radio) -> Result<()> {
    assert_eq!(
        radio.dsp_memory(0x1182_d5a8 + 56, 4)?,
        0,
        "consumed channel reset flags"
    );
    assert_eq!(
        radio.dsp_memory(0x1183_5b50 + 0x248, 1)?,
        1,
        "shared filter ready after reset"
    );
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct Observation {
    blocks: u64,
    tx: String,
    filter: String,
    receive: String,
    filter_nonzero: usize,
    receive_nonzero: usize,
    replies: Vec<[u8; 20]>,
    stations: Vec<String>,
    listening: bool,
    squelch_open: [bool; 2],
    ring: Vec<u8>,
}

fn observe(radio: &mut Radio, samples: &[i16]) -> Result<Observation> {
    let mut tx = dsp::BlockDigest::default();
    let mut filter = dsp::BlockDigest::default();
    let mut receive = dsp::BlockDigest::default();
    let mut filter_nonzero = 0;
    let mut receive_nonzero = 0;
    let mut replies = Vec::new();
    let mut count = radio.telemetry().dsp_replies;
    let total = samples.len().div_ceil(24) + 40;
    let mut samples = samples.iter().copied().chain(std::iter::repeat(0));
    for _ in 0..total {
        let mut input = [0; 144];
        for (row, sample) in input
            .as_chunks_mut::<6>()
            .0
            .iter_mut()
            .zip(samples.by_ref().take(24))
        {
            row[0] = u32::from(sample.cast_unsigned()) << 16;
        }
        let output = radio.dsp_input(&input)?;
        tx.update_tx(&output);
        let filter_words = filter_block(radio)?;
        filter.update_tx(&filter_words);
        if filter_words
            .iter()
            .take(24)
            .any(|&word| word & 0x7fff_ffff != 0)
        {
            filter_nonzero += 1;
        }
        for base in [0x1182_c978, 0x1182_cbb8] {
            let receive_words = read_words::<96>(radio, base)?;
            receive.update_tx(&receive_words);
            if receive_words.iter().any(|&word| word != 0) {
                receive_nonzero += 1;
            }
        }
        let now = radio.telemetry().dsp_replies;
        if now != count {
            assert!(
                now == count.checked_add(1).context("DSP reply count overflow")?,
                "multiple DSP replies in one block"
            );
            let mut packet = [0; 20];
            radio.cpu.mem_read(crate::peer::RX, &mut packet)?;
            replies.push(packet);
            count = now;
        }
    }
    let observation = Observation {
        blocks: radio.dsp_blocks().context("missing DSP block count")?,
        tx: tx.finish(),
        filter: filter.finish(),
        receive: receive.finish(),
        filter_nonzero,
        receive_nonzero,
        replies,
        stations: radio.aprs_station_list()?,
        listening: radio.aprs_listening()?,
        squelch_open: radio.squelch_open()?,
        ring: radio.cpu.mem_read_as_vec(
            u64::from(dsp::APRS_RING),
            usize::try_from(dsp::APRS_RING_BYTES)?,
        )?,
    };
    check_irqs(radio);
    Ok(observation)
}

// Start every waveform from the same snapshot so timing and prior state
// are identical.
fn observe_cases(
    radio: &mut Radio,
    start: &Snapshot,
    valid_waveform: &[i16],
    damaged_waveform: &[i16],
    silent_waveform: &[i16],
) -> Result<(Observation, Observation, Observation)> {
    let valid = observe(radio, valid_waveform)?;
    radio.rewind(start)?;
    let damaged = observe(radio, damaged_waveform)?;
    radio.rewind(start)?;
    let silent = observe(radio, silent_waveform)?;
    radio.rewind(start)?;
    Ok((valid, damaged, silent))
}

// V1.03 group 3 command 0x91 is the native APRS receive report
// (builder 0x80006760). Search every reply instead of assuming the last.
fn native_aprs_replies(observation: &Observation) -> impl Iterator<Item = [u8; 20]> + '_ {
    observation
        .replies
        .iter()
        .copied()
        .filter(|&[group, command, ..]| group & 0x7f == 3 && command == 0x91)
}

fn assert_aprs_descriptor(reply: &[u8; 20], offset: u16, length: u16, label: &str) -> Result<()> {
    let descriptor = reply
        .get(3..8)
        .and_then(|bytes| bytes.first_chunk::<5>())
        .context("short APRS descriptor")?;
    let [
        descriptor_length,
        offset_low,
        offset_high,
        length_low,
        length_high,
    ] = *descriptor;
    assert!(descriptor_length == 4, "{label}: APRS descriptor length");
    assert!(
        u16::from_le_bytes([offset_low, offset_high]) == offset,
        "{label}: APRS descriptor offset"
    );
    assert!(
        u16::from_le_bytes([length_low, length_high]) == length,
        "{label}: APRS descriptor length"
    );
    assert!(
        reply[8..].iter().all(|&byte| byte == 0),
        "{label}: APRS descriptor padding"
    );
    Ok(())
}

fn feed_aprs(radio: &mut Radio, samples: &[i16]) -> Result<Vec<[u8; 20]>> {
    let mut replies = Vec::new();
    let mut count = radio.telemetry().dsp_replies;
    let total = samples.len().div_ceil(24) + 40;
    let mut samples = samples.iter().copied().chain(std::iter::repeat(0));
    for _ in 0..total {
        let mut input = [0; 144];
        for (row, sample) in input
            .as_chunks_mut::<6>()
            .0
            .iter_mut()
            .zip(samples.by_ref().take(24))
        {
            row[0] = u32::from(sample.cast_unsigned()) << 16;
        }
        let _output = radio.dsp_input(&input)?;
        let now = radio.telemetry().dsp_replies;
        if now != count {
            assert!(
                now == count.checked_add(1).context("DSP reply count overflow")?,
                "multiple DSP replies in one block"
            );
            let mut packet = [0; 20];
            radio.cpu.mem_read(crate::peer::RX, &mut packet)?;
            replies.push(packet);
            count = now;
        }
    }
    Ok(replies)
}

fn assert_aprs_cursor(radio: &Radio, expected: usize, label: &str) -> Result<()> {
    assert_eq!(
        radio.dsp_memory(0x1183_625c, 2)?,
        u64::try_from(expected % 0x1000)?,
        "{label} ring cursor"
    );
    Ok(())
}

fn assert_aprs_ring_bytes(ring: &[u8], range: Range<usize>, expected: &[u8], label: &str) {
    assert_eq!(ring.get(range), Some(expected), "{label}");
}

fn fill_aprs_ring(
    radio: &mut Radio,
    waveform: &[i16],
    start_offset: usize,
    frames: u32,
    length: usize,
) -> Result<usize> {
    let mut offset = start_offset;
    for index in 0..frames {
        let replies = feed_aprs(radio, waveform)?;
        let native: Vec<_> = replies
            .iter()
            .copied()
            .filter(|&[group, command, ..]| group & 0x7f == 3 && command == 0x91)
            .collect();
        assert_eq!(native.len(), 1, "fill APRS reply count at {index}");
        let reply = native.first().context("missing fill APRS reply")?;
        assert_aprs_descriptor(
            reply,
            u16::try_from(offset % 0x1000)?,
            u16::try_from(length)?,
            &format!("fill reply at {index}"),
        )?;
        offset += length;
    }
    Ok(offset)
}

fn assert_aprs_next_after_wrap(
    radio: &mut Radio,
    waveform: &[i16],
    first_bytes: &[u8],
    second_bytes: &[u8],
) -> Result<()> {
    let next_obs = observe(radio, waveform)?;
    assert_eq!(next_obs.stations, ["N0CALL", "K1ABC"], "next station list");
    let next_reply = native_aprs_replies(&next_obs)
        .next()
        .context("missing next APRS reply")?;
    assert_aprs_descriptor(
        &next_reply,
        0x23,
        u16::try_from(first_bytes.len())?,
        "next reply",
    )?;
    assert_aprs_cursor(radio, 0x23 + first_bytes.len(), "next")?;
    assert_aprs_ring_bytes(
        &next_obs.ring,
        0x23..0x23 + first_bytes.len(),
        first_bytes,
        "next ring bytes",
    );
    assert_aprs_ring_bytes(
        &next_obs.ring,
        0xff0..0x1000,
        second_bytes.get(..0x10).context("short wrap tail source")?,
        "retained wrapped tail",
    );
    assert_aprs_ring_bytes(
        &next_obs.ring,
        0x66..0x99,
        first_bytes,
        "retained fill ring bytes",
    );
    Ok(())
}

fn assert_no_aprs_report(observation: &Observation, label: &str) {
    assert!(
        observation.stations.is_empty(),
        "{label} unexpected APRS stations {:?}",
        observation.stations
    );
    assert_eq!(
        native_aprs_replies(observation).count(),
        0,
        "{label} unexpected native APRS reply"
    );
}

fn assert_aprs_frame(observation: &Observation, label: &str) -> Result<()> {
    let frame = afsk_report()?.ax25_frame();
    let expected = frame.get(..frame.len() - 2).context("short AX.25 frame")?;
    assert_eq!(observation.stations, ["N0CALL"], "{label} station");
    assert_eq!(
        native_aprs_replies(observation).count(),
        1,
        "{label} native APRS reply"
    );
    assert_eq!(
        observation.ring.get(..expected.len()),
        Some(expected),
        "{label} ring bytes"
    );
    assert!(
        observation
            .ring
            .get(expected.len()..)
            .is_some_and(|rest| rest.iter().all(|&byte| byte == 0)),
        "{label} ring tail bytes"
    );
    Ok(())
}

fn assert_empty_aprs(observation: &Observation, label: &str) {
    assert!(
        observation.stations.is_empty(),
        "{label} unexpected APRS stations {:?}",
        observation.stations
    );
    assert_eq!(
        native_aprs_replies(observation).count(),
        0,
        "{label} unexpected native APRS reply"
    );
    assert!(
        observation.ring.iter().all(|&byte| byte == 0),
        "{label} ring bytes"
    );
}

fn assert_distinct_audio(observations: &[(&str, &str)]) {
    for (index, &(label, audio)) in observations.iter().enumerate() {
        for &(other_label, other) in observations.iter().skip(index + 1) {
            assert_ne!(audio, other, "{label} audio matched {other_label}");
        }
    }
}

fn assert_distinct_controls(observations: &[(&str, &Observation)]) {
    for (index, &(label, observation)) in observations.iter().enumerate() {
        for &(other_label, other) in observations.iter().skip(index + 1) {
            assert_ne!(
                observation.filter, other.filter,
                "{label} filter matched {other_label}"
            );
            assert_ne!(
                observation.receive, other.receive,
                "{label} receive matched {other_label}"
            );
        }
    }
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_bell202_waveform_reaches_fm_audio() -> Result<(), Box<dyn std::error::Error>> {
    let (samples, damaged, silence) = afsk_waveforms()?;

    // The open FM receiver produces audio for both waveforms. APRS
    // report presence is classified separately.
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(APRS_HZ, 128)?;
    let start = radio.snapshot()?;
    let valid = feed(&mut radio, &samples)?;
    let blocks = radio.dsp_blocks().context("missing DSP block count")?;
    assert_eq!(
        radio.squelch_open()?,
        [true, false],
        "receiver did not open"
    );
    assert!(blocks > 201, "waveform did not advance past block 201");
    radio.rewind(&start)?;
    let damaged_audio = feed(&mut radio, &damaged)?;
    assert_eq!(radio.dsp_blocks(), Some(blocks), "damaged block count");
    assert_eq!(
        radio.squelch_open()?,
        [true, false],
        "damaged receiver closed"
    );
    radio.rewind(&start)?;
    let silent = feed(&mut radio, &silence)?;
    assert_eq!(radio.dsp_blocks(), Some(blocks), "silent block count");
    assert_eq!(
        radio.squelch_open()?,
        [true, false],
        "silent receiver closed"
    );
    assert_distinct_audio(&[
        ("valid", &valid),
        ("damaged", &damaged_audio),
        ("silent", &silent),
    ]);
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_enable_queues_the_channel_reset() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;

    // F+5 queues the full channel reset. The shared filter is not ready
    // until the DSP consumes the pending flags.
    enable_aprs(&mut radio)?;

    // The reset stays pending through block 29 and is consumed at block
    // 30, when the shared filter becomes ready. Continue through the
    // APRS copy loop at block 56 and the channel status replies at
    // blocks 56 and 57.
    for block in 21..=60 {
        let _output = radio.dsp_input(&[0; 144])?;
        assert_eq!(radio.dsp_blocks(), Some(block), "block count");
        if block == 29 {
            assert_reset_pending(&radio)?;
        }
        if block == 30 {
            assert_reset_consumed(&radio)?;
        }
    }
    assert!(radio.aprs_listening()?, "APRS receiver not listening");
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_bell202_prefix_reaches_guest_filter() -> Result<(), Box<dyn std::error::Error>>
{
    let samples = afsk_report()?.afsk(RATE)?;
    let silence = vec![0_i16; samples.len()];

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    assert!(!radio.aprs_listening()?, "APRS listening before enable");
    enable_aprs(&mut radio)?;
    let start = radio.snapshot()?;

    // Feed the first 35 blocks after enable. The reset is consumed at
    // block 30 and the shared filter becomes ready. Stop at block 55,
    // before the APRS copy loop at block 56. The serial TX audio is
    // still gated by squelch, so observe the DSP receive buffer and the
    // guest filter output instead of the muted audio. Both FCS variants
    // share this prefix; only the signal versus silence control differs.
    let feed_prefix = |radio: &mut Radio, samples: &[i16]| -> Result<(String, String)> {
        let mut samples = samples.iter().copied().chain(std::iter::repeat(0));
        for block in 21..=55 {
            let mut input = [0; 144];
            for (row, sample) in input
                .as_chunks_mut::<6>()
                .0
                .iter_mut()
                .zip(samples.by_ref().take(24))
            {
                row[0] = u32::from(sample.cast_unsigned()) << 16;
            }
            let _output = radio.dsp_input(&input)?;
            assert_eq!(radio.dsp_blocks(), Some(block), "block count");
            if block == 29 {
                assert_reset_pending(radio)?;
            }
            if block == 30 {
                assert_reset_consumed(radio)?;
            }
        }
        // The guest filter output is the second high-pass filter's 24
        // float samples at 0x1182D3C8, before the squelch gate.
        let mut filter = dsp::BlockDigest::default();
        filter.update_tx(&filter_block(radio)?);
        // The DSP receive buffer holds the 24 six-word input rows in
        // two banks. The signal must reach at least one bank.
        let mut receive = dsp::BlockDigest::default();
        for base in [0x1182_c978, 0x1182_cbb8] {
            receive.update_tx(&read_words::<96>(radio, base)?);
        }
        assert!(radio.aprs_listening()?, "APRS receiver not listening");
        check_irqs(radio);
        Ok((receive.finish(), filter.finish()))
    };

    let (valid_rx, valid_filter) = feed_prefix(&mut radio, &samples)?;
    radio.rewind(&start)?;
    let (silent_rx, silent_filter) = feed_prefix(&mut radio, &silence)?;
    radio.rewind(&start)?;
    let (repeat_rx, repeat_filter) = feed_prefix(&mut radio, &samples)?;
    assert_eq!(
        (valid_rx.as_str(), valid_filter.as_str()),
        (repeat_rx.as_str(), repeat_filter.as_str()),
        "fresh snapshot did not reproduce the signal"
    );
    assert_ne!(
        valid_rx, silent_rx,
        "DSP receive buffer did not see the signal"
    );
    assert_ne!(
        valid_filter, silent_filter,
        "guest filter did not see the signal"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_open_afsk_advances_past_220() -> Result<(), Box<dyn std::error::Error>> {
    let (samples, damaged, silence) = afsk_waveforms()?;

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    enable_aprs(&mut radio)?;
    assert!(radio.aprs_listening()?, "APRS receiver not listening");

    // Opening the carrier after F+5 settles the receiver through block
    // 220. The queued reset is consumed at block 30 and the shared filter
    // is ready before the waveform starts at block 221.
    radio.set_signal(APRS_HZ, 128)?;
    assert_eq!(radio.dsp_blocks(), Some(220), "signal did not advance");
    assert_reset_consumed(&radio)?;
    assert_eq!(
        radio.squelch_open()?,
        [true, false],
        "receiver did not open"
    );
    let start = radio.snapshot()?;

    let (valid, damaged, silent) = observe_cases(&mut radio, &start, &samples, &damaged, &silence)?;
    let expected = 220 + u64::try_from(samples.len().div_ceil(24) + 40)?;
    for (label, observation) in [
        ("valid", &valid),
        ("damaged", &damaged),
        ("silent", &silent),
    ] {
        assert_eq!(observation.blocks, expected, "{label} block count");
        assert_eq!(
            observation.squelch_open,
            [true, false],
            "{label} receiver did not stay open"
        );
        assert!(observation.listening, "{label} APRS receiver not listening");
    }
    assert!(
        valid.filter_nonzero > 0,
        "valid filter did not see the signal"
    );
    assert!(
        valid.receive_nonzero > 0,
        "valid receive buffer did not see the signal"
    );
    assert!(
        damaged.filter_nonzero > 0,
        "damaged filter did not see the signal"
    );
    assert!(
        damaged.receive_nonzero > 0,
        "damaged receive buffer did not see the signal"
    );
    assert_eq!(silent.filter_nonzero, 0, "silent filter was nonzero");
    assert_eq!(
        silent.receive_nonzero, 0,
        "silent receive buffer was nonzero"
    );
    assert_distinct_audio(&[
        ("valid", &valid.tx),
        ("damaged", &damaged.tx),
        ("silent", &silent.tx),
    ]);
    assert_distinct_controls(&[
        ("valid", &valid),
        ("damaged", &damaged),
        ("silent", &silent),
    ]);
    assert_aprs_frame(&valid, "valid")?;
    assert_empty_aprs(&damaged, "damaged");
    assert_empty_aprs(&silent, "silent");
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_bell202_advances_past_56() -> Result<(), Box<dyn std::error::Error>> {
    let (samples, damaged, silence) = afsk_waveforms()?;

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    enable_aprs(&mut radio)?;
    let start = radio.snapshot()?;

    // Feed each complete waveform from block 21. The squelch stays closed
    // without an open carrier, so observe the guest filter and DSP
    // receive buffer across the APRS copy loop at block 56. All three
    // feeds have the same length; the damaged and silent waveforms are
    // negative APRS controls from the same snapshot.
    let (valid, damaged, silent) = observe_cases(&mut radio, &start, &samples, &damaged, &silence)?;
    let expected = 20 + u64::try_from(samples.len().div_ceil(24) + 40)?;
    for (label, observation) in [
        ("valid", &valid),
        ("damaged", &damaged),
        ("silent", &silent),
    ] {
        assert_eq!(observation.blocks, expected, "{label} block count");
        assert!(
            observation.blocks > 56,
            "{label} did not advance past block 56"
        );
        assert_eq!(
            observation.squelch_open,
            [false, false],
            "{label} squelch opened without a carrier"
        );
        assert!(observation.listening, "{label} APRS receiver not listening");
    }
    assert!(valid.filter_nonzero > 0, "valid filter was silent");
    assert!(damaged.filter_nonzero > 0, "damaged filter was silent");
    assert_eq!(silent.filter_nonzero, 0, "silent filter was nonzero");
    assert!(valid.receive_nonzero > 0, "valid receive buffer was silent");
    assert!(
        damaged.receive_nonzero > 0,
        "damaged receive buffer was silent"
    );
    assert_eq!(
        silent.receive_nonzero, 0,
        "silent receive buffer was nonzero"
    );
    assert_distinct_controls(&[
        ("valid", &valid),
        ("damaged", &damaged),
        ("silent", &silent),
    ]);
    assert_aprs_frame(&valid, "valid")?;
    assert_empty_aprs(&damaged, "damaged");
    assert_empty_aprs(&silent, "silent");
    Ok(())
}

fn select_aprs_9600(radio: &mut Radio) -> Result<()> {
    use crate::Key;
    radio.select_menu("505")?;
    radio.press(Key::Enter)?;
    radio.turn(1)?;
    radio.save_edit()?;
    assert_eq!(
        radio.screen()?.code.as_deref(),
        Some("505"),
        "menu 505 did not return to its item"
    );
    radio.press(Key::Menu)?;
    assert_eq!(
        radio.cpu.mem_read_as_vec(0xc23e_525d, 1)?,
        [1],
        "menu 505 did not select 9600 bps"
    );
    Ok(())
}

fn g3ruh_bits(frame: &[u8]) -> Vec<bool> {
    let mut bits = Vec::new();
    for _ in 0..64 {
        for shift in 0..8 {
            bits.push((0x7e_u8 >> shift & 1) != 0);
        }
    }
    let mut ones = 0_u8;
    for &byte in frame {
        for shift in 0..8 {
            let bit = (byte >> shift & 1) != 0;
            bits.push(bit);
            if bit {
                ones += 1;
                if ones == 5 {
                    bits.push(false);
                    ones = 0;
                }
            } else {
                ones = 0;
            }
        }
    }
    for _ in 0..64 {
        for shift in 0..8 {
            bits.push((0x7e_u8 >> shift & 1) != 0);
        }
    }
    bits
}

fn g3ruh_9600(frame: &[u8], sample_rate: u32) -> Result<Vec<i16>> {
    assert!(
        sample_rate != 0 && sample_rate.is_multiple_of(9600),
        "sample rate must be a nonzero multiple of 9600"
    );
    let samples_per_bit = usize::try_from(sample_rate / 9600)?;
    let bits = g3ruh_bits(frame);
    let capacity = bits
        .len()
        .checked_mul(samples_per_bit)
        .context("9600 waveform too long")?;
    let mut samples = Vec::with_capacity(capacity);
    let mut state = 0_u32;
    let mut level = 0_u32;
    for bit in bits {
        // G3RUH modulates NRZI first: a zero bit toggles the line level.
        // The scrambler then XORs that level with the 17-bit feedback.
        if !bit {
            level ^= 1;
        }
        let feedback = ((state >> 16) ^ (state >> 11)) & 1;
        let scrambled = level ^ feedback;
        state = ((state << 1) | scrambled) & 0x1_ffff;
        let sample = if scrambled != 0 { 8192_i16 } else { -8192_i16 };
        samples.extend(std::iter::repeat_n(sample, samples_per_bit));
    }
    Ok(samples)
}

// After the last bit of the waveform, silence slices to a constant zero
// line bit. The descrambler keeps running and the decoder writes those
// descrambled bits after the frame. Return the expected bytes LSB-first.
fn g3ruh_idle_bytes(frame: &[u8], count: usize) -> Vec<u8> {
    let bits = g3ruh_bits(frame);
    let mut state = 0_u32;
    let mut level = 0_u32;
    for bit in bits {
        if !bit {
            level ^= 1;
        }
        let feedback = ((state >> 16) ^ (state >> 11)) & 1;
        let scrambled = level ^ feedback;
        state = ((state << 1) | scrambled) & 0x1_ffff;
    }
    let mut previous = level;
    let mut output = Vec::with_capacity(count);
    for _ in 0..count {
        let mut byte = 0_u8;
        for shift in 0..8 {
            let feedback = ((state >> 16) ^ (state >> 11)) & 1;
            let line = feedback;
            state = (state << 1) & 0x1_ffff;
            let bit = line == previous;
            previous = line;
            if bit {
                byte |= 1_u8 << shift;
            }
        }
        output.push(byte);
    }
    output
}

// Pad every 9600 feed to the same length so all four observations share
// one snapshot, duration and signal.
fn g3ruh_waveforms() -> Result<[Vec<i16>; 4]> {
    let report = afsk_report()?;
    let frame = report.ax25_frame();
    let mut corrupt = frame.clone();
    let last = corrupt.last_mut().context("short AX.25 frame")?;
    *last ^= 1;
    let mut valid = g3ruh_9600(&frame, RATE)?;
    let mut damaged = g3ruh_9600(&corrupt, RATE)?;
    let mut bell202 = AprsReport::bell202(&frame, RATE)?;
    let len = valid.len().max(damaged.len()).max(bell202.len());
    valid.resize(len, 0);
    damaged.resize(len, 0);
    bell202.resize(len, 0);
    let silence = vec![0_i16; len];
    Ok([valid, damaged, bell202, silence])
}

// Read the shared source ring from APRS_SOURCE. The 9600 decoder writes
// a leading zero at +0, the AX.25 payload at +1, a zero separator after
// the payload and then descrambled idle-line bytes.
fn source_ring_bytes(radio: &Radio, len: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(len);
    for index in 0..len {
        let offset = u32::try_from(index)?;
        bytes.push(u8::try_from(radio.dsp_memory(0x8000_b4b0 + offset, 1)?)?);
    }
    Ok(bytes)
}

fn assert_aprs_mailbox_empty(radio: &Radio, label: &str) -> Result<()> {
    let empty = 0x1183_a308_u64 + 0x18;
    let head = radio.dsp_memory(0x1183_a308 + 0x18, 4)?;
    let tail = radio.dsp_memory(0x1183_a308 + 0x1c, 4)?;
    assert!(
        head == empty && tail == empty,
        "{label}: unexpected APRS mailbox head {head:#x} tail {tail:#x}"
    );
    Ok(())
}

fn assert_9600_source_ring(ring: &[u8], payload: &[u8], idle: &[u8], label: &str) {
    assert!(ring.first() == Some(&0), "{label}: leading byte");
    assert!(
        ring.get(1..1 + payload.len()) == Some(payload),
        "{label}: decoded AX.25 payload"
    );
    assert!(
        ring.get(1 + payload.len()) == Some(&0),
        "{label}: separator"
    );
    assert!(
        ring.get(1 + payload.len() + 1..) == Some(idle),
        "{label}: idle bytes"
    );
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_9600_panel() -> Result<(), Box<dyn std::error::Error>> {
    let report = afsk_report()?;
    let frame = report.ax25_frame();
    let mut active = g3ruh_9600(&frame, RATE)?;
    let mut bell202 = AprsReport::bell202(&frame, RATE)?;
    let len = active.len().max(bell202.len());
    active.resize(len, 0);
    bell202.resize(len, 0);
    let silence = vec![0_i16; len];

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    select_aprs_9600(&mut radio)?;
    let start = radio.dsp_blocks().context("missing DSP block count")?;
    let silent = observe(&mut radio, &silence)?;
    assert!(silent.blocks > start, "silence did not advance the DSP");
    assert_no_aprs_report(&silent, "9600 silence");
    assert_eq!(
        radio.cpu.mem_read_as_vec(0xc23e_525d, 1)?,
        [1],
        "9600 mode changed after silence"
    );
    let active = observe(&mut radio, &active)?;
    assert!(
        active.blocks > silent.blocks,
        "active 9600 did not advance the DSP"
    );
    assert_no_aprs_report(&active, "9600 active before enable");
    assert_eq!(
        radio.cpu.mem_read_as_vec(0xc23e_525d, 1)?,
        [1],
        "9600 mode changed after active input"
    );
    let bell = observe(&mut radio, &bell202)?;
    assert_distinct_controls(&[
        ("9600 active", &active),
        ("9600 Bell 202", &bell),
        ("9600 silence", &silent),
    ]);
    assert_no_aprs_report(&bell, "9600 Bell 202");
    assert_eq!(
        radio.cpu.mem_read_as_vec(0xc23e_525d, 1)?,
        [1],
        "9600 mode changed after Bell 202 input"
    );
    Ok(())
}

fn assert_9600_descriptor(radio: &Radio) -> Result<()> {
    assert_eq!(
        radio.dsp_memory(0x1183_5b80, 2)?,
        28,
        "9600 descriptor did not select 28 taps"
    );
    assert_eq!(
        radio.dsp_memory(0x1183_5b82, 2)?,
        24,
        "9600 descriptor did not select 24 samples"
    );
    assert_eq!(
        radio.cpu.mem_read_as_vec(0xc23e_525d, 1)?,
        [1],
        "menu 505 did not select 9600 bps"
    );
    Ok(())
}

fn select_9600_checked(radio: &mut Radio) -> Result<()> {
    // Menu 505 selects the 9600 descriptor with 28 taps and 24 samples.
    // The encoder detent advances the guest through the startup channel
    // reset, so the shared filter is ready before F+5.
    select_aprs_9600(radio)?;
    assert_9600_descriptor(radio)?;
    assert_reset_consumed(radio)?;
    assert_eq!(
        radio.dsp_blocks(),
        Some(142),
        "menu 505 did not advance the DSP"
    );
    let before = radio.telemetry();
    assert_eq!(before.ticks, 117, "menu 505 tick count");
    assert_eq!(before.dsp_sent, 32, "menu 505 DSP command count");
    assert_eq!(before.dsp_replies, 8, "menu 505 DSP reply count");
    assert_eq!(before.dsp_timeouts, 0, "menu 505 DSP timeouts");
    assert!(!radio.aprs_listening()?, "APRS listening before F+5");
    Ok(())
}

fn press_f_checked(radio: &mut Radio) -> Result<()> {
    // Pressing F alone leaves the DSP block count and mailbox counters
    // unchanged. The following 5 enables the 9600 APRS listener.
    let before = radio.telemetry();
    radio.tap(PanelKey::Function)?;
    assert_eq!(
        radio.dsp_blocks(),
        Some(142),
        "F changed the DSP block count"
    );
    let after = radio.telemetry();
    assert_eq!(after.ticks, before.ticks, "F changed the tick count");
    assert_eq!(after.dsp_sent, before.dsp_sent, "F changed DSP commands");
    assert_eq!(
        after.dsp_replies, before.dsp_replies,
        "F changed DSP replies"
    );
    assert_eq!(after.dsp_timeouts, 0, "F caused a DSP timeout");
    assert_eq!(radio.screen()?.state, View::Panel, "F left Home");
    assert_eq!(radio.screen()?.code, None, "F opened a menu");
    assert_9600_descriptor(radio)?;
    assert_reset_consumed(radio)?;
    assert!(!radio.aprs_listening()?, "APRS listening after F alone");
    check_irqs(radio);
    Ok(())
}

fn enable_aprs_9600(radio: &mut Radio) -> Result<()> {
    // Pressing 5 after F enables the 9600 APRS listener. The guest sends
    // three DSP commands and advances from block 142 to block 145 without
    // waiting for a tick. The channel reset is already consumed and the
    // 28-tap, 24-sample descriptor stays selected.
    let before = radio.telemetry();
    radio.tap(PanelKey::Digit(5))?;
    assert_eq!(
        radio.dsp_blocks(),
        Some(145),
        "F+5 did not advance to block 145"
    );
    let after = radio.telemetry();
    assert_eq!(after.ticks, before.ticks, "F+5 changed the tick count");
    assert_eq!(
        after.dsp_sent,
        before
            .dsp_sent
            .checked_add(3)
            .context("DSP command count overflow")?,
        "F+5 DSP command count"
    );
    assert_eq!(after.dsp_replies, before.dsp_replies, "F+5 DSP replies");
    assert_eq!(after.dsp_timeouts, 0, "F+5 DSP timeout");
    assert_eq!(radio.screen()?.state, View::Home, "F+5 left Home");
    assert_eq!(radio.screen()?.code, None, "F+5 opened a menu");
    assert_9600_descriptor(radio)?;
    assert_reset_consumed(radio)?;
    assert!(radio.aprs_listening()?, "F+5 APRS receiver not listening");
    check_irqs(radio);
    Ok(())
}

fn check_9600_observations(
    g3ruh: &Observation,
    damaged: &Observation,
    bell: &Observation,
    silent: &Observation,
    expected: u64,
) {
    for (label, observation) in [
        ("9600 G3RUH", g3ruh),
        ("9600 damaged G3RUH", damaged),
        ("9600 Bell 202", bell),
        ("9600 silence", silent),
    ] {
        assert_eq!(observation.blocks, expected, "{label} block count");
        assert_eq!(
            observation.squelch_open,
            [true, false],
            "{label} receiver did not stay open"
        );
        assert!(observation.listening, "{label} APRS receiver not listening");
    }
    assert!(g3ruh.filter_nonzero > 0, "9600 G3RUH filter was silent");
    assert!(
        damaged.filter_nonzero > 0,
        "9600 damaged G3RUH filter was silent"
    );
    assert!(bell.filter_nonzero > 0, "9600 Bell 202 filter was silent");
    assert_eq!(silent.filter_nonzero, 0, "9600 silence filter was nonzero");
    assert!(g3ruh.receive_nonzero > 0, "9600 G3RUH receive was silent");
    assert!(
        damaged.receive_nonzero > 0,
        "9600 damaged G3RUH receive was silent"
    );
    assert!(bell.receive_nonzero > 0, "9600 Bell 202 receive was silent");
    assert_eq!(
        silent.receive_nonzero, 0,
        "9600 silence receive was nonzero"
    );
    assert_distinct_controls(&[
        ("9600 G3RUH", g3ruh),
        ("9600 damaged G3RUH", damaged),
        ("9600 Bell 202", bell),
        ("9600 silence", silent),
    ]);
    assert_distinct_audio(&[
        ("9600 G3RUH", &g3ruh.tx),
        ("9600 damaged G3RUH", &damaged.tx),
        ("9600 Bell 202", &bell.tx),
        ("9600 silence", &silent.tx),
    ]);
    assert_empty_aprs(g3ruh, "9600 G3RUH");
    assert_empty_aprs(damaged, "9600 damaged G3RUH");
    assert_empty_aprs(bell, "9600 Bell 202");
    assert_empty_aprs(silent, "9600 silence");
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_9600_f5_integration() -> Result<(), Box<dyn std::error::Error>> {
    let [g3ruh, damaged, bell202, silence] = g3ruh_waveforms()?;
    let report = afsk_report()?;
    let frame = report.ax25_frame();
    let payload = frame.get(..frame.len() - 2).context("short AX.25 frame")?;
    assert!(payload.len() == 51, "unexpected position frame length");
    let mut damaged_frame = frame.clone();
    *damaged_frame.last_mut().context("short AX.25 frame")? ^= 1;
    let idle_len = 6;
    let ring_len = 1 + payload.len() + 1 + idle_len;
    let g3ruh_idle = g3ruh_idle_bytes(&frame, idle_len);
    let damaged_idle = g3ruh_idle_bytes(&damaged_frame, idle_len);

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    select_9600_checked(&mut radio)?;
    press_f_checked(&mut radio)?;
    enable_aprs_9600(&mut radio)?;
    assert_eq!(radio.dsp_blocks(), Some(145), "F+5 block count");
    assert!(radio.aprs_listening()?, "9600 APRS receiver not listening");

    // Opening the carrier after F+5 settles the receiver through block
    // 345. The queued reset is consumed, the shared filter is ready, and
    // the 28-tap, 24-sample descriptor stays selected.
    radio.set_signal(APRS_HZ, 128)?;
    assert_eq!(radio.dsp_blocks(), Some(345), "signal did not advance");
    assert_reset_consumed(&radio)?;
    assert_9600_descriptor(&radio)?;
    assert_eq!(
        radio.squelch_open()?,
        [true, false],
        "9600 receiver did not open"
    );
    let start = radio.snapshot()?;
    let start_blocks = radio.dsp_blocks().context("missing DSP block count")?;

    // All four feeds start from the same snapshot and have the same
    // length. The valid G3RUH feed decodes the full AX.25 payload into
    // the shared source ring at APRS_SOURCE + 1, but the guest does not
    // accept it: the APRS task 3 mailbox stays empty, the station list
    // stays empty, the receive ring stays zero and no notification is
    // sent. The source ring holds a leading zero, the payload, a zero
    // separator and then descrambled idle-line bytes. The damaged-FCS
    // feed decodes the same payload and leaves the same acceptance
    // state.
    let g3ruh_obs = observe(&mut radio, &g3ruh)?;
    let g3ruh_ring = source_ring_bytes(&radio, ring_len)?;
    assert_aprs_cursor(&radio, 0, "9600 G3RUH")?;
    assert_aprs_mailbox_empty(&radio, "9600 G3RUH")?;
    assert_9600_descriptor(&radio)?;
    radio.rewind(&start)?;
    let damaged_obs = observe(&mut radio, &damaged)?;
    let damaged_ring = source_ring_bytes(&radio, ring_len)?;
    assert_aprs_cursor(&radio, 0, "9600 damaged G3RUH")?;
    assert_aprs_mailbox_empty(&radio, "9600 damaged G3RUH")?;
    assert_9600_descriptor(&radio)?;
    radio.rewind(&start)?;
    let bell_obs = observe(&mut radio, &bell202)?;
    let bell_ring = source_ring_bytes(&radio, ring_len)?;
    assert_aprs_cursor(&radio, 0, "9600 Bell 202")?;
    assert_aprs_mailbox_empty(&radio, "9600 Bell 202")?;
    assert_9600_descriptor(&radio)?;
    radio.rewind(&start)?;
    let silent_obs = observe(&mut radio, &silence)?;
    let silent_ring = source_ring_bytes(&radio, ring_len)?;
    assert_aprs_cursor(&radio, 0, "9600 silence")?;
    assert_aprs_mailbox_empty(&radio, "9600 silence")?;
    assert_9600_descriptor(&radio)?;
    radio.rewind(&start)?;

    assert_9600_source_ring(&g3ruh_ring, payload, &g3ruh_idle, "9600 G3RUH");
    assert_9600_source_ring(&damaged_ring, payload, &damaged_idle, "9600 damaged G3RUH");
    assert!(
        g3ruh_ring != damaged_ring,
        "9600 damaged FCS did not change source bytes"
    );
    assert!(
        bell_ring.iter().all(|&byte| byte == 0),
        "9600 Bell 202 source bytes"
    );
    assert!(
        silent_ring.iter().all(|&byte| byte == 0),
        "9600 silence source bytes"
    );

    let expected = start_blocks + u64::try_from(silence.len().div_ceil(24) + 40)?;
    check_9600_observations(&g3ruh_obs, &damaged_obs, &bell_obs, &silent_obs, expected);
    assert_eq!(radio.dsp_blocks(), Some(start_blocks), "rewind block count");
    assert_reset_consumed(&radio)?;
    assert_9600_descriptor(&radio)?;
    assert!(
        radio.aprs_listening()?,
        "9600 APRS receiver stopped listening"
    );
    assert_eq!(
        radio.squelch_open()?,
        [true, false],
        "9600 receiver closed after rewind"
    );
    assert_eq!(radio.telemetry().dsp_timeouts, 0, "9600 DSP timed out");
    check_irqs(&radio);
    Ok(())
}

fn scalar_decimation(history: &[i16; 76], coefficients: &[i16; 33]) -> Result<[i16; 12]> {
    let mut output = [0_i16; 12];
    for (y, row) in output.iter_mut().zip(history.array_windows::<65>()) {
        let center = *row.get(32).context("short 33-tap window")?;
        let center_tap = *coefficients.get(32).context("short 33-tap coefficients")?;
        let mut total = (1_i32 << 14) + i32::from(center) * i32::from(center_tap);
        for ((left, right), tap) in row.iter().zip(row.iter().rev()).zip(coefficients).take(32) {
            total = total.wrapping_add(i32::from(left.wrapping_add(*right)) * i32::from(*tap));
        }
        *y = u16::try_from((total >> 15) & 0xffff)?.cast_signed();
    }
    Ok(output)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the sine amplitude is bounded to +/-8192"
)]
fn firmware_dsp_aprs_decimation_matches_scalar_history() -> Result<(), Box<dyn std::error::Error>> {
    for (label, hz) in [("1200", 1200.0_f64), ("2200", 2200.0_f64)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        enable_aprs(&mut radio)?;
        radio.set_signal(APRS_HZ, 128)?;
        let mut phase = 0.0_f64;
        let step = std::f64::consts::TAU * hz / 48_000.0;
        let mut samples = Vec::new();
        for _ in 0..(200 * 24) {
            samples.push(i16::try_from((phase.sin() * 8192.0).round() as i32)?);
            phase += step;
        }
        let mut iter = samples.iter().copied();
        let mut previous = [0_i16; 24];
        let mut current = [0_i16; 24];
        let mut guest_output = [0_i16; 12];
        for block in 221..=300 {
            let mut input = [0; 144];
            for (row, sample) in input
                .as_chunks_mut::<6>()
                .0
                .iter_mut()
                .zip(iter.by_ref().take(24))
            {
                row[0] = u32::from(sample.cast_unsigned()) << 16;
            }
            let _ = radio.dsp_input(&input)?;
            if block == 299 {
                for (i, sample) in previous.iter_mut().enumerate() {
                    let offset = u32::try_from(i)?;
                    *sample = u16::try_from(radio.dsp_memory(0x1183_e148 + 2 * offset, 2)?)?
                        .cast_signed();
                }
            }
            if block == 300 {
                for (i, sample) in current.iter_mut().enumerate() {
                    let offset = u32::try_from(i)?;
                    *sample = u16::try_from(radio.dsp_memory(0x1183_e148 + 2 * offset, 2)?)?
                        .cast_signed();
                }
                for (i, sample) in guest_output.iter_mut().enumerate() {
                    let offset = u32::try_from(i)?;
                    *sample = u16::try_from(radio.dsp_memory(0x1183_6170 + 2 * offset, 2)?)?
                        .cast_signed();
                }
            }
        }
        let mut expected_input = [0_i16; 12];
        for (k, index) in [3_usize, 7, 11, 15, 19, 23].into_iter().enumerate() {
            *expected_input.get_mut(k).context("short decimated input")? =
                *previous.get(index).context("short 48 kHz output")?;
            *expected_input
                .get_mut(6 + k)
                .context("short decimated input")? =
                *current.get(index).context("short 48 kHz output")?;
        }
        let mut history = [0_i16; 76];
        for (i, sample) in history.iter_mut().enumerate() {
            let offset = u32::try_from(i)?;
            *sample = u16::try_from(radio.dsp_memory(0x1183_60a8 + 2 * offset, 2)?)?.cast_signed();
        }
        assert!(
            history.iter().skip(64).eq(expected_input.iter()),
            "{label} decimated history"
        );
        let mut coefficients = [0_i16; 33];
        for (i, tap) in coefficients.iter_mut().enumerate() {
            let offset = u32::try_from(i)?;
            *tap = u16::try_from(radio.dsp_memory(0x1183_cd30 + 2 * offset, 2)?)?.cast_signed();
        }
        let expected_output = scalar_decimation(&history, &coefficients)?;
        assert_eq!(guest_output, expected_output, "{label} scalar FIR");
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_bell202_receives_two_frames() -> Result<(), Box<dyn std::error::Error>> {
    let first_report = afsk_report()?;
    let first_frame = first_report.ax25_frame();
    let first_bytes = first_frame
        .get(..first_frame.len() - 2)
        .context("short first AX.25 frame")?;
    let first = first_report.afsk(RATE)?;
    let second_report: AprsReport = "aprs:K1ABC:40100000:-76200000".parse()?;
    let second_frame = second_report.ax25_frame();
    let second_bytes = second_frame
        .get(..second_frame.len() - 2)
        .context("short second AX.25 frame")?;
    let second = second_report.afsk(RATE)?;
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    enable_aprs(&mut radio)?;
    let a = observe(&mut radio, &first)?;
    let b = observe(&mut radio, &second)?;
    assert_eq!(a.stations, ["N0CALL"], "first station");
    assert_eq!(b.stations, ["K1ABC", "N0CALL"], "second station list");
    assert_eq!(native_aprs_replies(&a).count(), 1, "first reply");
    assert_eq!(native_aprs_replies(&b).count(), 1, "second reply");
    let first_reply = native_aprs_replies(&a)
        .next()
        .context("missing first APRS reply")?;
    assert_aprs_descriptor(
        &first_reply,
        0,
        u16::try_from(first_bytes.len())?,
        "first reply",
    )?;
    let second_reply = native_aprs_replies(&b)
        .next()
        .context("missing second APRS reply")?;
    assert_aprs_descriptor(
        &second_reply,
        u16::try_from(first_bytes.len())?,
        u16::try_from(second_bytes.len())?,
        "second reply",
    )?;
    assert_eq!(
        a.ring.get(..first_bytes.len()),
        Some(first_bytes),
        "first ring bytes"
    );
    assert!(
        a.ring
            .get(first_bytes.len()..)
            .is_some_and(|rest| rest.iter().all(|&byte| byte == 0)),
        "first ring tail bytes"
    );
    assert_eq!(
        b.ring.get(..first_bytes.len()),
        Some(first_bytes),
        "retained first ring bytes"
    );
    let second_start = first_bytes.len();
    let second_end = second_start + second_bytes.len();
    assert_eq!(
        b.ring.get(second_start..second_end),
        Some(second_bytes),
        "second ring bytes"
    );
    assert!(
        b.ring
            .get(second_end..)
            .is_some_and(|rest| rest.iter().all(|&byte| byte == 0)),
        "second ring tail bytes"
    );
    Ok(())
}

fn assert_aprs_stations_and_damaged(
    radio: &mut Radio,
    first: &[i16],
    damaged: &[i16],
    second: &[i16],
    first_bytes: &[u8],
    second_bytes: &[u8],
) -> Result<()> {
    let first_obs = observe(radio, first)?;
    assert_eq!(first_obs.stations, ["N0CALL"], "first station");
    assert_aprs_cursor(radio, first_bytes.len(), "first")?;
    let damaged_obs = observe(radio, damaged)?;
    assert_eq!(damaged_obs.stations, ["N0CALL"], "damaged station list");
    assert_eq!(
        native_aprs_replies(&damaged_obs).count(),
        0,
        "damaged APRS reply"
    );
    assert_aprs_cursor(radio, first_bytes.len(), "damaged")?;
    assert_aprs_ring_bytes(
        &damaged_obs.ring,
        0..first_bytes.len(),
        first_bytes,
        "damaged ring bytes",
    );
    let second_obs = observe(radio, second)?;
    assert_eq!(
        second_obs.stations,
        ["K1ABC", "N0CALL"],
        "second station list"
    );
    assert_aprs_cursor(radio, first_bytes.len() + second_bytes.len(), "second")?;
    let second_reply = native_aprs_replies(&second_obs)
        .next()
        .context("missing second APRS reply")?;
    assert_aprs_descriptor(
        &second_reply,
        u16::try_from(first_bytes.len())?,
        u16::try_from(second_bytes.len())?,
        "second reply",
    )?;
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_aprs_ring_wraps_with_two_stations_and_damaged_frame()
-> Result<(), Box<dyn std::error::Error>> {
    let first_report = afsk_report()?;
    let first_frame = first_report.ax25_frame();
    let first_bytes = first_frame
        .get(..first_frame.len() - 2)
        .context("short first AX.25 frame")?;
    let first = first_report.afsk(RATE)?;
    let second_report: AprsReport = "aprs:K1ABC:40100000:-76200000".parse()?;
    let second_frame = second_report.ax25_frame();
    let second_bytes = second_frame
        .get(..second_frame.len() - 2)
        .context("short second AX.25 frame")?;
    let second = second_report.afsk(RATE)?;
    let damaged_report: AprsReport = "aprs:BAD001:40100000:-76200000".parse()?;
    let mut damaged_frame = damaged_report.ax25_frame();
    *damaged_frame
        .last_mut()
        .context("short damaged AX.25 frame")? ^= 1;
    let damaged = AprsReport::bell202(&damaged_frame, RATE)?;
    assert!(
        first_bytes.len() == 51 && second_bytes.len() == 51,
        "unexpected position frame length"
    );
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    enable_aprs(&mut radio)?;
    assert_aprs_stations_and_damaged(
        &mut radio,
        &first,
        &damaged,
        &second,
        first_bytes,
        second_bytes,
    )?;
    // 80 frames of 51 bytes fill 4080 bytes, so the 81st starts at 0xff0.
    let offset = fill_aprs_ring(
        &mut radio,
        &first,
        first_bytes.len() + second_bytes.len(),
        78,
        first_bytes.len(),
    )?;
    assert_eq!(offset, 80 * 51, "fill offset");
    assert_aprs_cursor(&radio, offset, "fill")?;
    let wrap_obs = observe(&mut radio, &second)?;
    assert_eq!(wrap_obs.stations, ["K1ABC", "N0CALL"], "wrap station list");
    let wrap_reply = native_aprs_replies(&wrap_obs)
        .next()
        .context("missing wrap APRS reply")?;
    assert_aprs_descriptor(
        &wrap_reply,
        0xff0,
        u16::try_from(second_bytes.len())?,
        "wrap reply",
    )?;
    assert_aprs_cursor(&radio, 0xff0 + second_bytes.len(), "wrap")?;
    assert_aprs_ring_bytes(
        &wrap_obs.ring,
        0xff0..0x1000,
        second_bytes.get(..0x10).context("short wrap tail source")?,
        "wrapped ring tail",
    );
    assert_aprs_ring_bytes(
        &wrap_obs.ring,
        0..0x23,
        second_bytes.get(0x10..).context("short wrap head source")?,
        "wrapped ring head",
    );
    assert_aprs_ring_bytes(
        &wrap_obs.ring,
        0x66..0x99,
        first_bytes,
        "preserved fill ring bytes",
    );
    assert_aprs_next_after_wrap(&mut radio, &first, first_bytes, second_bytes)?;
    check_irqs(&radio);
    Ok(())
}
