// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::dsp::reset::engine::dstar::checkpoint::{self, Checkpoint};
use crate::reception::native::{
    Band, HEADER_BITS, HEADER_CAPTURE_SAMPLES, MASK_ADDRESS, MASK_BYTES, OFFSETS_ADDRESS,
    assert_header_capture_at_555, assert_header_empty, assert_header_empty_b, check_irqs,
    dsp_bytes, read_u16s, reverse_mask_chunks,
};
use crate::reception::{DirectCall, HeaderReference};
use crate::{DspMode, Images, PanelKey, Radio, View};
use anyhow::Result;
use std::{env, path::PathBuf};

mod delivery;
mod pfcs;

const WORKER_MESSAGE: u32 = 0x1183_7e24;
const WORKER_FRAME_RETURN: u32 = 0x1182_6190;
const WORKER_NODE_PREV: u32 = WORKER_POOL + 3 * WORKER_NODE_SIZE;
const LIVE_WORKER_FREE_HEAD: u32 = WORKER_POOL + 5 * WORKER_NODE_SIZE;
const RING_BUILDER: u32 = RING + 0x3c;
const RING_NOTIFICATION: u32 = RING + 0x40;
const RING_CURSOR: u32 = 0x1183_eb64;
const ARM_MAILBOX: u32 = 0x8000_0080;
const IDLE_RECORD: u32 = 0x1183_a600;
const DV_COPY_DEST: u32 = 0x8000_0d20;
const DV_COPY_SOURCE: u32 = 0x1182_a218;
const MODE_TWO_BUILDER: u32 = 0x8000_6020;

fn stock() -> Result<Images> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Images::load(&dir, boot.as_deref())
}

fn feed_until(radio: &mut Radio, samples: &[i16], base: u64, blocks: u64) -> Result<()> {
    // Resume from the current block so a caller can stop at an
    // intermediate block and continue with the same sample stream.
    let current = radio.dsp_blocks().unwrap_or(base);
    let start = usize::try_from(current.saturating_sub(base))?;
    for chunk in samples.chunks(24).skip(start) {
        if radio.dsp_blocks() == Some(blocks) {
            return Ok(());
        }
        let mut input = [0; 144];
        for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(chunk) {
            row[0] = u32::from(sample.cast_unsigned()) << 16;
        }
        let _output = radio.dsp_input(&input)?;
    }
    for _ in 0..40 {
        if radio.dsp_blocks() == Some(blocks) {
            return Ok(());
        }
        let _output = radio.dsp_input(&[0; 144])?;
    }
    assert!(
        radio.dsp_blocks() == Some(blocks),
        "did not reach DSP block {blocks}"
    );
    Ok(())
}

fn feed_until_row(
    radio: &mut Radio,
    samples: &[i16],
    base: u64,
    blocks: u64,
    column: usize,
) -> Result<()> {
    let current = radio.dsp_blocks().unwrap_or(base);
    let start = usize::try_from(current.saturating_sub(base))?;
    for chunk in samples.chunks(24).skip(start) {
        if radio.dsp_blocks() == Some(blocks) {
            return Ok(());
        }
        let mut input = [0; 144];
        for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(chunk) {
            let slot = row.get_mut(column).context("short DSP input row")?;
            *slot = u32::from(sample.cast_unsigned()) << 16;
        }
        let _output = radio.dsp_input(&input)?;
    }
    for _ in 0..40 {
        if radio.dsp_blocks() == Some(blocks) {
            return Ok(());
        }
        let _output = radio.dsp_input(&[0; 144])?;
    }
    assert!(
        radio.dsp_blocks() == Some(blocks),
        "did not reach DSP block {blocks}"
    );
    Ok(())
}

fn feed_chunk_row(radio: &mut Radio, samples: &[i16], column: usize) -> Result<()> {
    let mut input = [0; 144];
    for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(samples) {
        let slot = row.get_mut(column).context("short DSP input row")?;
        *slot = u32::from(sample.cast_unsigned()) << 16;
    }
    let _output = radio.dsp_input(&input)?;
    Ok(())
}

