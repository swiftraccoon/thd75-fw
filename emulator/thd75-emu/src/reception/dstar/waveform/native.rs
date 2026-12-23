// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Firmware-backed D-STAR stimulus tests. The stock V1.03 DSP receives
//! discriminator samples on serial column 0 of band A.

use super::*;
use crate::{DspMode, Images, PanelKey, Radio, View, machine::num};
use anyhow::Result;
use std::{env, path::PathBuf};

mod display;

fn stock() -> Result<Images> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Images::load(&dir, boot.as_deref())
}

pub(crate) fn dsp_bytes(radio: &Radio, address: u32, len: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    for offset in 0..len {
        out.push(u8::try_from(
            radio.dsp_memory(address + u32::try_from(offset)?, 1)?,
        )?);
    }
    Ok(out)
}

fn feed(radio: &mut Radio, samples: &[i16]) -> Result<()> {
    for chunk in samples.chunks(24) {
        let mut input = [0; 144];
        for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(chunk) {
            row[0] = u32::from(sample.cast_unsigned()) << 16;
        }
        let _output = radio.dsp_input(&input)?;
    }
    Ok(())
}

fn feed_b(radio: &mut Radio, samples: &[i16]) -> Result<()> {
    for chunk in samples.chunks(24) {
        let mut input = [0; 144];
        for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(chunk) {
            row[3] = u32::from(sample.cast_unsigned()) << 16;
        }
        let _output = radio.dsp_input(&input)?;
    }
    Ok(())
}

fn feed_to_block(radio: &mut Radio, band: Band, samples: &[i16], target: u64) -> Result<()> {
    let current = radio.dsp_blocks().context("missing DSP block count")?;
    assert!(
        (218..=target).contains(&current),
        "unexpected DSP block {current} before block {target}"
    );
    let start = usize::try_from(current - 218)? * 24;
    let end = usize::try_from(target - 218)? * 24;
    let span = samples.get(start..end).context("short waveform")?;
    band.feed(radio, span)?;
    assert!(
        radio.dsp_blocks() == Some(target),
        "did not reach DSP block {target}"
    );
    Ok(())
}

pub(crate) fn check_irqs(radio: &Radio) -> Result<()> {
    let counts = &radio.cpu.get_data().devices.irq_counts;
    let transfer = radio.telemetry();
    let sent = counts.get(&29).context("missing IRQ 29 count")?;
    let replies = counts.get(&30).context("missing IRQ 30 count")?;
    assert!(
        *sent == transfer.dsp_sent,
        "IRQ 29 count does not match DSP commands"
    );
    assert!(
        *replies == transfer.dsp_replies,
        "IRQ 30 count does not match DSP replies"
    );
    assert!(transfer.dsp_timeouts == 0, "DSP command timed out");
    Ok(())
}

fn dv_receiver(radio: &mut Radio) -> Result<()> {
    radio.tap(PanelKey::Mode)?;
    radio.set_signal(144_000_000, 128)?;
    assert!(
        num(&radio.cpu, crate::panel::TUNING + 9, 1)? >> 4 == 1,
        "band A tuning record is not DV"
    );
    assert!(
        radio.dsp_memory(0x1182_d5ad, 1)? == 2,
        "band A DSP channel is not mode 2"
    );
    assert!(
        radio.squelch_open()? == [true, false],
        "band A DV carrier is not open"
    );
    Ok(())
}

pub(crate) fn assert_header_empty(radio: &Radio) -> Result<()> {
    assert!(
        dsp_bytes(radio, 0x8000_0c10, 41)?
            .iter()
            .all(|&byte| byte == 0),
        "header buffer changed before decode"
    );
    Ok(())
}

pub(crate) fn assert_header_empty_b(radio: &Radio) -> Result<()> {
    assert!(
        dsp_bytes(radio, 0x8000_1010, 41)?
            .iter()
            .all(|&byte| byte == 0),
        "band B header buffer changed before decode"
    );
    Ok(())
}

