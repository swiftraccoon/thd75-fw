// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Strict D-STAR header delivery at blocks 556 and 557.

use super::*;
use crate::View;
use crate::reception::DirectCall;
use crate::reception::native::{
    Band, HEADER_CAPTURE_SAMPLES, assert_header_empty, assert_header_empty_b, check_irqs, dsp_bytes,
};
use anyhow::{Result, ensure};

const HEADER_BUFFER_A: u32 = 0x8000_0c10;
const HEADER_BUFFER_B: u32 = 0x8000_1010;
const HEADER_SOURCE_A: u32 = 0x1182_a108;
const HEADER_SOURCE_B: u32 = 0x1182_a280;

fn header_buffer(band: Band) -> u32 {
    match band {
        Band::A => HEADER_BUFFER_A,
        Band::B => HEADER_BUFFER_B,
    }
}

fn header_source(band: Band) -> u32 {
    match band {
        Band::A => HEADER_SOURCE_A,
        Band::B => HEADER_SOURCE_B,
    }
}

fn pending_builder(band: Band, valid_pfcs: bool) -> [u8; 4] {
    match (band, valid_pfcs) {
        (Band::A, true) => 0x8000_3d40_u32.to_le_bytes(),
        (Band::B, true) => 0x8000_3dc0_u32.to_le_bytes(),
        (Band::A, false) => 0x8000_5d60_u32.to_le_bytes(),
        (Band::B, false) => 0x8000_5da0_u32.to_le_bytes(),
    }
}

fn ring_row(builder: [u8; 4], payload: u8) -> [u8; 20] {
    let mut row = [0_u8; 20];
    row[..4].copy_from_slice(&builder);
    row[4] = payload;
    row
}

fn assert_ring_cursors(
    radio: &Radio,
    name: &str,
    published: u64,
    queued: u64,
    pending: u64,
) -> Result<()> {
    assert_memory(
        radio,
        name,
        &[
            (RING_CURSOR, 4, published),
            (RING_CURSOR + 4, 4, queued),
            (RING_CURSOR + 8, 4, pending),
        ],
    )
}

fn assert_pending_task_state(
    radio: &Radio,
    band: Band,
    name: &str,
    receiver_free: (u32, u32),
) -> Result<()> {
    let message = match band {
        Band::A => TASK_MESSAGE_A,
        Band::B => TASK_MESSAGE_B,
    };
    let copy = [
        radio.dsp_memory(TASK_MESSAGE_COPY, 4)?,
        radio.dsp_memory(TASK_MESSAGE_COPY + 4, 4)?,
        radio.dsp_memory(TASK_MESSAGE_COPY + 8, 4)?,
        radio.dsp_memory(TASK_MESSAGE_COPY + 12, 4)?,
    ];
    ensure!(
        copy == message.map(u64::from),
        "{name}: wrong task 4 message copy"
    );
    assert_memory(
        radio,
        name,
        &[
            (READY, 4, 1),
            (ACTIVE, 4, u64::from(IDLE_RECORD)),
            (ACTIVE + 4, 4, u64::from(HEADS)),
            (LOCK, 4, 0),
            (LOCK + 8, 4, 0),
            (TASK4_RECORD + 16, 4, u64::from(TASK_SAVED_FRAME)),
            (TASK4_RECORD + 20, 4, 2),
            (TASK4_RECORD + 24, 4, u64::from(TASK_WAITER)),
            (RECEIVER_RECORD + 16, 4, u64::from(RECEIVER_SAVED_FRAME)),
            (RECEIVER_RECORD + 20, 4, 2),
            (RECEIVER_RECORD + 24, 4, u64::from(RECEIVER_WAITER)),
            (TASK_HEAD, 4, u64::from(TASK_HEAD)),
            (TASK_TAIL, 4, u64::from(TASK_HEAD)),
            (TASK_SLOTS_FIELD, 4, u64::from(TASK_SLOTS)),
            (TASK_FREE, 4, u64::from(TASK_POOL + TASK_NODE_SIZE)),
            (TASK_FREE + 4, 4, u64::from(TASK_NODE)),
            (RECEIVER_HEAD, 4, u64::from(RECEIVER_HEAD)),
            (RECEIVER_TAIL, 4, u64::from(RECEIVER_HEAD)),
            (RECEIVER_MAILBOX + 0x10, 4, 20),
            (RECEIVER_FREE, 4, u64::from(receiver_free.0)),
            (RECEIVER_FREE + 4, 4, u64::from(receiver_free.1)),
        ],
    )
}

