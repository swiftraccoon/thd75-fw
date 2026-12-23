// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Microphone serial path checks.

use std::f64::consts::TAU;

use super::{check_irqs, stock};
use crate::machine::num;
use crate::{DspMode, PttState, Radio, Snapshot, devices, dsp, input};
use anyhow::{Context as _, Result, ensure};

const PTT_BIT: u32 = 1 << 7;
const BLOCKS_PER_TICK: u32 = 20;

fn tone_input(column: usize, block: u32, hz: u32) -> Result<[u32; 144]> {
    let mut input = [0; 144];
    for (row, chunk) in input.as_chunks_mut::<6>().0.iter_mut().enumerate() {
        let n = block * 24 + u32::try_from(row)?;
        let phase = TAU * f64::from(hz) * f64::from(n) / f64::from(dsp::Block::PCM_RATE);
        #[expect(clippy::cast_possible_truncation, reason = "fits in PCM16")]
        let sample = (8000.0 * phase.sin()).round() as i16;
        let slot = chunk.get_mut(column).context("microphone column")?;
        *slot = u32::from(sample.cast_unsigned()) << 16;
    }
    Ok(input)
}

fn run(radio: &mut Radio, column: usize, hz: Option<u32>) -> Result<Vec<[u32; 96]>> {
    let mut outputs = Vec::new();
    for block in 0..360 {
        let input = match hz {
            Some(hz) => tone_input(column, block, hz)?,
            None => [0; 144],
        };
        outputs.push(radio.dsp_input(&input)?);
    }
    Ok(outputs)
}

fn lane_activity(tone: &[[u32; 96]], silence: &[[u32; 96]]) -> ([u32; 4], [u32; 4]) {
    let mut diff = [0_u32; 4];
    let mut nonzero = [0_u32; 4];
    for (tone, silence) in tone
        .iter()
        .skip(80)
        .take(280)
        .zip(silence.iter().skip(80).take(280))
    {
        for (row_tone, row_silence) in tone
            .as_chunks::<4>()
            .0
            .iter()
            .zip(silence.as_chunks::<4>().0)
        {
            for ((&t, &s), (d, n)) in row_tone
                .iter()
                .zip(row_silence)
                .zip(diff.iter_mut().zip(&mut nonzero))
            {
                if t != s {
                    *d += 1;
                }
                if t != 0 {
                    *n += 1;
                }
            }
        }
    }
    (diff, nonzero)
}

fn ptt_state(radio: &Radio) -> Result<(u32, u32, u32, u32)> {
    let pins = num(&radio.cpu, devices::GPIO_IN, 4)?;
    let latch = num(&radio.cpu, input::SHARED_LATCH, 4)?;
    let edges = &radio.cpu.get_data().devices.bank0;
    Ok((
        pins & PTT_BIT,
        latch,
        edges.rising & PTT_BIT,
        edges.falling & PTT_BIT,
    ))
}

fn irq_count(radio: &Radio, irq: u32) -> u32 {
    radio
        .cpu
        .get_data()
        .devices
        .irq_counts
        .get(&irq)
        .copied()
        .unwrap_or_default()
}

fn advance_capturing(radio: &mut Radio, blocks: u32, packets: &mut Vec<[u8; 6]>) -> Result<()> {
    let mut replies = radio.telemetry().dsp_replies;
    for _ in 0..blocks {
        let _output = radio.dsp_input(&[0; 144])?;
        let now = radio.telemetry().dsp_replies;
        if now != replies {
            ensure!(now == replies + 1, "multiple DSP replies in one block");
            let mut packet = [0; 20];
            radio.cpu.mem_read(crate::peer::RX, &mut packet)?;
            let header: [u8; 6] = packet.get(..6).context("short DSP reply")?.try_into()?;
            packets.push(header);
            replies = now;
        }
    }
    Ok(())
}