fn assert_memory(radio: &Radio, name: &str, expected: &[(u32, usize, u64)]) -> Result<()> {
    for &(address, width, value) in expected {
        assert_eq!(
            radio.dsp_memory(address, width)?,
            value,
            "{name}: unexpected DSP memory at {address:#010x}/{width}"
        );
    }
    Ok(())
}

fn assert_live_mailboxes(radio: &Radio) -> Result<()> {
    assert_memory(
        radio,
        "live mailboxes",
        &[
            (WORKER_MAILBOX + 0x10, 4, u64::from(WORKER_SLOTS)),
            (WORKER_HEAD, 4, u64::from(WORKER_HEAD)),
            (WORKER_TAIL, 4, u64::from(WORKER_HEAD)),
            (WORKER_FREE, 4, u64::from(LIVE_WORKER_FREE_HEAD)),
            (WORKER_FREE + 4, 4, u64::from(WORKER_NODE)),
            (WORKER_WAIT, 4, u64::from(WORKER_WAITER)),
            (WORKER_WAIT + 4, 4, u64::from(WORKER_WAITER)),
            (WORKER_NODE, 4, u64::from(WORKER_FREE)),
            (WORKER_NODE + 4, 4, u64::from(WORKER_NODE_PREV)),
            (RECEIVER_MAILBOX + 0x10, 4, 20),
            (RECEIVER_HEAD, 4, u64::from(RECEIVER_HEAD)),
            (RECEIVER_TAIL, 4, u64::from(RECEIVER_HEAD)),
            (RECEIVER_WAIT, 4, u64::from(RECEIVER_WAITER)),
            (RECEIVER_WAIT + 4, 4, u64::from(RECEIVER_WAITER)),
            (WORKER_WAITER, 4, u64::from(WORKER_WAIT)),
            (WORKER_WAITER + 4, 4, u64::from(WORKER_WAIT)),
            (WORKER_WAITER + 8, 4, u64::from(WORKER_RECORD)),
            (RECEIVER_WAITER, 4, u64::from(RECEIVER_WAIT)),
            (RECEIVER_WAITER + 4, 4, u64::from(RECEIVER_WAIT)),
            (RECEIVER_WAITER + 8, 4, u64::from(RECEIVER_RECORD)),
        ],
    )
}

fn assert_live_task_state(radio: &Radio) -> Result<()> {
    assert_memory(
        radio,
        "live task state",
        &[
            (WORKER_RECORD + 16, 4, u64::from(WORKER_SAVED_FRAME)),
            (WORKER_RECORD + 20, 4, 2),
            (WORKER_RECORD + 24, 4, u64::from(WORKER_WAITER)),
            (RECEIVER_RECORD + 16, 4, u64::from(RECEIVER_SAVED_FRAME)),
            (RECEIVER_RECORD + 20, 4, 2),
            (RECEIVER_RECORD + 24, 4, u64::from(RECEIVER_WAITER)),
            (READY, 4, 1),
            (0x1183_a6e4, 4, u64::from(IDLE_RECORD)),
            (WORKER_SAVED_FRAME + 4, 4, u64::from(RESUME)),
            (WORKER_SAVED_FRAME + 48, 4, u64::from(RESUME)),
            (WORKER_SAVED_FRAME + 56, 4, u64::from(WORKER_FRAME_RETURN)),
            (WORKER_SAVED_FRAME + 68, 4, u64::from(WORKER_MESSAGE)),
        ],
    )
}

fn assert_live_callback_ddr(radio: &Radio) -> Result<()> {
    assert_memory(
        radio,
        "live callback DDR",
        &[
            (WORKER_CHANNEL_BASE, 4, 0x30c0),
            (WORKER_CHANNEL_BASE + 4, 2, 4),
        ],
    )
}