fn assert_delivery_556(radio: &Radio, band: Band, valid_pfcs: bool, name: &str) -> Result<()> {
    let group = match band {
        Band::A => 4_u8,
        Band::B => 5_u8,
    };
    let mut mailbox = [0_u8; 20];
    mailbox[0] = group;
    mailbox[1] = 0xaa;
    mailbox[2] = 13;
    mailbox[3] = 1;
    ensure!(
        dsp_bytes(radio, ARM_MAILBOX, 20)? == mailbox,
        "{name}: unexpected ARM notification after block 556"
    );
    assert_pending_task_state(radio, band, name, (0x1183_9280, 0x1183_9260))?;
    assert_ring_cursors(radio, name, 7, 6, 1)?;
    let payload = if valid_pfcs { 0 } else { 2 };
    ensure!(
        dsp_bytes(radio, RING + 6 * 20, 20)?
            == ring_row(pending_builder(band, valid_pfcs), payload),
        "{name}: unexpected pending ring row after block 556"
    );
    ensure!(
        radio.telemetry().dsp_replies == 14
            && radio.telemetry().dsp_sent == 32
            && radio.telemetry().dsp_timeouts == 0,
        "{name}: unexpected DSP transfer counts after block 556"
    );
    ensure!(
        radio.screen()?.state == View::Home,
        "{name}: left Home after block 556"
    );
    assert_header_empty(radio)?;
    assert_header_empty_b(radio)?;
    check_irqs(radio)
}

fn assert_delivery_557(
    radio: &Radio,
    band: Band,
    valid_pfcs: bool,
    header: &[u8; 41],
    name: &str,
) -> Result<()> {
    let group = match band {
        Band::A => 4_u8,
        Band::B => 5_u8,
    };
    let payload = if valid_pfcs { 0 } else { 2 };
    let mut mailbox = [0_u8; 20];
    mailbox[0] = group;
    mailbox[1] = if valid_pfcs { 0xa4 } else { 0xaf };
    mailbox[2] = 14;
    mailbox[3] = 1;
    mailbox[4] = payload;
    ensure!(
        dsp_bytes(radio, ARM_MAILBOX, 20)? == mailbox,
        "{name}: unexpected ARM mailbox after block 557"
    );
    ensure!(
        radio.telemetry().dsp_replies == 15
            && radio.telemetry().dsp_sent == 32
            && radio.telemetry().dsp_timeouts == 0,
        "{name}: unexpected DSP transfer counts after block 557"
    );
    assert_pending_task_state(radio, band, name, (0x1183_92a0, 0x1183_9280))?;
    assert_ring_cursors(radio, name, 7, 7, 0)?;
    ensure!(
        dsp_bytes(radio, RING + 6 * 20, 20)?
            == ring_row(pending_builder(band, valid_pfcs), payload),
        "{name}: unexpected ring row after block 557"
    );
    let zero = [0_u8; 41];
    let expected = if valid_pfcs {
        header.as_slice()
    } else {
        zero.as_slice()
    };
    let other = band.other();
    ensure!(
        dsp_bytes(radio, header_source(band), 41)?.as_slice() == expected
            && dsp_bytes(radio, header_buffer(band), 41)?.as_slice() == expected,
        "{name}: active band header buffers differ from expected"
    );
    ensure!(
        dsp_bytes(radio, header_source(other), 41)?.as_slice() == zero.as_slice()
            && dsp_bytes(radio, header_buffer(other), 41)?.as_slice() == zero.as_slice(),
        "{name}: opposite band header buffers changed"
    );
    ensure!(
        radio.screen()?.state == View::Home,
        "{name}: left Home after block 557"
    );
    check_irqs(radio)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn live_dstar_header_delivery_requires_success_at_556_and_557()
-> Result<(), Box<dyn std::error::Error>> {
    let calls = [
        (
            Band::A,
            DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?,
        ),
        (
            Band::B,
            DirectCall::with_text("W1AW", "", "Hello from the lab!")?,
        ),
    ];
    for (band, call) in calls {
        let header = call.header_bytes()?;
        let valid = call.waveform(1200)?;
        let damaged = call.invalid_pfcs_waveform(1200)?;
        for (variant, samples, valid_pfcs) in [
            ("valid PFCS", &valid, true),
            ("damaged PFCS", &damaged, false),
        ] {
            let name = format!("{variant} {}", band.name());
            let mut radio = dstar_header_radio(samples, band, &name)?;
            let base = radio
                .dsp_blocks()
                .context("missing DSP block count")?
                .checked_sub(u64::try_from(HEADER_CAPTURE_SAMPLES.div_ceil(24))?)
                .context("short header block count")?;
            feed_until_row(&mut radio, samples, base, 556, band.column())?;
            if radio.dsp_blocks() != Some(556) {
                return Err(anyhow::anyhow!("{name}: did not stop at block 556").into());
            }
            assert_delivery_556(&radio, band, valid_pfcs, &name)?;
            feed_until_row(&mut radio, samples, base, 557, band.column())?;
            if radio.dsp_blocks() != Some(557) {
                return Err(anyhow::anyhow!("{name}: did not stop at block 557").into());
            }
            assert_delivery_557(&radio, band, valid_pfcs, &header, &name)?;
        }
    }
    Ok(())
}