fn dv_receiver_b(radio: &mut Radio) -> Result<()> {
    radio.tap(PanelKey::Ab)?;
    radio.tap(PanelKey::Mode)?;
    radio.set_signal(430_000_000, 128)?;
    assert!(
        num(&radio.cpu, crate::panel::TUNING + 40 + 9, 1)? >> 4 == 1,
        "band B tuning record is not DV"
    );
    assert!(
        radio.dsp_memory(0x1183_05ad, 1)? == 2,
        "band B DSP channel is not mode 2"
    );
    assert!(
        radio.squelch_open()? == [false, true],
        "band B DV carrier is not open"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_preamble_reaches_first_dsp_notification() -> Result<(), Box<dyn std::error::Error>>
{
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    assert!(valid.len() == invalid.len(), "waveform lengths differ");
    let prefix = 13 * 24;
    let next = prefix + 24;
    let published = next + 24;
    assert!(
        valid.get(..prefix) == invalid.get(..prefix),
        "preamble prefix differs between valid and invalid PFCS"
    );
    for (name, samples) in [("valid", &valid), ("invalid PFCS", &invalid)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver(&mut radio)?;
        assert!(
            radio.dsp_blocks() == Some(218),
            "{name}: unexpected starting block"
        );
        feed(
            &mut radio,
            samples.get(..prefix).context("short waveform prefix")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(231),
            "{name}: preamble prefix did not reach block 231"
        );
        assert!(
            radio.telemetry().dsp_replies == 11,
            "{name}: unexpected reply count before notification"
        );
        assert!(radio.screen()?.state == View::Home, "{name}: left Home");
        assert_header_empty(&radio)?;
        check_irqs(&radio)?;
        // The next block queues the first notification in the DSP ring.
        feed(
            &mut radio,
            samples
                .get(prefix..next)
                .context("short waveform next chunk")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(232),
            "{name}: preamble did not reach block 232"
        );
        assert!(
            radio.telemetry().dsp_replies == 11,
            "{name}: notification published before the next block"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 1,
            "{name}: missing queued DSP notification"
        );
        assert!(
            radio.dsp_memory(0x1183_942c, 4)? == 0x8000_6020,
            "{name}: missing 0x80006020 notification builder"
        );
        assert!(
            radio.dsp_memory(0x1183_9430, 4)? == 0,
            "{name}: unexpected notification payload"
        );
        // Earlier group 4 command 0xad ACK, sequence 0x0a, zero length.
        assert!(
            radio.dsp_memory(0x8000_0080, 4)? == u64::from(u32::from_le_bytes([4, 0xad, 0x0a, 0])),
            "{name}: unexpected ARM mailbox before notification"
        );
        assert_header_empty(&radio)?;
        check_irqs(&radio)?;
        // The following block publishes and consumes the notification.
        feed(
            &mut radio,
            samples
                .get(next..published)
                .context("short waveform publish chunk")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(233),
            "{name}: notification did not reach block 233"
        );
        assert!(
            radio.telemetry().dsp_replies == 12,
            "{name}: notification was not consumed"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 0,
            "{name}: DSP notification queue did not drain"
        );
        // Group 4, command 0xac, sequence 0x0b, zero length.
        assert!(
            radio.dsp_memory(0x8000_0080, 4)? == u64::from(u32::from_le_bytes([4, 0xac, 0x0b, 0])),
            "{name}: unexpected ARM mailbox after notification"
        );
        assert!(
            radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&12),
            "{name}: missing DSP reply IRQ"
        );
        assert!(
            radio.telemetry().dsp_timeouts == 0,
            "{name}: DSP command timed out"
        );
        assert!(radio.screen()?.state == View::Home, "{name}: left Home");
        assert_header_empty(&radio)?;
        check_irqs(&radio)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_preamble_pattern_alone_triggers_notification()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    let preamble = PREAMBLE_BYTES * 8 * SAMPLES_PER_SYMBOL;
    let valid_preamble = valid.get(..preamble).context("short valid preamble")?;
    let invalid_preamble = invalid.get(..preamble).context("short invalid preamble")?;
    assert!(
        valid_preamble == invalid_preamble,
        "preamble differs between valid and invalid PFCS"
    );
    // The stock DSP reports its first notification while the preamble is
    // still arriving, before the header or PFCS can affect the signal.
    for (name, samples) in [
        ("valid preamble", valid_preamble),
        ("invalid PFCS preamble", invalid_preamble),
    ] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver(&mut radio)?;
        feed(&mut radio, samples)?;
        let chunks = u64::try_from(samples.len().div_ceil(24))?;
        assert!(
            radio.dsp_blocks() == Some(218 + chunks),
            "{name}: preamble did not process every block"
        );
        assert!(
            radio.telemetry().dsp_replies == 12,
            "{name}: preamble did not trigger exactly one notification"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 0,
            "{name}: preamble notification queue did not drain"
        );
        assert!(
            radio.dsp_memory(0x8000_0080, 4)? == u64::from(u32::from_le_bytes([4, 0xac, 0x0b, 0])),
            "{name}: unexpected preamble notification mailbox"
        );
        assert!(
            radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&12),
            "{name}: missing preamble notification IRQ"
        );
        assert!(
            radio.telemetry().dsp_timeouts == 0,
            "{name}: preamble DSP timeout"
        );
        assert_header_empty(&radio)?;
        check_irqs(&radio)?;
    }
    // Negative controls over the same span must not notify.
    for (name, samples) in [
        ("steady positive tone", vec![1200_i16; preamble]),
        ("steady negative tone", vec![-1200_i16; preamble]),
        ("silence", vec![0_i16; preamble]),
    ] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver(&mut radio)?;
        let before = radio.telemetry();
        feed(&mut radio, &samples)?;
        let chunks = u64::try_from(samples.len().div_ceil(24))?;
        assert!(
            radio.dsp_blocks() == Some(218 + chunks),
            "{name}: negative control did not process every block"
        );
        assert!(
            radio.telemetry().dsp_replies == before.dsp_replies,
            "{name}: negative control triggered a notification"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 0,
            "{name}: negative control queued a notification"
        );
        assert!(
            radio.dsp_memory(0x8000_0080, 4)? == u64::from(u32::from_le_bytes([4, 0xad, 0x0a, 0])),
            "{name}: negative control changed the mailbox"
        );
        assert!(
            radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&11),
            "{name}: negative control raised a DSP reply IRQ"
        );
        assert!(
            radio.telemetry().dsp_timeouts == 0,
            "{name}: negative control DSP timeout"
        );
        assert_header_empty(&radio)?;
        check_irqs(&radio)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_silence_completes_full_waveform_length() -> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let silence = vec![0_i16; valid.len()];
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    dv_receiver(&mut radio)?;
    let before = radio.telemetry();
    assert!(radio.dsp_blocks() == Some(218), "unexpected starting block");
    feed(&mut radio, &silence)?;
    let chunks = u64::try_from(valid.len().div_ceil(24))?;
    assert!(
        radio.dsp_blocks() == Some(218 + chunks),
        "silence did not process every waveform block"
    );
    let after = radio.telemetry();
    assert!(
        after.ticks == before.ticks + u32::try_from(chunks / 20)?,
        "unexpected scheduler tick count"
    );
    assert!(after.dsp_sent == before.dsp_sent, "unexpected DSP commands");
    assert!(
        after.dsp_replies == before.dsp_replies,
        "unexpected DSP replies"
    );
    assert!(after.dsp_timeouts == 0, "DSP command timed out");
    assert!(radio.dsp_output().is_some(), "missing DSP audio output");
    assert!(radio.screen()?.state == View::Home, "left Home");
    assert_header_empty(&radio)?;
    check_irqs(&radio)?;
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_header_block_without_preamble_advances() -> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    let preamble = PREAMBLE_BYTES * 8 * SAMPLES_PER_SYMBOL;
    let header_end = (PREAMBLE_BYTES + 2 + header::BLOCK_BYTES) * 8 * SAMPLES_PER_SYMBOL;
    let chunks = u64::try_from((header_end - preamble).div_ceil(24))?;
    for (name, samples) in [("valid", &valid), ("invalid PFCS", &invalid)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver(&mut radio)?;
        let before = radio.telemetry();
        feed(
            &mut radio,
            samples
                .get(preamble..header_end)
                .context("short header block")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(218 + chunks),
            "{name}: header block did not advance"
        );
        assert!(
            radio.telemetry().dsp_replies == before.dsp_replies,
            "{name}: unexpected header block notification"
        );
        assert!(radio.telemetry().dsp_timeouts == 0, "{name}: DSP timeout");
        assert_header_empty(&radio)?;
        check_irqs(&radio)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum Band {
    A,
    B,
}

impl Band {
    const fn group(self) -> u8 {
        match self {
            Self::A => 4,
            Self::B => 5,
        }
    }

    const fn mode_two_builder(self) -> [u8; 4] {
        match self {
            Self::A => [0xa0, 0x60, 0x00, 0x80],
            Self::B => [0xe0, 0x60, 0x00, 0x80],
        }
    }

    const fn dv_builder(self) -> [u8; 4] {
        match self {
            Self::A => [0x40, 0x3e, 0x00, 0x80],
            Self::B => [0xc0, 0x3e, 0x00, 0x80],
        }
    }

    const fn copy_dest(self) -> u32 {
        match self {
            Self::A => 0x8000_0d20,
            Self::B => 0x8000_1120,
        }
    }

    const fn copy_source(self) -> u32 {
        match self {
            Self::A => 0x1182_a218,
            Self::B => 0x1182_a390,
        }
    }

    const fn header_source(self) -> u32 {
        match self {
            Self::A => 0x1182_a108,
            Self::B => 0x1182_a280,
        }
    }

    const fn header_buffer(self) -> u32 {
        match self {
            Self::A => 0x8000_0c10,
            Self::B => 0x8000_1010,
        }
    }

    pub(crate) fn receiver(self, radio: &mut Radio) -> Result<()> {
        match self {
            Self::A => dv_receiver(radio),
            Self::B => dv_receiver_b(radio),
        }
    }

    pub(crate) fn feed(self, radio: &mut Radio, samples: &[i16]) -> Result<()> {
        match self {
            Self::A => feed(radio, samples),
            Self::B => feed_b(radio, samples),
        }
    }

    fn assert_header_empty(self, radio: &Radio) -> Result<()> {
        match self {
            Self::A => assert_header_empty(radio),
            Self::B => assert_header_empty_b(radio),
        }
    }
}

fn ring_row(builder: [u8; 4]) -> [u8; 20] {
    let mut row = [0; 20];
    row[..4].copy_from_slice(&builder);
    row
}

fn assert_mode_two_notification(radio: &Radio, band: Band, name: &str) -> Result<()> {
    let group = band.group();
    assert!(
        radio.dsp_blocks() == Some(282),
        "{name}: mode two response did not reach block 282"
    );
    assert!(
        radio.telemetry().dsp_replies == 13,
        "{name}: unexpected reply count after group {group} command 0xa0"
    );
    assert!(
        radio.telemetry().dsp_sent == 32,
        "{name}: unexpected command count after group {group} command 0xa0"
    );
    assert!(
        radio.telemetry().dsp_timeouts == 0,
        "{name}: DSP command timed out"
    );
    // Group 4/5, command 0xa0, sequence 0x0c, length 1, one zero byte.
    assert!(
        radio.dsp_memory(0x8000_0080, 4)? == u64::from(u32::from_le_bytes([group, 0xa0, 0x0c, 1])),
        "{name}: unexpected ARM mailbox after group {group} command 0xa0"
    );
    assert!(
        radio.dsp_memory(0x8000_0084, 4)? == 0,
        "{name}: unexpected group {group} command 0xa0 payload"
    );
    assert!(
        radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&13),
        "{name}: missing group {group} command 0xa0 reply IRQ"
    );
    // The published row remains at ring index 4; the next queued
    // row is the DV flag notification at index 5.
    assert!(
        dsp_bytes(radio, 0x8000_9800 + 4 * 20, 20)? == ring_row(band.mode_two_builder()),
        "{name}: unexpected group {group} command 0xa0 ring row"
    );
    assert!(
        dsp_bytes(radio, 0x8000_9800 + 5 * 20, 20)? == ring_row(band.dv_builder()),
        "{name}: unexpected queued DV flag ring row"
    );
    assert!(
        radio.dsp_memory(0x1183_eb64, 4)? == 6
            && radio.dsp_memory(0x1183_eb68, 4)? == 5
            && radio.dsp_memory(0x1183_eb6c, 4)? == 1,
        "{name}: unexpected DSP ring cursors after group {group} command 0xa0"
    );
    assert!(radio.screen()?.state == View::Home, "{name}: left Home");
    band.assert_header_empty(radio)?;
    check_irqs(radio)?;
    Ok(())
}

