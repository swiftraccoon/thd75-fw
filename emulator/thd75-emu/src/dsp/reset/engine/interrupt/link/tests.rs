// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::super::middle::Impulse;
use super::super::tests::{snapshot, source_one};
use super::{ARM_MAILBOX, Link, word};
use crate::dsp::reset::engine::Pins;
use anyhow::{Context as _, Result};

mod record;

fn started() -> Result<Link> {
    let mut cpu = snapshot()?;
    let post = cpu.progress.post.clone().context("missing post")?;
    let irq = cpu.trigger(&post)?;
    Ok(Link::new(cpu, post, irq))
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn recording_dirty_sync_tracks_only_written_halfwords() -> Result<(), Box<dyn std::error::Error>> {
    let mut link = started()?;
    let first = 0xc3d2_0000;
    let second = 0xc3d2_7d00;
    link.cpu.memory.changes.clear();
    link.cpu.memory.store(0x1183_0000, 4, 1)?;
    link.track_recording()?;
    let (address, bytes) = link.take_recording_dirty(0)?;
    assert_eq!(address, first, "unwritten first buffer address");
    assert!(bytes.is_empty(), "unwritten first buffer bytes");
    link.cpu.memory.changes.clear();
    link.cpu.memory.store_recording_halfword(first, 0x1234)?;
    link.cpu
        .memory
        .store_recording_halfword(first + 2, 0xabcd)?;
    link.cpu
        .memory
        .store_recording_halfword(second + 0x7cfe, 0x8000)?;
    link.track_recording()?;
    let (address, bytes) = link.take_recording_dirty(0)?;
    assert_eq!(address, first, "first buffer address");
    assert_eq!(bytes, [0x34, 0x12, 0xcd, 0xab], "first buffer dirty bytes");
    let (address, bytes) = link.take_recording_dirty(1)?;
    assert_eq!(address, second + 0x7cfe, "second buffer address");
    assert_eq!(bytes, [0x00, 0x80], "second buffer dirty bytes");
    let (address, bytes) = link.take_recording_dirty(0)?;
    assert_eq!(address, first, "cleared first buffer address");
    assert!(bytes.is_empty(), "cleared first buffer bytes");
    assert!(link.take_recording_dirty(2).is_err(), "invalid buffer");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn playback_sync_copies_only_the_descriptor_frame() -> Result<(), Box<dyn std::error::Error>> {
    let mut link = started()?;
    let descriptor = 0x1183_392c;
    let flag = 0x1183_3760;
    let first = 0xc3d1_0000;
    link.cpu.memory.store(descriptor, 4, u64::from(first))?;
    link.cpu.memory.store(flag, 1, 0)?;
    assert_eq!(link.playback_read()?, None, "inactive playback");
    link.cpu.memory.store(flag, 1, 1)?;
    assert_eq!(
        link.playback_read()?,
        Some((first, 16)),
        "first playback frame"
    );
    let bytes = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    link.sync_playback(first, &bytes)?;
    for (offset, &byte) in bytes.iter().enumerate() {
        assert_eq!(
            link.load(first + u32::try_from(offset)?, 1)?,
            u64::from(byte),
            "playback byte {offset}"
        );
    }
    // The next frame starts 16 bytes later and leaves the tail alone.
    link.sync_playback(first + 16, &[0xaa; 16])?;
    assert_eq!(link.load(first + 15, 1)?, 16, "previous frame tail");
    assert_eq!(link.load(first + 16, 1)?, 0xaa, "next frame head");
    link.cpu
        .memory
        .store(descriptor, 4, u64::from(first + 16))?;
    assert_eq!(
        link.playback_read()?,
        Some((first + 16, 16)),
        "second playback frame"
    );
    // The last 16-byte frame fits exactly; unaligned, short, and
    // out-of-range pointers are not synced.
    link.cpu
        .memory
        .store(descriptor, 4, u64::from(first + 0xfa00 - 16))?;
    assert_eq!(
        link.playback_read()?,
        Some((first + 0xfa00 - 16, 16)),
        "last playback frame"
    );
    for pointer in [0, first - 2, first + 1, first + 0xfa00 - 8, u32::MAX - 1] {
        link.cpu.memory.store(descriptor, 4, u64::from(pointer))?;
        assert_eq!(link.playback_read()?, None, "pointer {pointer:#x}");
    }
    assert!(
        link.sync_playback(first - 2, &[0; 16]).is_err(),
        "accepted pointer before playback DDR"
    );
    assert!(
        link.sync_playback(first + 0xfa00 - 8, &[0; 16]).is_err(),
        "accepted short playback tail"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn playback_sync_continues_while_the_descriptor_advances() -> Result<(), Box<dyn std::error::Error>>
{
    let mut link = started()?;
    let descriptor = 0x1183_392c;
    let flag = 0x1183_3760;
    let first = 0xc3d1_0000;
    link.cpu.memory.store(descriptor, 4, u64::from(first))?;
    link.cpu.memory.store(flag, 1, 0)?;
    assert_eq!(link.playback_read()?, None, "inactive playback");
    link.cpu.memory.store(flag, 1, 1)?;
    assert_eq!(
        link.playback_read()?,
        Some((first, 16)),
        "first playback frame"
    );
    // The guest clears the flag one buffer before the descriptor stops
    // advancing. A new pointer still requires a sync.
    link.cpu.memory.store(flag, 1, 0)?;
    link.cpu
        .memory
        .store(descriptor, 4, u64::from(first + 16))?;
    assert_eq!(
        link.playback_read()?,
        Some((first + 16, 16)),
        "flag cleared before descriptor advance"
    );
    assert_eq!(
        link.playback_read()?,
        None,
        "stopped descriptor without flag"
    );
    let last = first + 0xfa00 - 16;
    link.cpu.memory.store(descriptor, 4, u64::from(last))?;
    assert_eq!(
        link.playback_read()?,
        Some((last, 16)),
        "final playback frame after flag clear"
    );
    link.cpu
        .memory
        .store(descriptor, 4, u64::from(first + 0xfa00))?;
    assert_eq!(link.playback_read()?, None, "pointer past final frame");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn only_the_current_clear_releases_one_ring_row() -> Result<(), Box<dyn std::error::Error>> {
    let mut link = started()?;
    assert!(link.next().is_err(), "overwrote the unread first packet");
    for wrong in [0x0100_8080, 0x0100_8001, 0x0101_8000, 0x0200_8000] {
        assert!(link.acknowledge(wrong).is_err(), "accepted {wrong:#010x}");
    }
    assert_eq!(word(&link.cpu.memory, ARM_MAILBOX)?, 0x0100_8080);
    let mut ack = 0x0100_8000;
    for (header, count, logged) in [(0x0101_9080_u32, 1, 0x1a), (0x0202_a081, 0, 0x28)] {
        link.acknowledge(ack)?;
        assert!(link.acknowledge(ack).is_err(), "duplicate ARM clear");
        let mut expected = [0; 20];
        expected[..4].copy_from_slice(&header.to_le_bytes());
        assert_eq!(link.next()?, expected);
        assert_eq!(word(&link.cpu.memory, 0x1183_eb68)?, 3 - count);
        assert_eq!(word(&link.cpu.memory, 0x1183_eb6c)?, count);
        assert_eq!(link.cpu.memory.load(0x8000_97d0, 2)?, logged);
        assert!(link.acknowledge(ack).is_err(), "accepted stale ARM clear");
        assert!(link.next().is_err(), "overwrote a pending packet");
        ack = header & !0x80;
    }
    link.acknowledge(ack)?;
    assert!(link.next().is_err(), "serviced an empty ring");
    Ok(link.cpu.check_idle()?)
}

fn ready() -> Result<Link> {
    acknowledge_startup(started()?)
}

fn acknowledge_startup(mut link: Link) -> Result<Link> {
    link.levels([255; 2])?;
    link.acknowledge(0x0100_8000)?;
    for ack in [0x0101_9000, 0x0202_a001] {
        let _packet = link.next()?;
        link.acknowledge(ack)?;
    }
    Ok(link)
}

fn home() -> Result<Link> {
    // The bare section lacks the ARM's sixteen FF bytes. The DSP
    // consumes these at startup, before the first mailbox exchange.
    let mut cpu = source_one()?;
    for address in [0x8000_0400, 0x8000_0408] {
        cpu.memory.store(address, 8, u64::MAX)?;
    }
    let mut link = acknowledge_startup(cpu.handshake(Pins::STOCK)?)?;
    let mut shared = link.shared()?.to_vec();
    let commands = [
        0x0781, 0x0082, 0x0781, 0x1681, 0x0981, 0x0981, 0x2083, 0x1180, 0x0481, 0x1180, 0x1083,
        0x1082,
    ];
    for (sequence, command) in (0_u32..).zip(commands) {
        // Each 0x1180 command consumes the preceding batch's enable.
        match sequence {
            6 => *shared.get_mut(0x136).context("channel B")? = 1,
            8 => *shared.get_mut(0x135).context("channel A")? = 1,
            _ => {}
        }
        shared
            .first_chunk_mut::<4>()
            .context("short TX")?
            .copy_from_slice(&((sequence << 16) | command).to_le_bytes());
        link.command(&mut shared)?;
    }
    Ok(link)
}

fn advance(link: &mut Link) -> Result<()> {
    let frame = link.cpu.transfer_frame(&[0; 144])?;
    let _rx = link.receive_frame(frame.rx_link, frame.source)?;
    Ok(())
}

// Supply distinct impulses to the two receiver lanes in the same row.
// Let the full interrupt finish, then inspect the following silent
// block before the final mixer can clear either channel's output.
fn receive_tail(link: &mut Link, a: u32, b: u32) -> Result<[[u32; 8]; 2]> {
    let cpu = &mut link.cpu;
    let mut input = [0; 144];
    input[7 * 6] = a;
    input[7 * 6 + 3] = b;
    let frame = cpu.transfer_frame(&input)?;
    let prior = cpu.regs;
    let _rx = cpu.begin_frame(&link.startup, frame.rx_link)?;
    let trace = cpu.refill_audio(frame.source)?.context("missing band A")?;
    cpu.finish_interrupt(&prior)?;
    cpu.resume_idle()?;
    assert_eq!(trace.input, cpu.halfwords(0x1182_e570)?);
    assert_eq!(trace.input[7], if a == 0 { 0 } else { 8190 });
    let other = cpu.halfwords::<24>(0x1183_1570)?;
    assert_eq!(other[7], if b == 0 { 0 } else { -4096 });

    let frame = cpu.transfer_frame(&[0; 144])?;
    let _rx = cpu.begin_frame(&link.startup, frame.rx_link)?;
    cpu.until(0x1181_4d10)?;
    cpu.first_audio()?;
    let tail = cpu.middle_calls()?.context("missing band A tail")?;
    assert_eq!(tail.mix, cpu.bank(0x1182_d388)?);
    Ok([tail.mix, cpu.bank(0x1182_d3a8)?])
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn simultaneous_receive_channels_keep_independent_histories()
-> Result<(), Box<dyn std::error::Error>> {
    let mut link = home()?;
    for _ in 0..32 {
        advance(&mut link)?;
    }
    link.pending_status()?;
    link.levels([0x1_8000; 2])?;
    let [a, silent_b] = receive_tail(&mut link.clone(), 0x2000_0000, 0)?;
    let [silent_a, b] = receive_tail(&mut link.clone(), 0, 0x1000_0000)?;
    assert_eq!(silent_a, [0; 8]);
    assert_eq!(silent_b, [0; 8]);
    assert_ne!(a, silent_a);
    assert_ne!(b, silent_b);
    assert_ne!(a, b);
    let both = receive_tail(&mut link.clone(), 0x2000_0000, 0x1000_0000)?;
    assert_eq!(both, [a, b]);

    // A corrupt band B descriptor must never silently borrow A's history.
    link.cpu.memory.store(0x1183_0610, 4, 0x1182_e530)?;
    let error = receive_tail(&mut link, 0, 0x1000_0000)
        .err()
        .context("accepted shared RX filter history")?;
    assert!(error.to_string().contains("DSP band B"), "{error:#}");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn channel_status_waits_for_service_then_for_the_earlier_arm_read()
-> Result<(), Box<dyn std::error::Error>> {
    let mut link = home()?;
    for _ in 0..20 {
        advance(&mut link)?;
    }
    let row = link.post.ring + 3 * 20;
    assert_eq!(word(&link.cpu.memory, row)?, 0x8000_5b60);
    assert_eq!(word(&link.cpu.memory, row + 4)?, 0x0301);
    assert_eq!(word(&link.cpu.memory, ARM_MAILBOX)?, 0x0202_a001);
    assert_eq!(word(&link.cpu.memory, 0x1183_eb6c)?, 1);
    for (address, value) in [(row, 0x8000_69c0), (row + 4, 0x0300)] {
        let mut bad = Link::new(link.cpu.clone(), link.post.clone(), link.startup.clone());
        bad.cpu.memory.store(address, 4, value)?;
        let error = advance(&mut bad).err().context("published a damaged row")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("incorrect DSP ring"),
            "{error:#}"
        );
        assert_eq!(word(&bad.cpu.memory, ARM_MAILBOX)?, 0x0202_a001);
    }
    advance(&mut link)?;
    assert_eq!(word(&link.cpu.memory, 0x1183_eb6c)?, 0);
    assert_eq!(word(&link.cpu.memory, ARM_MAILBOX)?, 0x0203_9280);
    assert_eq!(word(&link.cpu.memory, ARM_MAILBOX + 4)?, 0x0301);
    for _ in 22..=32 {
        advance(&mut link)?;
        assert_eq!(word(&link.cpu.memory, row + 20)?, 0x8000_5b60);
        assert_eq!(word(&link.cpu.memory, row + 24)?, 0x0300);
        assert_eq!(word(&link.cpu.memory, 0x1183_eb6c)?, 1);
        assert_eq!(link.cpu.writebacks, 5);
    }
    link.cpu.memory.store(row + 24, 4, 0x0301)?;
    assert!(
        link.pending_status().is_err(),
        "accepted duplicated channel B"
    );
    link.cpu.memory.store(row + 24, 4, 0x0300)?;
    link.acknowledge(0x0203_9200)?;
    assert!(link.pending_status().is_err(), "missed ARM status clear");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn monitor_gate_preserves_the_other_settings_and_requires_a_level()
-> Result<(), Box<dyn std::error::Error>> {
    let mut link = home()?;
    let original = link.shared()?.to_vec();
    let mut command = original.clone();
    command
        .first_chunk_mut::<4>()
        .context("short TX")?
        .copy_from_slice(&[0x81, 8, 12, 0]);
    *command.get_mut(0x479).context("missing Monitor setting")? = 1;
    for offset in [1, 2, 0x478, 0x479, 0x47a, 0xd32] {
        let mut invalid = command.clone();
        *invalid.get_mut(offset).context("short command")? ^= 1;
        assert!(
            link.command(&mut invalid).is_err(),
            "accepted change at {offset:#x}"
        );
        assert_eq!(link.shared()?, original);
    }
    link.command(&mut command)?;
    assert_eq!(word(&link.cpu.memory, 0x1182_9da4)?, 0x100);
    let report = link.receive_monitor()?;
    assert!(report.contains("Tagged TX  0 nonzero of 2976 words"));
    let copy = || Link::new(link.cpu.clone(), link.post.clone(), link.startup.clone());
    let levels = [0x0001_8000, 0x7f];
    let mut input = [0; 144];
    assert_eq!(copy().convert_input(levels, &input)?, Impulse::default());
    for (column, slot) in (0..6).zip(42..48) {
        let sample = input.get_mut(slot).context("missing DMA sample")?;
        *sample = 0x2000_0000;
        let actual = copy().convert_input(levels, &input)?;
        let mut expected = Impulse::default();
        if column == 0 {
            expected.input[7] = 8190;
            expected
                .input
                .get_mut(8..)
                .context("missing tail")?
                .fill(-2);
            expected.filtered = [
                0, 0, 0, 0, 0, 0, 0, -16, -30, -37, -18, 32, 94, 127, 84, -49, -224, -338, -265,
                67, 628, 1270, 1781, 1976,
            ];
            expected.decimated = [0, 0, -30, 32, 84, -338, 628, 1976];
            expected.second = [0, 0, -2, -4, -1, 2, -2, 99];
            expected.half_rate = [0, -4, 2, 99];
            // This isolated setup lacks the ARM's full coefficient
            // settings. Verify the active lanes independently of gain.
            assert_eq!(
                actual.mix.map(|v| v & 0x7fff_ffff != 0),
                [false, false, true, true, true, true, true, true]
            );
            expected.mix = actual.mix;
            assert!(
                copy().convert_input([0x8000, 0x7f], &input).is_err(),
                "accepted closed squelch"
            );
        }
        assert_eq!(actual, expected, "column {column}");
        input.fill(0);
    }
    Ok(())
}

fn first_command(link: &Link) -> Result<Vec<u8>> {
    let mut bank = link.shared()?.to_vec();
    bank.get_mut(..4)
        .context("short TX")?
        .copy_from_slice(&[0x81, 7, 0, 0]);
    Ok(bank)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn reject_bad_sequence_unsolicited_settings_and_code_before_int9()
-> Result<(), Box<dyn std::error::Error>> {
    let mut link = ready()?;
    let original = link.shared()?.to_vec();
    for offset in [2, 19, 0x136, 0x148, 0x3000, 0x98a4] {
        let mut bank = first_command(&link)?;
        *bank.get_mut(offset).context("short command bank")? ^= 1;
        assert!(link.command(&mut bank).is_err(), "accepted {offset:#x}");
        assert_eq!(link.shared()?, original);
    }
    let mut bank = first_command(&link)?;
    link.command(&mut bank)?;
    assert!(bank.starts_with(&[1, 7, 0, 0]), "missing command clear");
    assert_eq!(word(&link.cpu.memory, 0x8000_0148)?, 4);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn damaged_dispatch_clear_or_signal_cannot_acknowledge_the_arm()
-> Result<(), Box<dyn std::error::Error>> {
    let base = ready()?;
    for (address, replacement, reason) in [
        (0x1183_e6f4, 0x1180_f658, "group dispatch"),
        (0x8000_3064, 0, "command target"),
        (0x8000_3078, 0, "before clearing"),
        (0x8000_308c, 0, "before clearing"),
        (0x8000_3090, 0, "command signal"),
        (0x8000_3094, 0, "command acknowledgment"),
    ] {
        let mut link = Link::new(base.cpu.clone(), base.post.clone(), base.startup.clone());
        link.cpu.memory.store(address, 4, replacement)?;
        let mut bank = first_command(&link)?;
        let original = bank.clone();
        let failure = link.command(&mut bank).err().context("unearned IRQ 29")?;
        assert!(
            failure.root_cause().to_string().contains(reason),
            "edit at {address:#x} failed with {failure:#}"
        );
        assert_eq!(bank, original, "partially returned DSP state");
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn late_clear_resumes_the_waiting_ring_on_the_next_frame() -> Result<(), Box<dyn std::error::Error>>
{
    let mut link = started()?;
    let cpu = &mut link.cpu;
    for _ in 0..3 {
        let prior = cpu.regs;
        let frame = cpu.transfer_frame(&[0; 144])?;
        let _rx = cpu.begin_frame(&link.startup, frame.rx_link)?;
        cpu.until(0x1181_4c1c)?;
        cpu.refill(frame.source)?;
        cpu.finish_interrupt(&prior)?;
        cpu.resume_idle()?;
        assert_eq!(word(&cpu.memory, ARM_MAILBOX)?, 0x0100_8080);
        assert_eq!(word(&cpu.memory, 0x1183_eb6c)?, 2);
    }
    assert_eq!(word(&cpu.memory, 0x8000_97d0)?, 0x0003_000d);
    link.acknowledge(0x0100_8000)?;
    assert!(
        link.next()?.starts_with(&[0x80, 0x90, 1, 1]),
        "wrong status"
    );
    assert_eq!(word(&link.cpu.memory, 0x8000_0148)?, 5);
    assert_eq!(link.cpu.memory.load(0x8000_97d0, 2)?, 0x1a);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn reset_transition_requires_the_observed_record_and_state()
-> Result<(), Box<dyn std::error::Error>> {
    let mut link = home()?;
    let post = link.post.clone();
    let cpu = &mut link.cpu;
    cpu.pc = 0x1182_8720;
    cpu.regs.write(false, 4, 2)?;
    cpu.regs.write(true, 3, 0x1181_54e0)?;
    cpu.regs.write(true, 4, 0)?;
    cpu.regs.write(true, 11, 0x1183_456c)?;
    cpu.memory.store(0x1183_456c, 1, 1)?;
    cpu.memory.store(0x1183_456d, 1, 8)?;
    cpu.memory.store(0x1183_456e, 1, 1)?;
    cpu.memory.store(0x1183_456f, 1, 2)?;
    for (record, id, state, caller, status, reason) in [
        (0x1183_4570, 2, 1, 0x1181_54e0, 0, "reset state record"),
        (0x1183_456c, 0, 1, 0x1181_54e0, 0, "channel 2 record ID 0"),
        (
            0x1183_456c,
            2,
            0,
            0x1181_54e0,
            0,
            "channel 2 transition 0 to 0",
        ),
        (
            0x1183_456c,
            2,
            2,
            0x1181_54e0,
            0,
            "channel 2 transition 2 to 0",
        ),
        (
            0x1183_456c,
            2,
            1,
            0x1181_5504,
            0,
            "channel 2 transition 1 to 0 from 0x11815504",
        ),
        (
            0x1183_456c,
            2,
            1,
            0x1181_54e0,
            3,
            "channel 2 transition 1 to 3",
        ),
    ] {
        cpu.regs.write(true, 11, record)?;
        cpu.regs.write(true, 3, caller)?;
        cpu.regs.write(true, 4, status)?;
        cpu.memory.store(0x1183_456f, 1, id)?;
        cpu.memory.store(0x1183_456c, 1, state)?;
        let error = cpu
            .post_transition(&post, 2)
            .err()
            .context("accepted invalid reset transition")?;
        assert!(error.root_cause().to_string().contains(reason), "{error:#}");
    }
    cpu.regs.write(true, 11, 0x1183_456c)?;
    cpu.regs.write(true, 3, 0x1181_54e0)?;
    cpu.regs.write(true, 4, 0)?;
    cpu.memory.store(0x1183_456c, 1, 1)?;
    cpu.memory.store(0x1183_456f, 1, 2)?;
    cpu.regs.write(false, 4, 0)?;
    let error = cpu
        .post_transition(&post, 2)
        .err()
        .context("accepted wrong channel register")?;
    assert!(
        error
            .root_cause()
            .to_string()
            .contains("channel 2 transition 1 to 0 from 0x118154e0"),
        "{error:#}"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn channel_transition_requires_the_record_id_and_state() -> Result<(), Box<dyn std::error::Error>> {
    let mut link = home()?;
    let post = link.post.clone();
    let cpu = &mut link.cpu;
    cpu.pc = 0x1182_8720;
    for channel in [0_u8, 1] {
        let base = 0x1183_4570 + u32::from(channel) * 4;
        cpu.regs.write(false, 4, u32::from(channel))?;
        cpu.regs.write(true, 3, 0x1181_5504)?;
        cpu.regs.write(true, 4, 3)?;
        cpu.regs.write(true, 11, base)?;
        cpu.memory.store(base, 1, 2)?;
        cpu.memory.store(base + 3, 1, u64::from(channel))?;
        cpu.memory.store(base + 3, 1, u64::from(channel ^ 1))?;
        let error = cpu
            .post_transition(&post, channel)
            .err()
            .context("accepted wrong channel ID")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains(&format!("channel {channel} record ID")),
            "{error:#}"
        );
        cpu.memory.store(base + 3, 1, u64::from(channel))?;
        cpu.memory.store(base, 1, 0)?;
        let error = cpu
            .post_transition(&post, channel)
            .err()
            .context("accepted wrong prior state")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains(&format!("channel {channel} transition 0 to 3")),
            "{error:#}"
        );
        cpu.memory.store(base, 1, 2)?;
        cpu.regs.write(true, 3, 0x1181_54e0)?;
        let error = cpu
            .post_transition(&post, channel)
            .err()
            .context("accepted wrong caller")?;
        assert!(
            error.root_cause().to_string().contains(&format!(
                "channel {channel} transition 2 to 3 from 0x118154e0"
            )),
            "{error:#}"
        );
        cpu.regs.write(true, 3, 0x1181_5504)?;
        cpu.regs.write(true, 4, 0)?;
        let error = cpu
            .post_transition(&post, channel)
            .err()
            .context("accepted wrong payload")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains(&format!("channel {channel} transition 2 to 0")),
            "{error:#}"
        );
        cpu.regs.write(true, 4, 3)?;
        cpu.regs.write(true, 11, base + 4)?;
        let error = cpu
            .post_transition(&post, channel)
            .err()
            .context("accepted wrong record base")?;
        assert!(
            error
                .root_cause()
                .to_string()
                .contains(&format!("channel {channel} state record")),
            "{error:#}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn tx_command_uses_the_observed_handler_and_callback() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(
        std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
    );
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let header = 0x0121_0482;
    let (handler, callback) = super::command::targets(header)?;
    assert_eq!(
        (handler, callback),
        (0x8000_5820, 0x8000_6be0),
        "observed TX command targets"
    );
    // Group 2 selects its handler from the table at 0x800094d0 with
    // the command's high byte. The shared bank starts at file offset 0x40000.
    let entry = 0x8000_94d0 + 4 * ((header >> 8) & 0xff);
    let offset = usize::try_from(entry - 0x8000_0000 + 0x4_0000)?;
    let table = data
        .get(offset..offset + 4)
        .context("short handler table")?;
    assert_eq!(
        u32::from_le_bytes(table.try_into()?),
        handler,
        "firmware dispatch table entry"
    );
    for wrong in [
        0x0021_0482,
        0x0121_0483,
        0x0121_0582,
        0x0221_0482,
        0x0121_0480,
    ] {
        assert!(
            super::command::targets(wrong).is_err(),
            "accepted {wrong:#010x}"
        );
    }
    let mut link = home()?;
    let post = link.post.clone();
    let cpu = &mut link.cpu;
    cpu.memory.store(0x8000_97e0, 4, 0x21)?;
    cpu.memory.store(0x8000_0000, 4, u64::from(header))?;
    cpu.memory.store(0x1182_9c60, 4, u64::from(header))?;
    cpu.receive_command(&post, header, handler, callback)?;
    assert_eq!(
        word(&cpu.memory, 0x8000_98a4)?,
        callback,
        "handler callback"
    );
    assert_eq!(word(&cpu.memory, 0x8000_97e0)?, 0x22, "command count");
    let mut bad = home()?;
    let post = bad.post.clone();
    bad.cpu.memory.store(0x8000_97e0, 4, 0x21)?;
    bad.cpu.memory.store(0x8000_0000, 4, u64::from(header))?;
    bad.cpu.memory.store(0x1182_9c60, 4, u64::from(header))?;
    let error = bad
        .cpu
        .receive_command(&post, header, handler, 0x8000_6be2)
        .err()
        .context("accepted wrong callback")?;
    assert!(
        error.root_cause().to_string().contains("0x80006be0"),
        "{error:#}"
    );
    Ok(())
}
