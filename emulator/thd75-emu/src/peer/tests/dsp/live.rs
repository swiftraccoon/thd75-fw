// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A single ARM guest owns the controls, timing and media throughout.
//! Do not use the disposable diagnostic bridge for these tests.

mod fm;
mod microphone;
mod modes;
mod packets;
mod settings;
mod sideband;
mod tuning;
mod tx;
mod variants;

use super::{MIRROR, stock};
use crate::{DspMode, Key, PttState, Radio, Station, Tone, View, machine::num};
use anyhow::{Context as _, Result};

fn check_irqs(radio: &Radio) {
    let counts = &radio.cpu.get_data().devices.irq_counts;
    let transfer = radio.telemetry();
    assert_eq!(counts.get(&29), Some(&transfer.dsp_sent));
    assert_eq!(counts.get(&30), Some(&transfer.dsp_replies));
    assert_eq!(transfer.dsp_timeouts, 0);
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_owns_startup_and_runtime() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    let initial = radio.telemetry();
    assert_eq!(radio.screen()?.state, View::Home);
    assert_eq!((initial.dsp_sent, initial.dsp_replies), (12, 3));
    assert_eq!(radio.dsp_blocks(), Some(0));
    assert!(radio.dsp_output().is_none());
    assert_eq!(num(&radio.cpu, MIRROR, 1)?, 1);
    // Distinguish the initializer's modeled NOR copy from the actual
    // zero-filled DSP destination. With the ready bit clear the DSP
    // never replaces the latter with the 160 KiB payload.
    for (addr, len, byte) in [
        (0x6070_0000, 0x30000, 0xff),
        (0xc3b0_0000, 0x30000, 0xff),
        (0xc200_0000, 0x28000, 0),
    ] {
        assert!(
            radio
                .cpu
                .mem_read_as_vec(addr, len)?
                .iter()
                .all(|&v| v == byte),
            "unexpected startup bytes at {addr:#x}"
        );
    }
    assert_eq!(radio.cpu.get_data().nor.transactions, 3);
    check_irqs(&radio);

    assert!(radio.dsp_status().is_err());
    assert!(
        radio
            .set_station(Station {
                hz: 144_000_000,
                name: "Ridge".into(),
                level: 128,
                tone: Tone::Ctcss(8),
            })
            .is_err()
    );
    assert_eq!(radio.stations(), Vec::<Station>::new());
    assert_eq!(radio.telemetry(), initial);
    // Without keys or a simulated carrier the ARM must still complete
    // the first tune and service both receivers at the noise floor.
    radio.advance(8)?;
    assert_eq!(radio.dsp_blocks(), Some(160));
    assert_eq!(radio.telemetry().dsp_replies, 8);
    assert_eq!(radio.telemetry().dsp_sent, 30);
    assert_eq!(radio.squelch_open()?, [false, false]);
    check_irqs(&radio);
    radio.select_menu("101")?;
    for key in [Key::Enter, Key::Down, Key::Enter, Key::Menu] {
        radio.press(key)?;
    }
    let saved = radio.storage_digests();
    radio.reload()?;
    assert_eq!(radio.storage_digests(), saved);
    assert_eq!(radio.cpu.get_data().nor.transactions, 0);
    radio.tune(145_500)?;
    radio.advance(5)?;
    assert_eq!(radio.receiver_frequencies()?, [145_500_000, 430_000_000]);
    check_irqs(&radio);
    radio.power_cycle()?;
    assert_eq!(radio.frequency_hz()?, 145_500_000);
    assert_eq!(radio.dsp_blocks(), Some(0));
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_scan_finds_a_carrier_and_keeps_servicing_both_bands()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.schedule_signal(4, 144_075_000, 128)?;
    radio.schedule_signal(4, 430_000_000, 155)?;
    radio.start_scan()?;
    radio.advance(26)?;
    assert_eq!(radio.scan_modes()?, [1, 0]);
    assert_eq!(radio.receiver_frequencies()?, [144_075_000, 430_000_000]);
    assert_eq!(radio.squelch_open()?, [true, true]);
    assert_eq!(radio.meter_samples()?, [128, 155]);
    assert!(radio.dsp_blocks().is_some_and(|count| count > 1000));
    radio.stop_scan()?;
    assert_eq!(radio.scan_modes()?, [0, 0]);
    check_irqs(&radio);
    Ok(())
}