fn assert_live_ring_state(radio: &Radio) -> Result<()> {
    assert_memory(
        radio,
        "live ring state",
        &[
            (RING_BUILDER, 4, u64::from(MODE_TWO_BUILDER)),
            (RING_CURSOR, 4, 6),
        ],
    )?;
    assert_eq!(
        radio.dsp_memory(RING_NOTIFICATION, 1)?,
        0,
        "unexpected pending notification flag in the ring"
    );
    for offset in 1..16 {
        let address = checked_add(RING_NOTIFICATION, u32::try_from(offset)?)?;
        assert_eq!(
            radio.dsp_memory(address, 1)?,
            0,
            "unexpected notification payload byte at {address:#010x}"
        );
    }
    assert_eq!(
        radio.dsp_memory(ARM_MAILBOX, 1)? & 0x80,
        0,
        "ARM mailbox still busy after the live block"
    );
    Ok(())
}

// The DV builder at 0x80003e40 copies eight bytes from its L2 source
// to 0x80000d20 before writing the group 4, command 0xaa, length 1
// header. The ARM acknowledges the published packet and clears bit 7.
fn assert_live_dv_publication(radio: &Radio, replies: u32) -> Result<()> {
    let sequence = u8::try_from(replies & 0xff)?;
    let mut expected = [0_u8; 20];
    expected[0] = 0x04;
    expected[1] = 0xaa;
    expected[2] = sequence;
    expected[3] = 1;
    expected[4] = 0;
    for (offset, &byte) in expected.iter().enumerate() {
        let address = checked_add(ARM_MAILBOX, u32::try_from(offset)?)?;
        assert_eq!(
            radio.dsp_memory(address, 1)?,
            u64::from(byte),
            "unexpected DSP DV mailbox byte at {address:#010x}"
        );
    }
    assert_eq!(
        radio.telemetry().dsp_replies,
        replies.checked_add(1).context("DSP reply count overflow")?,
        "ARM did not acknowledge the DV notification"
    );
    assert_eq!(radio.telemetry().dsp_timeouts, 0, "DSP timed out");
    for offset in 0..8 {
        let offset = u32::try_from(offset)?;
        let copy = checked_add(DV_COPY_DEST, offset)?;
        let source = checked_add(DV_COPY_SOURCE, offset)?;
        assert_eq!(
            radio.dsp_memory(copy, 1)?,
            radio.dsp_memory(source, 1)?,
            "DSP DV copy byte {offset} does not match its L2 source"
        );
    }
    let mut row = [0_u8; 20];
    row[..4].copy_from_slice(&DV_BUILDER.to_le_bytes());
    assert_eq!(
        dsp_bytes(radio, RING + 5 * 20, 20)?,
        row,
        "missing DV builder ring row"
    );
    assert_memory(
        radio,
        "live DV publication",
        &[
            (RING_CURSOR, 4, 6),
            (RING_CURSOR + 4, 4, 6),
            (RING_CURSOR + 8, 4, 0),
        ],
    )
}