fn speaker_tone(radio: &mut Radio, saved: &Snapshot, label: &str) -> Result<Vec<[u32; 96]>> {
    radio.rewind(saved)?;
    let silence = run(radio, 0, None)?;
    radio.rewind(saved)?;
    let tone = run(radio, 0, Some(700))?;
    let (diff, nonzero) = lane_activity(&tone, &silence);
    let [speaker, other @ ..] = diff;
    let [speaker_nonzero, other_nonzero @ ..] = nonzero;
    assert!(
        speaker > 0 && speaker_nonzero > 0,
        "{label} column 0 did not route speaker audio"
    );
    assert_eq!(other, [0; 3], "{label} column 0 changed other lanes");
    assert_eq!(
        other_nonzero, [0; 3],
        "{label} column 0 leaked nonzero samples into other lanes"
    );
    radio.rewind(saved)?;
    Ok(tone)
}

fn silent_tone(radio: &mut Radio, saved: &Snapshot, label: &str) -> Result<()> {
    radio.rewind(saved)?;
    let silence = run(radio, 0, None)?;
    radio.rewind(saved)?;
    let tone = run(radio, 0, Some(700))?;
    let (diff, nonzero) = lane_activity(&tone, &silence);
    assert_eq!(diff, [0; 4], "{label} changed output");
    assert_eq!(nonzero, [0; 4], "{label} was not silent");
    radio.rewind(saved)?;
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_microphone_columns_are_silent_while_keyed_and_rx_routes_on_column_zero()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    radio.advance(4)?;
    let unkeyed = radio.snapshot()?;
    radio.set_ptt(PttState::Down)?;
    radio.advance(4)?;
    let keyed = radio.snapshot()?;

    radio.rewind(&keyed)?;
    let keyed_silence = run(&mut radio, 0, None)?;
    assert!(
        keyed_silence.iter().flatten().all(|&sample| sample == 0),
        "keyed silence was not silent"
    );
    radio.rewind(&unkeyed)?;
    let unkeyed_silence = run(&mut radio, 0, None)?;
    assert!(
        unkeyed_silence.iter().flatten().all(|&sample| sample == 0),
        "unkeyed silence was not silent"
    );

    for column in 0..6 {
        radio.rewind(&keyed)?;
        let keyed_tone = run(&mut radio, column, Some(700))?;
        for (block, (tone, silence)) in keyed_tone
            .iter()
            .skip(80)
            .take(280)
            .zip(keyed_silence.iter().skip(80).take(280))
            .enumerate()
        {
            assert_eq!(
                tone,
                silence,
                "keyed column {column} block {} differed from silence",
                block + 80
            );
        }

        radio.rewind(&unkeyed)?;
        let unkeyed_tone = run(&mut radio, column, Some(700))?;
        let (lane_diff, lane_nonzero) = lane_activity(&unkeyed_tone, &unkeyed_silence);
        if column == 0 {
            let [speaker, other @ ..] = lane_diff;
            let [speaker_nonzero, other_nonzero @ ..] = lane_nonzero;
            assert!(
                speaker > 0 && speaker_nonzero > 0,
                "unkeyed column 0 did not route speaker audio"
            );
            assert_eq!(other, [0; 3], "unkeyed column 0 changed other lanes");
            assert_eq!(
                other_nonzero, [0; 3],
                "unkeyed column 0 leaked nonzero samples into other lanes"
            );
        } else {
            assert_eq!(lane_diff, [0; 4], "unkeyed column {column} changed output");
            assert_eq!(
                lane_nonzero, [0; 4],
                "unkeyed column {column} leaked nonzero samples"
            );
        }
    }
    check_irqs(&radio);
    Ok(())
}

fn check_keyed(radio: &Radio, cycle: usize, latch: u32) -> Result<()> {
    assert_eq!(
        radio.squelch_open()?,
        [true, false],
        "keyed squelch (cycle {cycle})"
    );
    assert_eq!(
        radio.meter_samples()?,
        [128, 0],
        "keyed meter (cycle {cycle})"
    );
    assert_eq!(
        ptt_state(radio)?,
        (0, latch, PTT_BIT, 0),
        "keyed GPIO (cycle {cycle})"
    );
    Ok(())
}