fn assert_dv_flag_notification(radio: &Radio, band: Band, name: &str) -> Result<()> {
    let group = band.group();
    assert!(
        radio.dsp_blocks() == Some(283),
        "{name}: DV flag notification did not reach block 283"
    );
    assert!(
        radio.telemetry().dsp_replies == 14,
        "{name}: unexpected reply count after group {group} command 0xaa"
    );
    assert!(
        radio.telemetry().dsp_sent == 32,
        "{name}: unexpected command count after group {group} command 0xaa"
    );
    assert!(
        radio.telemetry().dsp_timeouts == 0,
        "{name}: DSP command timed out after group {group} command 0xaa"
    );
    // Group 4/5, command 0xaa, sequence 0x0d, length 1, flag 0.
    let mut expected = [0_u8; 20];
    expected[..4].copy_from_slice(&[group, 0xaa, 0x0d, 0x01]);
    assert!(
        dsp_bytes(radio, 0x8000_0080, 20)? == expected,
        "{name}: unexpected ARM mailbox after group {group} command 0xaa"
    );
    assert!(
        radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&14),
        "{name}: missing group {group} command 0xaa reply IRQ"
    );
    assert!(
        radio.dsp_memory(0x1183_eb64, 4)? == 6
            && radio.dsp_memory(0x1183_eb68, 4)? == 6
            && radio.dsp_memory(0x1183_eb6c, 4)? == 0,
        "{name}: unexpected DSP ring cursors after group {group} command 0xaa"
    );
    assert!(
        dsp_bytes(radio, band.copy_dest(), 8)? == dsp_bytes(radio, band.copy_source(), 8)?,
        "{name}: DSP DV builder copy differs from its L2 source"
    );
    assert!(
        dsp_bytes(radio, 0x8000_9800 + 5 * 20, 20)? == ring_row(band.dv_builder()),
        "{name}: unexpected published DV flag ring row"
    );
    assert!(radio.screen()?.state == View::Home, "{name}: left Home");
    band.assert_header_empty(radio)?;
    check_irqs(radio)?;
    Ok(())
}

