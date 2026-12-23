// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Replay one private DSP publication or deliver the interrupt-driven
//! response in disposable ARM guests. Never attach a persistent profile.

mod bridge;
mod fm;
mod live;

use std::{env, path::PathBuf};

use anyhow::{Context as _, Result};

use crate::machine::{current, num, watch};
use crate::peer::{
    INFO, RESULT, RX, STARTUP_PACKET, STATE, deliver, finish_exchange, notify, prepare,
};
use crate::{DspMode, DspStartupStatus, Images, Radio, startup};

const MIRROR: u64 = 0xc0c4_e3ee;

fn stock() -> Result<Images> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Images::load(&dir, boot.as_deref())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn guest_startup_survives_runtime_traffic_and_rewind() -> Result<(), Box<dyn std::error::Error>> {
    for mode in [DspMode::Firmware, DspMode::Reply, DspMode::Timeout] {
        let mut radio = Radio::with_dsp(stock()?, mode)?;
        let expected = match mode {
            DspMode::Firmware => Some((0x01, 127)),
            DspMode::Reply => Some((0x80, 0)),
            DspMode::Timeout => None,
        }
        .map(|(ambe_status, event_result)| DspStartupStatus {
            mode,
            packet_status: 0,
            ambe_status,
            prompt_status: 0,
            event_result,
        });
        assert_eq!(radio.dsp_startup_status(), expected);
        let checkpoint = radio.snapshot()?;
        if mode == DspMode::Reply {
            radio.dsp_status_value(1)?;
        }
        radio.advance(8)?;
        assert_eq!(radio.dsp_startup_status(), expected);
        radio.rewind(&checkpoint)?;
        assert_eq!(radio.dsp_startup_status(), expected);
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn publication_and_resource_status() -> Result<(), Box<dyn std::error::Error>> {
    let images = stock()?;
    let settings = startup::defaults(&images)?;
    let (published, ambe) = crate::dsp::startup_reply(&images)?;
    assert_eq!(published, STARTUP_PACKET);
    assert_eq!(ambe, 1);

    // With input 0 and fresh settings, recording 1 allocates page E3
    // at 0x600C2900. Only the directory tag and byte EE change.
    let mut recorded = settings.clone();
    recorded
        .get_mut(0x20052..0x20054)
        .context("page tag")?
        .copy_from_slice(&[0x3f, 0xe3]);
    *recorded.get_mut(0x229ee).context("status byte")? = 1;
    let mut failed = published;
    failed[4] = 1;
    // Vary bit 7, bit 0 and the packet status independently. Finally
    // restart from the recorded page with the same and a clear status.
    for (before, packet, info, result, writes) in [
        (&settings, published, ambe, 127, true),
        (&settings, published, 0x80, 0, false),
        (&settings, published, 0x81, 0, true),
        (&settings, published, 0, 127, false),
        (&settings, failed, 0x80, 127, false),
        (&recorded, published, ambe, 127, false),
        (&recorded, published, 0x80, 0, false),
    ] {
        let (mut cpu, _guard) = startup::waiting_for_dsp(&images, before.clone())?;
        let hooks = notify(&mut cpu, packet, info, result)?;
        let devices = &cpu.get_data().devices;
        assert_eq!(devices.ticks, 0);
        assert_eq!(devices.peer.samples, 0);
        assert_eq!(devices.peer.startup, Some([packet[4], info, 0]));
        assert_eq!(devices.peer.event_result, None, "event 9 before sampling");
        assert_eq!(devices.irq_counts.get(&30), Some(&1));
        let nor = &cpu.get_data().nor;
        let expected = if writes { &recorded } else { before };
        assert_eq!(
            num(&cpu, MIRROR, 1)?,
            u32::from(*expected.get(0x229ee).context("status byte")?)
        );
        assert!(!nor.is_pending(), "partial settings write");
        assert_eq!(
            (nor.bus_writes, nor.transactions),
            if writes { (141, 3) } else { (0, 0) }
        );
        assert!(
            &nor.data == expected,
            "unexpected NOR change with {info:#x}"
        );
        let activity = nor.activity();
        finish_exchange(&mut cpu, hooks)?;
        assert_eq!(cpu.get_data().devices.peer.event_result, Some(result));
        assert!(
            cpu.get_data().nor.activity() == activity,
            "unexpected write during sampling"
        );
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn voice_errors_stop_before_timeout_cancellation() -> Result<(), Box<dyn std::error::Error>> {
    let images = stock()?;
    let settings = startup::defaults(&images)?;
    let (packet, _) = crate::dsp::startup_reply(&images)?;
    for status in [1, 2] {
        let (mut cpu, _guard) = startup::waiting_for_dsp(&images, settings.clone())?;
        let _hooks = prepare(&mut cpu, 127)?;
        // Verify the Thumb branch to itself and stop on the second
        // visit, well before the guest instruction budget expires.
        let spin = 0xc00d_58b0;
        assert_eq!(num(&cpu, spin, 2)?, 0xe7fe);
        let mut seen = false;
        let _ = watch(&mut cpu, spin, move |_| {
            anyhow::ensure!(!seen, "voice error loop");
            seen = true;
            Ok(())
        })?;
        cpu.mem_write(INFO + 12, &[0x80, status])?;
        cpu.mem_write(RX, &packet)?;
        let error = deliver(&mut cpu, 30)
            .err()
            .context("unexpected return from voice error")?;
        assert_eq!(error.root_cause().to_string(), "voice error loop");
        assert_eq!(current(&cpu)?, 15);
        assert_eq!(num(&cpu, STATE, 2)?, 1);
        assert_eq!(num(&cpu, RESULT, 1)?, 127);
        let peer = &cpu.get_data().devices.peer;
        assert!(
            !peer.cancelled && peer.event_result.is_none(),
            "unexpected DSP progress"
        );
        assert_eq!(cpu.get_data().nor.bus_writes, 0);
    }
    Ok(())
}