// A long keyed hold reopens the guest squelch and reports channel 2, but
// the DSP keeps receive audio inhibited until PTT is released. That
// release must restore the same column-0 speaker path as an unkeyed radio.
#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_long_ptt_release_restores_receive_audio() -> Result<(), Box<dyn std::error::Error>>
{
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    let closed = radio.snapshot()?;
    silent_tone(&mut radio, &closed, "closed control")?;
    assert_eq!(
        radio.squelch_open()?,
        [false, false],
        "closed control squelch"
    );
    check_irqs(&radio);

    radio.set_signal(144_000_000, 128)?;
    radio.advance(4)?;
    let (_, latch, _, _) = ptt_state(&radio)?;
    assert_eq!(latch & 0xff, 0, "unkeyed low latch");
    assert_eq!(radio.squelch_open()?, [true, false], "unkeyed squelch");
    assert_eq!(radio.meter_samples()?, [128, 0], "unkeyed meter");
    assert_eq!(
        ptt_state(&radio)?,
        (PTT_BIT, latch, 0, PTT_BIT),
        "unkeyed GPIO"
    );
    let unkeyed = radio.snapshot()?;
    let unkeyed_tone = speaker_tone(&mut radio, &unkeyed, "unkeyed")?;
    check_irqs(&radio);

    let mut keyed_replies = Vec::new();
    let mut ptt_irqs = irq_count(&radio, input::SHARED_IRQ);
    for cycle in 0..2 {
        radio.set_ptt(PttState::Down)?;
        assert_eq!(
            ptt_state(&radio)?,
            (0, latch, 0, 0),
            "press did not latch GPIO and consume falling edge (cycle {cycle})"
        );
        ptt_irqs += 1;
        assert_eq!(
            irq_count(&radio, input::SHARED_IRQ),
            ptt_irqs,
            "press IRQ count (cycle {cycle})"
        );

        if cycle == 0 {
            advance_capturing(&mut radio, 106 * BLOCKS_PER_TICK, &mut keyed_replies)?;
            let late = radio.snapshot()?;
            check_keyed(&radio, cycle, latch)?;
            assert!(
                keyed_replies
                    .iter()
                    .any(|&[group, command, _, length, first, second]| {
                        group == 0 && command == 0x92 && length == 2 && first == 2 && second == 0
                    }),
                "missing channel 2 status while keyed"
            );
            silent_tone(&mut radio, &late, "late keyed audio")?;
            radio.advance(14)?;
        } else {
            radio.advance(120)?;
        }

        check_keyed(&radio, cycle, latch)?;
        check_irqs(&radio);
        let keyed_reply_count = radio.telemetry().dsp_replies;

        radio.set_ptt(PttState::Up)?;
        assert_eq!(
            ptt_state(&radio)?,
            (PTT_BIT, latch, 0, 0),
            "release did not latch GPIO and consume rising edge (cycle {cycle})"
        );
        ptt_irqs += 1;
        assert_eq!(
            irq_count(&radio, input::SHARED_IRQ),
            ptt_irqs,
            "release IRQ count (cycle {cycle})"
        );
        radio.advance(120)?;
        assert_eq!(
            radio.squelch_open()?,
            [true, false],
            "released squelch (cycle {cycle})"
        );
        assert_eq!(
            radio.meter_samples()?,
            [128, 0],
            "released meter (cycle {cycle})"
        );
        assert_eq!(
            ptt_state(&radio)?,
            (PTT_BIT, latch, 0, PTT_BIT),
            "released GPIO (cycle {cycle})"
        );
        assert_eq!(
            radio.telemetry().dsp_replies,
            keyed_reply_count + 1,
            "release reply count (cycle {cycle})"
        );
        check_irqs(&radio);

        let released = radio.snapshot()?;
        let released_tone = speaker_tone(&mut radio, &released, "released")?;
        assert_eq!(
            released_tone, unkeyed_tone,
            "released audio differed from unkeyed (cycle {cycle})"
        );
    }
    Ok(())
}