fn assert_band_a_copy_unchanged(
    radio: &Radio,
    dest: &[u8],
    source: &[u8],
    name: &str,
) -> Result<()> {
    assert!(
        dsp_bytes(radio, Band::A.copy_dest(), 8)? == dest
            && dsp_bytes(radio, Band::A.copy_source(), 8)? == source,
        "{name}: band B changed band A DV copy"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_mode_two_reports_group_four_a0_and_acknowledges()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    let response = 64 * 24;
    for (name, samples) in [("valid", &valid), ("invalid PFCS", &invalid)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver(&mut radio)?;
        feed(
            &mut radio,
            samples
                .get(..response)
                .context("short waveform response span")?,
        )?;
        assert_mode_two_notification(&radio, Band::A, name)?;
        // The next block publishes the queued group 4 DV flag notification.
        feed(
            &mut radio,
            samples
                .get(response..response + 24)
                .context("short waveform DV flag span")?,
        )?;
        assert_dv_flag_notification(&radio, Band::A, name)?;
    }
    Ok(())
}

fn assert_band_b_queued_at_281(
    radio: &Radio,
    band_a_copy: &[u8],
    band_a_source: &[u8],
    name: &str,
) -> Result<()> {
    assert!(
        radio.dsp_blocks() == Some(281),
        "{name}: band B did not reach block 281"
    );
    assert!(
        radio.telemetry().dsp_replies == 12
            && radio.telemetry().dsp_sent == 32
            && radio.telemetry().dsp_timeouts == 0,
        "{name}: unexpected counters at block 281"
    );
    assert!(
        dsp_bytes(radio, 0x8000_0080, 20)?
            == [
                0x05, 0xac, 0x0b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ],
        "{name}: unexpected ARM mailbox at block 281"
    );
    assert!(
        radio.cpu.get_data().devices.irq_counts.get(&29) == Some(&32)
            && radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&12),
        "{name}: unexpected DSP IRQ counts at block 281"
    );
    assert!(
        dsp_bytes(radio, 0x8000_9800 + 4 * 20, 20)? == ring_row(Band::B.mode_two_builder())
            && dsp_bytes(radio, 0x8000_9800 + 5 * 20, 20)? == ring_row(Band::B.dv_builder()),
        "{name}: unexpected queued band B ring rows at block 281"
    );
    assert!(
        radio.dsp_memory(0x1183_eb64, 4)? == 6
            && radio.dsp_memory(0x1183_eb68, 4)? == 4
            && radio.dsp_memory(0x1183_eb6c, 4)? == 2,
        "{name}: unexpected DSP ring cursors at block 281"
    );
    assert!(radio.screen()?.state == View::Home, "{name}: left Home");
    assert_header_empty_b(radio)?;
    assert_band_a_copy_unchanged(radio, band_a_copy, band_a_source, name)?;
    check_irqs(radio)
}