// Send one nonzero sample per selected receiver, then clock out the tail.
// Count on the guest TX side before any conversion or normalization.
fn pulse(radio: &mut Radio, a: u32, b: u32) -> Result<Vec<[u32; 96]>> {
    let mut input = [0; 144];
    input[7 * 6] = a;
    input[7 * 6 + 3] = b;
    let mut output = vec![radio.dsp_input(&input)?];
    // The pulse can start partway through a tick. Check one full
    // interval at the end independent of the initial sample phase.
    for _ in 1..12 {
        output.push(radio.dsp_input(&[0; 144])?);
    }
    let before = radio.telemetry().ticks;
    for _ in 12..32 {
        output.push(radio.dsp_input(&[0; 144])?);
    }
    assert_eq!(radio.dsp_output(), output.last());
    assert_eq!(radio.telemetry().ticks - before, 1);
    check_irqs(radio);
    Ok(output)
}

fn nonzero(blocks: &[[u32; 96]]) -> usize {
    blocks.iter().flatten().filter(|&&v| v != 0).count()
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_rewind_restores_both_receive_histories() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_signal(430_000_000, 128)?;
    let saved = radio.snapshot()?;
    let a = 0x2000_0000;
    let b = 0x1000_0000;
    assert_eq!(nonzero(&pulse(&mut radio, a, 0)?), 558);
    radio.rewind(&saved)?;
    assert_eq!(nonzero(&pulse(&mut radio, 0, b)?), 555);
    radio.rewind(&saved)?;
    let both = pulse(&mut radio, a, b)?;
    assert_eq!(nonzero(&both), 559);
    radio.rewind(&saved)?;
    assert_eq!(pulse(&mut radio, a, b)?, both);
    radio.clear_signals()?;
    assert_eq!(nonzero(&pulse(&mut radio, a, b)?), 0);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_edits_change_audio_and_cannot_fall_back_to_synthetic_acks()
-> Result<(), Box<dyn std::error::Error>> {
    let mut images = stock()?;
    let tap = images.dsp.get_mut(0x3d1f9).context("centre tap")?;
    assert_eq!(*tap, 0x1e);
    *tap = 0x0e;
    let mut radio = Radio::with_dsp(images, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    assert_eq!(nonzero(&pulse(&mut radio, 0x2000_0000, 0)?), 566);
    let mut broken = stock()?;
    *broken.dsp.get_mut(0x98981).context("INT9 route")? = 66;
    let error = Radio::with_dsp(broken, DspMode::Firmware)
        .err()
        .context("accepted rerouted INT9")?;
    assert_eq!(
        error.root_cause().to_string(),
        "DSP INT9 disabled, busy or rerouted"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_battery_saver_preserves_the_guest_wake_delay()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    assert_eq!(num(&radio.cpu, 0xc0c0_1076, 1)?, 5);
    radio.set_signal(144_000_000, 128)?;
    radio.clear_signals()?;
    let replies = radio.telemetry().dsp_replies;
    // Menu 920 remains at its stock one-second setting. A new carrier
    // can reach the ADC before the DSP resumes refilling its TX banks.
    radio.advance(380)?;
    assert_eq!(radio.telemetry().dsp_replies, replies + 1);
    radio.set_signal(144_000_000, 128)?;
    assert_eq!(radio.meter_samples()?, [128, 0]);
    assert_eq!(nonzero(&pulse(&mut radio, 0x2000_0000, 0)?), 0);
    radio.advance(110)?;
    assert_eq!(radio.telemetry().dsp_replies, replies + 2);
    assert_eq!(nonzero(&pulse(&mut radio, 0x2000_0000, 0)?), 558);
    assert_eq!(num(&radio.cpu, 0xc0c0_1076, 1)?, 5);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_corrupt_shared_bank_requires_rewind() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    // Snapshot in the middle of the first tune, one block before a tick.
    for _ in 0..39 {
        let _out = radio.dsp_input(&[0; 144])?;
    }
    let saved = radio.snapshot()?;
    let at = crate::peer::TX + 0x3000;
    let code = num(&radio.cpu, at, 4)?;
    crate::machine::word(&mut radio.cpu, at, code ^ 1)?;
    let error = radio
        .dsp_input(&[0; 144])
        .err()
        .context("accepted edited shared code")?;
    assert!(
        error
            .root_cause()
            .to_string()
            .contains("unexpected live ARM store"),
        "{error:#}"
    );
    assert!(radio.dsp_output().is_none());
    crate::machine::word(&mut radio.cpu, at, code)?;
    assert!(radio.advance(1).is_err());
    radio.rewind(&saved)?;
    let before = radio.telemetry();
    let _out = radio.dsp_input(&[0; 144])?;
    assert_eq!(radio.telemetry().ticks, before.ticks + 1);
    for _ in 0..20 {
        let _out = radio.dsp_input(&[0; 144])?;
    }
    assert_eq!(radio.dsp_blocks(), Some(60));
    assert_eq!(radio.telemetry().dsp_replies, before.dsp_replies + 2);
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_mode_change_delivers_all_channel_notifications()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::PanelKey;

    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    let home = radio.snapshot()?;
    for (group, frequency) in [(4, 144_000_000), (5, 430_000_000)] {
        if group == 5 {
            radio.rewind(&home)?;
            radio.tap(PanelKey::Ab)?;
        }
        radio.tap(PanelKey::Mode)?;
        let mut count = radio.telemetry().dsp_replies;
        let mut observed = Vec::new();
        for _ in 0..100 {
            let _frame = radio.dsp_input(&[0; 144])?;
            let replies = radio.telemetry().dsp_replies;
            if replies != count {
                assert_eq!(replies, count + 1);
                let mut message = [0; 6];
                radio.cpu.mem_read(crate::peer::RX, &mut message)?;
                assert_eq!(message[2], count.to_le_bytes()[0]);
                observed.push(message);
                count = replies;
            }
        }
        assert_eq!(
            observed,
            [
                [0, 0x92, 3, 2, 0, 3],
                [0, 0x92, 4, 2, 1, 3],
                [group, 0xa7, 5, 2, 0xb8, 0x0b],
                [0, 0x92, 6, 2, 0, 3],
                [0, 0x92, 7, 2, 1, 3],
                [group, 0xa7, 8, 2, 0xb8, 0x0b],
            ]
        );
        assert_eq!(count, 9);
        radio.set_signal(frequency, 128)?;
        radio.advance(100)?;
        assert_eq!(radio.telemetry().dsp_replies, 10);
        let mut last = [0; 6];
        radio.cpu.mem_read(crate::peer::RX, &mut last)?;
        assert_eq!(last, [group, 0xad, 9, 0, 0, 0]);
        radio.clear_signals()?;
        assert_eq!(radio.telemetry().dsp_replies, 11);
        radio.cpu.mem_read(crate::peer::RX, &mut last)?;
        assert_eq!(last, [group, 0xa7, 10, 2, 0xb8, 0x0b]);
        check_irqs(&radio);
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_keeps_adjacent_samples_together_during_the_first_tune()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    let start = radio.telemetry();
    let mut statuses = Vec::new();
    let mut compares = Vec::new();
    let count = |r: &Radio| {
        r.cpu
            .get_data()
            .devices
            .irq_counts
            .get(&76)
            .copied()
            .unwrap_or_default()
    };
    let initial = count(&radio);
    for i in 1..=160 {
        let mut input = [0; 144];
        input[42] = u32::try_from(i)? << 16;
        let _output = radio.dsp_input(&input)?;
        assert_eq!(radio.dsp_blocks(), Some(i));
        if count(&radio) > initial + u32::try_from(compares.len())? {
            compares.push(i);
        }
        let sequence = start.dsp_replies + u32::try_from(statuses.len())?;
        if radio.telemetry().dsp_replies != sequence {
            assert_eq!(radio.telemetry().dsp_replies, sequence + 1);
            let mut message = [0; 6];
            radio.cpu.mem_read(crate::peer::RX, &mut message)?;
            let channel = message[4];
            assert_eq!(message, [0, 0x92, u8::try_from(sequence)?, 2, channel, 3]);
            statuses.push((i, channel));
        }
        assert_eq!(
            radio.telemetry().ticks,
            start.ticks + u32::try_from(i / 20)?
        );
    }
    assert_eq!(statuses, [(21, 1), (42, 0), (46, 1), (67, 0), (72, 1)]);
    // The first tune reprograms TIMER2 before settling at 5 ms.
    assert_eq!(
        compares,
        [
            2, 4, 8, 10, 12, 20, 30, 32, 40, 42, 46, 50, 60, 66, 70, 74, 80, 90, 100, 110, 120,
            130, 140, 150, 160
        ]
    );
    assert_eq!(count(&radio), initial + 25);
    assert_eq!(radio.telemetry().dsp_sent, start.dsp_sent + 18);
    assert_eq!(radio.telemetry().dsp_replies, start.dsp_replies + 5);
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_spaced_band_b_mode_changes_keep_processing_samples()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::PanelKey;

    let mut radio = Radio::with_dsp(stock()?.with_boot_input(8)?, DspMode::Firmware)?;
    radio.tap(PanelKey::Ab)?;
    radio.tune(162_425)?;
    // Waiting lets each receive filter run before the next command.
    // Back-to-back MODE presses can cancel the previous configuration.
    for (blocks, sent, replies) in [
        (222, 36, 9),
        (422, 39, 10),
        (623, 42, 11),
        (824, 44, 12),
        (1025, 46, 13),
        (1226, 49, 14),
        (1427, 51, 16),
    ] {
        radio.tap(PanelKey::Mode)?;
        radio.advance(10)?;
        assert_eq!(radio.dsp_blocks(), Some(blocks));
        assert_eq!(radio.telemetry().dsp_sent, sent);
        assert_eq!(radio.telemetry().dsp_replies, replies);
        assert_eq!(radio.receiver_frequencies()?, [144_000_000, 162_425_000]);
        check_irqs(&radio);
        if (422..=1025).contains(&blocks) {
            let saved = radio.snapshot()?;
            radio.set_signal(162_425_000, 128)?;
            radio.advance(26)?;
            assert_eq!(radio.squelch_open()?, [false, true]);
            let result = pulse(&mut radio, 0, 0x1000_0000)?;
            assert!(
                nonzero(&result) > 0,
                "empty band B output at block {blocks}"
            );
            radio.rewind(&saved)?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_press_configures_transmit_and_release_is_accepted()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.advance(4)?;
    let before = radio.telemetry();
    radio.set_ptt(PttState::Down)?;
    assert!(
        radio.set_ptt(PttState::Down).is_err(),
        "accepted a repeated PTT press"
    );
    radio.advance(4)?;
    let pressed = radio.telemetry();
    assert_eq!(
        pressed.dsp_sent,
        before.dsp_sent + 4,
        "unexpected transmit command count"
    );
    assert_eq!(
        pressed.dsp_replies,
        before.dsp_replies + 2,
        "unexpected transmit reply count"
    );
    assert_eq!(radio.screen()?.state, View::Home);
    radio.set_ptt(PttState::Up)?;
    assert!(
        radio.set_ptt(PttState::Up).is_err(),
        "accepted a repeated PTT release"
    );
    radio.advance(1)?;
    assert_eq!(radio.telemetry().dsp_sent, pressed.dsp_sent);
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_with_open_carrier_sends_the_transmit_command()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    radio.advance(2)?;
    assert_eq!(radio.squelch_open()?, [true, false]);
    let before = radio.telemetry();
    radio.set_ptt(PttState::Down)?;
    radio.advance(4)?;
    let pressed = radio.telemetry();
    assert_eq!(
        pressed.dsp_sent,
        before.dsp_sent + 5,
        "unexpected open-carrier transmit command count"
    );
    assert_eq!(
        pressed.dsp_replies,
        before.dsp_replies + 2,
        "unexpected open-carrier transmit reply count"
    );
    assert_eq!(radio.squelch_open()?, [false, false]);
    radio.set_ptt(PttState::Up)?;
    radio.advance(1)?;
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_sets_transmit_channel_state() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.advance(4)?;
    radio.set_ptt(PttState::Down)?;
    radio.advance(4)?;
    assert_eq!(radio.dsp_memory(0x1183_4570, 1)?, 0, "channel A state");
    assert_eq!(radio.dsp_memory(0x1183_4574, 1)?, 0, "channel B state");
    assert_eq!(radio.dsp_memory(0x1183_4580, 1)?, 1, "mixer state");
    assert_eq!(radio.dsp_memory(0x1182_d5ad, 1)?, 0, "channel A mode");
    assert_eq!(radio.dsp_memory(0x1182_9e58, 1)?, 1, "limiter selector");
    radio.set_ptt(PttState::Up)?;
    radio.advance(1)?;
    check_irqs(&radio);
    Ok(())
}