fn assert_live_worker_message(radio: &Radio) -> Result<()> {
    let message: [u8; 32] = [
        3, 0, 0, 0, 3, 0, 0, 0, 0xc0, 0x30, 0, 0, 0xf0, 0xff, 0x14, 0, 0xf6, 0xff, 4, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    for (offset, byte) in message.into_iter().enumerate() {
        let address = checked_add(WORKER_MESSAGE, u32::try_from(offset)?)?;
        assert_eq!(
            radio.dsp_memory(address, 1)?,
            u64::from(byte),
            "unexpected DSP worker message byte at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn live_worker_post_and_dstar_header_delivery() -> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let header = call.header_bytes()?;
    let samples = call.waveform(1200)?;
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.tap(PanelKey::Mode)?;
    radio.set_signal(144_000_000, 128)?;
    // Block 281 is the first live audio block where the guest posts to
    // the worker mailbox. Stop there and check the worker's return to
    // idle before continuing to the DV notification builder in block 282.
    let base = radio.dsp_blocks().context("missing DSP block count")?;
    feed_until(&mut radio, &samples, base, 281)?;
    assert_eq!(radio.dsp_blocks(), Some(281), "did not stop at block 281");
    // The receiver blocked, the worker ran on its saved frame and
    // returned to idle. Check both mailboxes, the ready mask, the
    // callback's DDR scratch data and the saved worker context.
    assert_live_mailboxes(&radio)?;
    assert_live_task_state(&radio)?;
    assert_live_callback_ddr(&radio)?;
    assert_live_ring_state(&radio)?;
    assert_live_worker_message(&radio)?;
    feed_until(&mut radio, &samples, base, 282)?;
    assert_eq!(radio.dsp_blocks(), Some(282), "did not stop at block 282");
    let replies = radio.telemetry().dsp_replies;
    feed_until(&mut radio, &samples, base, 283)?;
    assert_eq!(radio.dsp_blocks(), Some(283), "did not stop at block 283");
    // The receiver published the queued DV notification through the
    // real builder at 0x80003e40 and the ARM acknowledged it. Check the
    // delivered packet, the builder's eight-byte copy, the sequence,
    // the ack and the idle state.
    assert_live_dv_publication(&radio, replies)?;
    assert_live_mailboxes(&radio)?;
    assert_live_task_state(&radio)?;
    assert_live_callback_ddr(&radio)?;
    assert_live_ring_state(&radio)?;
    assert_live_worker_message(&radio)?;
    // Continue to the header capture and delivery to prove the decoded
    // header matches the intended callsign and suffix.
    feed_until(&mut radio, &samples, base, 555)?;
    assert_header_capture_at_555(&radio, Band::A, "live worker")?;
    feed_until(&mut radio, &samples, base, 557)?;
    let mut mailbox = [0_u8; 20];
    mailbox[0] = 0x04;
    mailbox[1] = 0xa4;
    mailbox[2] = 14;
    mailbox[3] = 1;
    assert_eq!(
        dsp_bytes(&radio, ARM_MAILBOX, 20)?,
        mailbox,
        "missing 0xa4 header delivery"
    );
    assert_eq!(
        dsp_bytes(&radio, 0x8000_0c10, 41)?,
        header,
        "decoded header buffer differs from the intended header"
    );
    assert_eq!(
        dsp_bytes(&radio, 0x1182_a108, 41)?,
        header,
        "decoded header source differs from the intended header"
    );
    assert_eq!(
        radio.telemetry().dsp_replies,
        15,
        "header delivery reply count"
    );
    assert_eq!(
        radio.telemetry().dsp_sent,
        32,
        "header delivery command count"
    );
    assert_eq!(radio.telemetry().dsp_timeouts, 0, "DSP timeout");
    check_irqs(&radio)?;
    Ok(())
}

fn assert_task4_checkpoint(radio: &Radio, name: &str, message: [u32; 4]) -> Result<()> {
    let copy = [
        radio.dsp_memory(TASK_MESSAGE_COPY, 4)?,
        radio.dsp_memory(TASK_MESSAGE_COPY + 4, 4)?,
        radio.dsp_memory(TASK_MESSAGE_COPY + 8, 4)?,
        radio.dsp_memory(TASK_MESSAGE_COPY + 12, 4)?,
    ];
    assert_eq!(
        copy,
        message.map(u64::from),
        "{name}: wrong task 4 message copy"
    );
    let queue = HEADS + 8 * TASK_PRIORITY;
    let free = TASK_POOL + TASK_NODE_SIZE;
    let tail_prev = TASK_POOL + 7 * TASK_NODE_SIZE;
    assert_memory(
        radio,
        name,
        &[
            (TASK_MAILBOX + 0x10, 4, u64::from(TASK_SLOTS)),
            (TASK_HEAD, 4, u64::from(TASK_HEAD)),
            (TASK_TAIL, 4, u64::from(TASK_HEAD)),
            (TASK_FREE, 4, u64::from(free)),
            (TASK_FREE + 4, 4, u64::from(TASK_NODE)),
            (free, 4, u64::from(free + TASK_NODE_SIZE)),
            (free + 4, 4, u64::from(TASK_FREE)),
            (TASK_NODE, 4, u64::from(TASK_FREE)),
            (TASK_NODE + 4, 4, u64::from(tail_prev)),
            (TASK_WAIT, 4, u64::from(TASK_WAIT)),
            (TASK_WAIT + 4, 4, u64::from(TASK_WAIT)),
            (TASK4_RECORD, 4, u64::from(queue)),
            (TASK4_RECORD + 4, 4, u64::from(queue)),
            (TASK4_RECORD + 8, 4, u64::from(TASK_PRIORITY)),
            (TASK4_RECORD + 12, 4, 1_u64 << TASK_PRIORITY),
            (TASK4_RECORD + 16, 4, u64::from(TASK_SAVED_FRAME)),
            (TASK4_RECORD + 20, 4, 1),
            (TASK4_RECORD + 24, 4, 0),
            (TASK4_RECORD + 64, 4, u64::from(queue)),
            (queue, 4, u64::from(TASK4_RECORD)),
            (queue + 4, 4, u64::from(TASK4_RECORD)),
            (ACTIVE, 4, u64::from(TASK4_RECORD)),
            (ACTIVE + 4, 4, u64::from(queue)),
            (READY, 4, 0x9),
            (TASK_SAVED_FRAME + 4, 4, u64::from(RESUME)),
            (TASK_SAVED_FRAME + 48, 4, u64::from(RESUME)),
            (TASK_SAVED_FRAME + 68, 4, u64::from(TASK_MESSAGE_COPY)),
        ],
    )
}

// Both bands post the same task 4 message shape with different source,
// group and output pointers. Stop at the first D-STAR loop dispatch after
// the task 4 receive and copy, before the handler runs.
#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn live_band_task4_post_matches_source_and_channel() -> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::new("N0CALL", "D75")?;
    let samples = call.waveform(1200)?;
    let header_end = call.header_waveform(1200)?.len();
    for (name, band_b, message) in [
        ("band A", false, TASK_MESSAGE_A),
        ("band B", true, TASK_MESSAGE_B),
    ] {
        let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
        let column = if band_b {
            radio.tap(PanelKey::Ab)?;
            radio.tap(PanelKey::Mode)?;
            radio.set_signal(430_000_000, 128)?;
            3
        } else {
            radio.tap(PanelKey::Mode)?;
            radio.set_signal(144_000_000, 128)?;
            0
        };
        let base = radio.dsp_blocks().context("missing DSP block count")?;
        let header = samples
            .get(..header_end)
            .context("short D-STAR header waveform")?;
        feed_until_row(&mut radio, header, base, 555, column)?;
        assert_eq!(
            radio.dsp_blocks(),
            Some(555),
            "{name}: did not stop at block 555"
        );
        let next = samples
            .get(header_end..header_end + 24)
            .context("short D-STAR slow data waveform")?;
        let result = {
            let _checkpoint = Checkpoint::arm(checkpoint::Point::BeforeDescramble);
            feed_chunk_row(&mut radio, next, column)
        };
        let error = result
            .err()
            .context("task 4 handler did not reach the checkpoint")?;
        assert!(
            error.downcast_ref::<checkpoint::Stop>()
                == Some(&checkpoint::Stop::new(
                    checkpoint::Point::BeforeDescramble,
                    checkpoint::Payload::None,
                )),
            "{name}: unexpected task 4 handler failure: {error:#}"
        );
        assert_task4_checkpoint(&radio, name, message)?;
    }
    Ok(())
}

fn dstar_header_radio(samples: &[i16], band: Band, name: &str) -> Result<Radio> {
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
    Ok(radio)
}

fn assert_header_reference(
    radio: &Radio,
    band: Band,
    reference: &HeaderReference,
    name: &str,
) -> Result<()> {
    let pre_xor = dsp_bytes(radio, band.capture(), HEADER_BITS)?;
    assert!(
        pre_xor.as_slice() == reference.symbols.as_slice(),
        "{name} {}: pre-XOR capture differs from encoder reference",
        band.name()
    );
    let stored_offsets = read_u16s(radio, OFFSETS_ADDRESS, HEADER_BITS)?;
    assert!(
        stored_offsets == reference.offsets,
        "{name} {}: firmware interleave offsets differ from encoder inverse",
        band.name()
    );
    let stored_mask = dsp_bytes(radio, MASK_ADDRESS, MASK_BYTES)?;
    let reversed = reverse_mask_chunks(&stored_mask);
    assert!(
        reversed.get(..HEADER_BITS) == Some(reference.mask.as_slice()),
        "{name} {}: firmware whitening mask differs from encoder mask",
        band.name()
    );
    Ok(())
}

fn assert_scatter_buffers(
    radio: &Radio,
    band: Band,
    reference: &HeaderReference,
    name: &str,
) -> Result<()> {
    let post_xor = dsp_bytes(radio, band.post_xor(), HEADER_BITS)?;
    assert!(
        post_xor.as_slice() == reference.interleaved.as_slice(),
        "{name} {}: post-XOR buffer differs from encoder interleave",
        band.name()
    );
    let post_scatter = dsp_bytes(radio, band.capture(), HEADER_BITS)?;
    assert!(
        post_scatter.as_slice() == reference.coded.as_slice(),
        "{name} {}: post-scatter buffer differs from encoder FEC",
        band.name()
    );
    let other = band.other();
    assert!(
        dsp_bytes(radio, other.capture(), HEADER_BITS)?
            .iter()
            .all(|&bit| bit == 0)
            && dsp_bytes(radio, other.post_xor(), HEADER_BITS)?
                .iter()
                .all(|&bit| bit == 0),
        "{name} {}: other band buffers changed",
        band.name()
    );
    Ok(())
}

fn assert_block_556_state(radio: &Radio, band: Band, name: &str) -> Result<()> {
    assert!(
        radio.dsp_blocks() == Some(555),
        "{name} {}: block 556 advanced the DSP block",
        band.name()
    );
    assert!(
        radio.telemetry().dsp_timeouts == 0,
        "{name} {}: DSP timeout after block 556",
        band.name()
    );
    assert!(
        radio.screen()?.state == View::Home,
        "{name} {}: left Home after block 556",
        band.name()
    );
    assert_header_empty(radio)?;
    assert_header_empty_b(radio)?;
    check_irqs(radio)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_header_xor_and_scatter_match_encoder_after_block_556()
-> Result<(), Box<dyn std::error::Error>> {
    let call = DirectCall::with_text("N0CALL", "D75", "Hello from the lab!")?;
    let valid = call.waveform(1200)?;
    let invalid = call.invalid_pfcs_waveform(1200)?;
    let valid_reference = call.header_reference()?;
    let invalid_reference = call.invalid_pfcs_header_reference()?;
    assert!(
        valid_reference.symbols != invalid_reference.symbols,
        "valid and damaged PFCS headers encode identically"
    );
    for (name, samples, reference) in [
        ("valid", &valid, &valid_reference),
        ("invalid PFCS", &invalid, &invalid_reference),
    ] {
        for band in [Band::A, Band::B] {
            let next = samples
                .get(HEADER_CAPTURE_SAMPLES..HEADER_CAPTURE_SAMPLES + 24)
                .context("short block 556")?;
            let mut radio = dstar_header_radio(samples, band, name)?;
            assert_header_reference(&radio, band, reference, name)?;
            let result = {
                let _checkpoint = Checkpoint::arm(checkpoint::Point::AfterScatter);
                feed_chunk_row(&mut radio, next, band.column())
            };
            let error = result
                .err()
                .context("block 556 did not reach the after-scatter checkpoint")?;
            assert!(
                error.downcast_ref::<checkpoint::Stop>()
                    == Some(&checkpoint::Stop::new(
                        checkpoint::Point::AfterScatter,
                        checkpoint::Payload::None,
                    )),
                "{name} {}: unexpected block 556 checkpoint failure: {error:#}",
                band.name()
            );
            assert_scatter_buffers(&radio, band, reference, name)?;
            assert_block_556_state(&radio, band, name)?;
        }
    }
    Ok(())
}