fn assert_band_b_header_end_at_555(
    radio: &Radio,
    band_a_copy: &[u8],
    band_a_source: &[u8],
    name: &str,
) -> Result<()> {
    assert!(
        radio.dsp_blocks() == Some(555),
        "{name}: header block did not reach block 555"
    );
    assert!(
        radio.telemetry().dsp_replies == 14
            && radio.telemetry().dsp_sent == 32
            && radio.telemetry().dsp_timeouts == 0,
        "{name}: unexpected counters through block 555"
    );
    assert!(
        dsp_bytes(radio, 0x8000_0080, 20)?
            == [
                0x05, 0xaa, 0x0d, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ],
        "{name}: unexpected ARM mailbox through block 555"
    );
    assert!(
        radio.cpu.get_data().devices.irq_counts.get(&29) == Some(&32)
            && radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&14),
        "{name}: unexpected DSP IRQ counts through block 555"
    );
    assert!(
        dsp_bytes(radio, 0x8000_9800 + 5 * 20, 20)? == ring_row(Band::B.dv_builder()),
        "{name}: unexpected published DV flag ring row through block 555"
    );
    assert!(
        radio.dsp_memory(0x1183_eb64, 4)? == 6
            && radio.dsp_memory(0x1183_eb68, 4)? == 6
            && radio.dsp_memory(0x1183_eb6c, 4)? == 0,
        "{name}: unexpected DSP ring cursors through block 555"
    );
    assert_header_empty_b(radio)?;
    assert_header_empty(radio)?;
    assert_band_a_copy_unchanged(radio, band_a_copy, band_a_source, name)?;
    check_irqs(radio)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_band_b_mode_two_reports_group_five_a0_and_acknowledges()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.header_waveform(1200)?;
    let damaged = call.damaged_header_waveform(1200)?;
    assert!(
        valid.len() == damaged.len() && valid != damaged,
        "band B header waveforms do not differ"
    );
    let response = 64 * 24;
    let header_end = (PREAMBLE_BYTES + 2 + header::BLOCK_BYTES) * 8 * SAMPLES_PER_SYMBOL;
    assert!(
        valid.len() == header_end,
        "band B header waveform does not end at block 555"
    );
    for (name, samples) in [("valid", &valid), ("damaged header", &damaged)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        Band::B.receiver(&mut radio)?;
        assert!(
            radio.dsp_blocks() == Some(218),
            "{name}: unexpected starting block"
        );
        assert!(
            radio.telemetry().dsp_replies == 11,
            "{name}: unexpected starting reply count"
        );
        let band_a_copy = dsp_bytes(&radio, Band::A.copy_dest(), 8)?;
        let band_a_source = dsp_bytes(&radio, Band::A.copy_source(), 8)?;
        // The two band B notifications are queued by block 281 and
        // published one per block at 282 and 283.
        Band::B.feed(
            &mut radio,
            samples
                .get(..response - 24)
                .context("short band B queued span")?,
        )?;
        assert_band_b_queued_at_281(&radio, &band_a_copy, &band_a_source, name)?;
        Band::B.feed(
            &mut radio,
            samples
                .get(response - 24..response)
                .context("short band B mode two span")?,
        )?;
        assert_mode_two_notification(&radio, Band::B, name)?;
        assert_band_a_copy_unchanged(&radio, &band_a_copy, &band_a_source, name)?;
        Band::B.feed(
            &mut radio,
            samples
                .get(response..response + 24)
                .context("short band B DV flag span")?,
        )?;
        assert_dv_flag_notification(&radio, Band::B, name)?;
        assert_band_a_copy_unchanged(&radio, &band_a_copy, &band_a_source, name)?;
        // Continue through the end of the header block at block 555.
        // The guest must keep processing without another notification.
        Band::B.feed(
            &mut radio,
            samples
                .get(response + 24..header_end)
                .context("short band B header span")?,
        )?;
        assert_band_b_header_end_at_555(&radio, &band_a_copy, &band_a_source, name)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_band_b_preamble_reaches_group_five_frame_sync()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    assert!(valid.len() == invalid.len(), "waveform lengths differ");
    let prefix = 13 * 24;
    let next = prefix + 24;
    let published = next + 24;
    assert!(
        valid.get(..prefix) == invalid.get(..prefix),
        "preamble prefix differs between valid and invalid PFCS"
    );
    for (name, samples) in [("valid", &valid), ("invalid PFCS", &invalid)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver_b(&mut radio)?;
        assert!(
            radio.dsp_blocks() == Some(218),
            "{name}: unexpected starting block"
        );
        feed_b(
            &mut radio,
            samples.get(..prefix).context("short waveform prefix")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(231),
            "{name}: preamble prefix did not reach block 231"
        );
        assert!(
            radio.telemetry().dsp_replies == 11,
            "{name}: unexpected reply count before notification"
        );
        assert!(radio.screen()?.state == View::Home, "{name}: left Home");
        assert_header_empty_b(&radio)?;
        check_irqs(&radio)?;
        // The next block queues the first group 5 notification in the DSP ring.
        feed_b(
            &mut radio,
            samples
                .get(prefix..next)
                .context("short waveform next chunk")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(232),
            "{name}: preamble did not reach block 232"
        );
        assert!(
            radio.telemetry().dsp_replies == 11,
            "{name}: notification published before the next block"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 1
                && radio.dsp_memory(0x1183_942c, 4)? == 0x8000_6060
                && radio.dsp_memory(0x1183_9430, 4)? == 0,
            "{name}: unexpected queued DSP notification"
        );
        // Earlier group 5 command 0xad ACK, sequence 0x0a, zero length.
        assert!(
            radio.dsp_memory(0x8000_0080, 4)? == u64::from(u32::from_le_bytes([5, 0xad, 0x0a, 0])),
            "{name}: unexpected ARM mailbox before notification"
        );
        assert_header_empty_b(&radio)?;
        check_irqs(&radio)?;
        // The following block publishes and consumes the notification.
        feed_b(
            &mut radio,
            samples
                .get(next..published)
                .context("short waveform publish chunk")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(233),
            "{name}: notification did not reach block 233"
        );
        assert!(
            radio.telemetry().dsp_replies == 12,
            "{name}: notification was not consumed"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 0,
            "{name}: DSP notification queue did not drain"
        );
        // Group 5, command 0xac, sequence 0x0b, zero length and zero payload.
        assert!(
            dsp_bytes(&radio, 0x8000_0080, 20)?
                == [
                    0x05, 0xac, 0x0b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
                ],
            "{name}: unexpected ARM mailbox after notification"
        );
        assert!(
            radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&12),
            "{name}: missing DSP reply IRQ"
        );
        assert!(
            radio.telemetry().dsp_timeouts == 0,
            "{name}: DSP command timed out"
        );
        assert!(radio.screen()?.state == View::Home, "{name}: left Home");
        assert_header_empty_b(&radio)?;
        check_irqs(&radio)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_band_b_preamble_pattern_alone_triggers_group_five_notification()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    let preamble = PREAMBLE_BYTES * 8 * SAMPLES_PER_SYMBOL;
    let valid_preamble = valid.get(..preamble).context("short valid preamble")?;
    let invalid_preamble = invalid.get(..preamble).context("short invalid preamble")?;
    assert!(
        valid_preamble == invalid_preamble,
        "preamble differs between valid and invalid PFCS"
    );
    // The stock DSP reports its first group 5 notification while the
    // preamble is still arriving, before the header or PFCS can affect it.
    for (name, samples) in [
        ("valid preamble", valid_preamble),
        ("invalid PFCS preamble", invalid_preamble),
    ] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver_b(&mut radio)?;
        feed_b(&mut radio, samples)?;
        let chunks = u64::try_from(samples.len().div_ceil(24))?;
        assert!(
            radio.dsp_blocks() == Some(218 + chunks),
            "{name}: preamble did not process every block"
        );
        assert!(
            radio.telemetry().dsp_replies == 12,
            "{name}: preamble did not trigger exactly one notification"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 0,
            "{name}: preamble notification queue did not drain"
        );
        assert!(
            dsp_bytes(&radio, 0x8000_0080, 20)?
                == [
                    0x05, 0xac, 0x0b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
                ],
            "{name}: unexpected preamble notification mailbox"
        );
        assert!(
            radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&12),
            "{name}: missing preamble notification IRQ"
        );
        assert!(
            radio.telemetry().dsp_timeouts == 0,
            "{name}: preamble DSP timeout"
        );
        assert_header_empty_b(&radio)?;
        check_irqs(&radio)?;
    }
    // Negative controls over the same span must not notify.
    for (name, samples) in [
        ("steady positive tone", vec![1200_i16; preamble]),
        ("steady negative tone", vec![-1200_i16; preamble]),
        ("silence", vec![0_i16; preamble]),
    ] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver_b(&mut radio)?;
        let before = radio.telemetry();
        feed_b(&mut radio, &samples)?;
        let chunks = u64::try_from(samples.len().div_ceil(24))?;
        assert!(
            radio.dsp_blocks() == Some(218 + chunks),
            "{name}: negative control did not process every block"
        );
        assert!(
            radio.telemetry().dsp_replies == before.dsp_replies,
            "{name}: negative control triggered a notification"
        );
        assert!(
            radio.dsp_memory(0x1183_eb6c, 4)? == 0,
            "{name}: negative control queued a notification"
        );
        assert!(
            radio.dsp_memory(0x8000_0080, 4)? == u64::from(u32::from_le_bytes([5, 0xad, 0x0a, 0])),
            "{name}: negative control changed the mailbox"
        );
        assert!(
            radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&11),
            "{name}: negative control raised a DSP reply IRQ"
        );
        assert!(
            radio.telemetry().dsp_timeouts == 0,
            "{name}: negative control DSP timeout"
        );
        assert_header_empty_b(&radio)?;
        check_irqs(&radio)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_band_b_header_block_without_preamble_advances()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    let preamble = PREAMBLE_BYTES * 8 * SAMPLES_PER_SYMBOL;
    let header_end = (PREAMBLE_BYTES + 2 + header::BLOCK_BYTES) * 8 * SAMPLES_PER_SYMBOL;
    let chunks = u64::try_from((header_end - preamble).div_ceil(24))?;
    for (name, samples) in [("valid", &valid), ("invalid PFCS", &invalid)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        dv_receiver_b(&mut radio)?;
        let before = radio.telemetry();
        feed_b(
            &mut radio,
            samples
                .get(preamble..header_end)
                .context("short header block")?,
        )?;
        assert!(
            radio.dsp_blocks() == Some(218 + chunks),
            "{name}: header block did not advance"
        );
        assert!(
            radio.telemetry().dsp_replies == before.dsp_replies,
            "{name}: unexpected header block notification"
        );
        assert!(radio.telemetry().dsp_timeouts == 0, "{name}: DSP timeout");
        assert_header_empty_b(&radio)?;
        check_irqs(&radio)?;
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_both_bands_isolate_group_four_and_group_five_frame_sync()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let prefix = 13 * 24;
    let next = prefix + 24;
    let published = next + 24;
    let span = published + 24;
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.tap(PanelKey::Mode)?;
    radio.set_signal(144_000_000, 128)?;
    radio.tap(PanelKey::Ab)?;
    radio.tap(PanelKey::Mode)?;
    radio.set_signal(430_000_000, 128)?;
    assert!(
        num(&radio.cpu, crate::panel::TUNING + 9, 1)? >> 4 == 1,
        "band A tuning record is not DV"
    );
    assert!(
        num(&radio.cpu, crate::panel::TUNING + 40 + 9, 1)? >> 4 == 1,
        "band B tuning record is not DV"
    );
    assert!(
        radio.dsp_memory(0x1182_d5ad, 1)? == 2,
        "band A DSP channel is not mode 2"
    );
    assert!(
        radio.dsp_memory(0x1183_05ad, 1)? == 2,
        "band B DSP channel is not mode 2"
    );
    assert!(
        radio.squelch_open()? == [true, true],
        "dual DV carriers are not open"
    );
    let saved = radio.snapshot()?;
    let before = radio.telemetry().dsp_replies;
    let sequence = u8::try_from((radio.dsp_memory(0x8000_0080, 4)? >> 16) & 0xff)?;
    let next_sequence = sequence.wrapping_add(1);
    let expected = |group: u8| {
        let mut packet = [0_u8; 20];
        packet[..4].copy_from_slice(&[group, 0xac, next_sequence, 0]);
        packet
    };
    // Band A only: group 4 frame sync, no group 5 packet.
    feed(&mut radio, valid.get(..span).context("short band A span")?)?;
    assert!(
        radio.telemetry().dsp_replies == before + 1,
        "band A frame sync reply count"
    );
    assert!(
        dsp_bytes(&radio, 0x8000_0080, 20)? == expected(4),
        "band A frame sync packet"
    );
    assert!(
        radio.dsp_memory(0x1183_eb6c, 4)? == 0,
        "band A frame sync queue did not drain"
    );
    assert_header_empty(&radio)?;
    assert_header_empty_b(&radio)?;
    check_irqs(&radio)?;
    // Band B only from the same saved state: group 5 frame sync, no group 4 packet.
    radio.rewind(&saved)?;
    feed_b(&mut radio, valid.get(..span).context("short band B span")?)?;
    assert!(
        radio.telemetry().dsp_replies == before + 1,
        "band B frame sync reply count"
    );
    assert!(
        dsp_bytes(&radio, 0x8000_0080, 20)? == expected(5),
        "band B frame sync packet"
    );
    assert!(
        radio.dsp_memory(0x1183_eb6c, 4)? == 0,
        "band B frame sync queue did not drain"
    );
    assert_header_empty(&radio)?;
    assert_header_empty_b(&radio)?;
    check_irqs(&radio)?;
    Ok(())
}

const HEADER_SAMPLES: usize = (PREAMBLE_BYTES + 2 + header::BLOCK_BYTES) * 8 * SAMPLES_PER_SYMBOL;
// 8080 header samples plus 8 samples of the next block: 337 DSP blocks
// take the receiver from block 218 to block 555.
pub(crate) const HEADER_CAPTURE_SAMPLES: usize = HEADER_SAMPLES + 8;
pub(crate) const HEADER_BITS: usize = header::FEC_BITS;
const DECODED_OFFSET: u32 = 0x298;
const DECODED_BITS: usize = 330;
pub(crate) const MASK_BYTES: usize = 664;
// Task 4 channel state pointers from the scheduler's TASK_MESSAGE_A/B,
// plus the 0x2c header capture offset. The post-XOR buffer follows the
// capture by 0x3e2 bytes; the mask and interleave tables are shared.
const BAND_A_CAPTURE: u32 = 0x1182_e9ec;
const BAND_B_CAPTURE: u32 = 0x1183_19ec;
const XOR_DISTANCE: u32 = 0x3e2;
pub(crate) const MASK_ADDRESS: u32 = 0x1183_b398;
pub(crate) const OFFSETS_ADDRESS: u32 = 0x1183_a958;

impl Band {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::A => "band A",
            Self::B => "band B",
        }
    }

    pub(crate) const fn capture(self) -> u32 {
        match self {
            Self::A => BAND_A_CAPTURE,
            Self::B => BAND_B_CAPTURE,
        }
    }

    pub(crate) const fn post_xor(self) -> u32 {
        self.capture() + XOR_DISTANCE
    }

    pub(crate) const fn column(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 3,
        }
    }

    pub(crate) const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

pub(crate) fn reverse_mask_chunks(mask: &[u8]) -> Vec<u8> {
    mask.as_chunks::<8>()
        .0
        .iter()
        .flat_map(|chunk| chunk.iter().rev().copied())
        .collect()
}

pub(crate) fn read_u16s(radio: &Radio, address: u32, len: usize) -> Result<Vec<u16>> {
    let bytes = dsp_bytes(radio, address, len * 2)?;
    let mut out = Vec::with_capacity(len);
    for chunk in bytes.as_chunks::<2>().0 {
        out.push(u16::from_le_bytes(*chunk));
    }
    Ok(out)
}

pub(crate) fn assert_header_capture_at_555(radio: &Radio, band: Band, name: &str) -> Result<()> {
    let group = band.group();
    assert!(
        radio.dsp_blocks() == Some(555),
        "{name} {}: header waveform did not reach block 555",
        band.name()
    );
    let transfer = radio.telemetry();
    assert!(
        transfer.dsp_replies == 14 && transfer.dsp_sent == 32 && transfer.dsp_timeouts == 0,
        "{name} {}: unexpected counters through block 555",
        band.name()
    );
    let mailbox = [
        group, 0xaa, 0x0d, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert!(
        dsp_bytes(radio, 0x8000_0080, 20)? == mailbox,
        "{name} {}: unexpected ARM mailbox through block 555",
        band.name()
    );
    assert!(
        radio.cpu.get_data().devices.irq_counts.get(&29) == Some(&32)
            && radio.cpu.get_data().devices.irq_counts.get(&30) == Some(&14),
        "{name} {}: unexpected DSP IRQ counts through block 555",
        band.name()
    );
    assert!(
        radio.dsp_memory(0x1183_eb64, 4)? == 6
            && radio.dsp_memory(0x1183_eb68, 4)? == 6
            && radio.dsp_memory(0x1183_eb6c, 4)? == 0,
        "{name} {}: unexpected DSP ring cursors through block 555",
        band.name()
    );
    assert!(
        radio.screen()?.state == View::Home,
        "{name} {}: left Home",
        band.name()
    );
    assert_header_empty(radio)?;
    assert_header_empty_b(radio)?;
    check_irqs(radio)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_header_capture_matches_encoder_at_block_555()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    assert!(valid.len() == invalid.len(), "waveform lengths differ");
    let valid_symbols: Vec<u8> = call
        .header_symbols()?
        .iter()
        .map(|&bit| u8::from(bit))
        .collect();
    let invalid_symbols: Vec<u8> = call
        .invalid_pfcs_header_symbols()?
        .iter()
        .map(|&bit| u8::from(bit))
        .collect();
    assert!(
        valid_symbols != invalid_symbols,
        "valid and damaged PFCS headers encode identically"
    );
    for (name, samples, symbols) in [
        ("valid", &valid, &valid_symbols),
        ("invalid PFCS", &invalid, &invalid_symbols),
    ] {
        for band in [Band::A, Band::B] {
            let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
            band.receiver(&mut radio)?;
            assert!(
                radio.dsp_blocks() == Some(218),
                "{name} {}: unexpected starting block",
                band.name()
            );
            band.feed(
                &mut radio,
                samples
                    .get(..HEADER_CAPTURE_SAMPLES)
                    .context("short header waveform")?,
            )?;
            assert_header_capture_at_555(&radio, band, name)?;
            let capture = dsp_bytes(&radio, band.capture(), HEADER_BITS)?;
            assert!(
                capture.as_slice() == symbols.as_slice(),
                "{name} {}: demodulated header capture differs from encoder reference",
                band.name()
            );
            assert!(
                capture.iter().any(|&bit| bit != 0),
                "{name} {}: demodulated header capture is all zero",
                band.name()
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_header_capture_is_zero_for_silence_and_other_band()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let valid_symbols: Vec<u8> = call
        .header_symbols()?
        .iter()
        .map(|&bit| u8::from(bit))
        .collect();
    // Silence leaves the capture zero at the same block.
    let silence = vec![0_i16; HEADER_CAPTURE_SAMPLES];
    for band in [Band::A, Band::B] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        band.receiver(&mut radio)?;
        band.feed(&mut radio, &silence)?;
        assert!(
            radio.dsp_blocks() == Some(555),
            "{}: silence did not reach block 555",
            band.name()
        );
        assert!(
            radio.telemetry().dsp_timeouts == 0,
            "{}: silence DSP timeout",
            band.name()
        );
        assert!(
            radio.screen()?.state == View::Home,
            "{}: silence left Home",
            band.name()
        );
        assert_header_empty(&radio)?;
        assert_header_empty_b(&radio)?;
        let capture = dsp_bytes(&radio, band.capture(), HEADER_BITS)?;
        assert!(
            capture.iter().all(|&bit| bit == 0),
            "{}: silence did not leave the header capture zero",
            band.name()
        );
    }
    // Feeding one band leaves the other band's capture zero.
    for (active, inactive) in [(Band::A, Band::B), (Band::B, Band::A)] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        active.receiver(&mut radio)?;
        active.feed(
            &mut radio,
            valid
                .get(..HEADER_CAPTURE_SAMPLES)
                .context("short header waveform")?,
        )?;
        assert_header_capture_at_555(&radio, active, "cross-band")?;
        let active_capture = dsp_bytes(&radio, active.capture(), HEADER_BITS)?;
        assert!(
            active_capture.as_slice() == valid_symbols.as_slice(),
            "{}: active band capture differs from encoder reference",
            active.name()
        );
        let inactive_capture = dsp_bytes(&radio, inactive.capture(), HEADER_BITS)?;
        assert!(
            inactive_capture.iter().all(|&bit| bit == 0),
            "{}: inactive band capture is not zero",
            inactive.name()
        );
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_single_symbol_correction_delivers_header() -> Result<(), Box<dyn std::error::Error>>
{
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let header = call.header_bytes()?;
    let valid = call.header_waveform(1200)?;
    let damaged = call.damaged_header_waveform(1200)?;
    assert!(
        valid.len() == damaged.len() && valid != damaged,
        "damaged header waveform does not differ"
    );
    let mut samples = damaged;
    let end = usize::try_from(557 - 218)? * 24;
    samples.resize(end, 0);
    for band in [Band::A, Band::B] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        band.receiver(&mut radio)?;
        assert!(
            radio.dsp_blocks() == Some(218),
            "{}: unexpected starting block",
            band.name()
        );
        feed_to_block(&mut radio, band, &samples, 555)?;
        assert_header_capture_at_555(&radio, band, "single-symbol correction")?;
        feed_to_block(&mut radio, band, &samples, 556)?;
        let decoded = dsp_bytes(&radio, band.capture() + DECODED_OFFSET, DECODED_BITS)?;
        let mut expected_bits = Vec::with_capacity(DECODED_BITS);
        for &byte in &header {
            for shift in 0..8 {
                expected_bits.push((byte >> shift) & 1);
            }
        }
        expected_bits.extend([0, 0]);
        assert!(
            decoded == expected_bits,
            "{}: decoded header bits differ after single-symbol correction",
            band.name()
        );
        let group = band.group();
        let mut mailbox = [0_u8; 20];
        mailbox[0] = group;
        mailbox[1] = 0xaa;
        mailbox[2] = 13;
        mailbox[3] = 1;
        assert!(
            dsp_bytes(&radio, 0x8000_0080, 20)? == mailbox,
            "{}: unexpected mailbox after block 556",
            band.name()
        );
        feed_to_block(&mut radio, band, &samples, 557)?;
        let mut mailbox = [0_u8; 20];
        mailbox[0] = group;
        mailbox[1] = 0xa4;
        mailbox[2] = 14;
        mailbox[3] = 1;
        assert!(
            dsp_bytes(&radio, 0x8000_0080, 20)? == mailbox,
            "{}: single-symbol correction did not deliver 0xa4",
            band.name()
        );
        assert!(
            dsp_bytes(&radio, band.header_source(), 41)?.as_slice() == header.as_slice(),
            "{}: ARM header source differs from original",
            band.name()
        );
        assert!(
            dsp_bytes(&radio, band.header_buffer(), 41)?.as_slice() == header.as_slice(),
            "{}: ARM header buffer differs from original",
            band.name()
        );
        assert!(
            radio.telemetry().dsp_replies == 15
                && radio.telemetry().dsp_sent == 32
                && radio.telemetry().dsp_timeouts == 0,
            "{}: unexpected transfer counts",
            band.name()
        );
        check_irqs(&radio)?;
    }
    Ok(())
}
