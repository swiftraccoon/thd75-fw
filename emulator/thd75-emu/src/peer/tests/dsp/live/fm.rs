// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::{check_irqs, nonzero, pulse, stock};
use crate::{DspMode, Radio};
use anyhow::Result;

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_fm_reload_then_both_receivers() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_fm_mode(true)?;
    radio.advance(5)?;
    assert!(radio.fm_mode()?);
    check_irqs(&radio);

    radio.reload()?;
    assert!(radio.fm_mode()?);
    assert_eq!(radio.dsp_blocks(), Some(0));
    let startup = radio.telemetry();
    assert_eq!((startup.dsp_sent, startup.dsp_replies), (14, 3));
    radio.advance(5)?;
    assert_eq!(radio.dsp_blocks(), Some(100));
    assert_eq!(radio.telemetry().dsp_replies, 8);
    check_irqs(&radio);

    // Leaving FM after a cold start makes band B consume both pending
    // filter configuration bits when band A first acquires a carrier.
    radio.set_fm_mode(false)?;
    radio.advance(5)?;
    assert!(!radio.fm_mode()?);
    radio.set_signal(144_000_000, 128)?;
    radio.set_signal(430_000_000, 128)?;
    assert_eq!(radio.squelch_open()?, [true, true]);
    assert_eq!(radio.meter_samples()?, [128, 128]);
    assert_eq!(nonzero(&pulse(&mut radio, 0x2000_0000, 0x1000_0000)?), 559);
    Ok(())
}

// A short visit to FM Radio misses both delayed callbacks. Observe
// the actual mailbox after IRQ 30, including the sequence and padding.
#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_broadcast_status_reaches_the_arm_on_both_edges()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_fm_mode(true)?;
    let mut count = radio.telemetry().dsp_replies;
    let mut events = Vec::new();
    for _ in 0..3200 {
        let _out = radio.dsp_input(&[0; 144])?;
        let replies = radio.telemetry().dsp_replies;
        if replies != count {
            assert_eq!(replies, count + 1);
            let mut packet = [0; 20];
            radio.cpu.mem_read(crate::peer::RX, &mut packet)?;
            if packet[0] == 1 {
                assert_eq!(packet[2], count.to_le_bytes()[0]);
                assert_eq!(packet[3], 1);
                assert_eq!(packet[5..], [0; 15]);
                events.push((radio.dsp_blocks(), packet[1], packet[2], packet[4]));
            }
            count = replies;
        }
    }
    assert_eq!(
        events,
        [
            (Some(1886), 0x90, 8, 1),
            (Some(1887), 0x92, 9, 1),
            (Some(1986), 0x90, 10, 0),
            (Some(2487), 0x92, 11, 0),
        ]
    );
    assert!(radio.fm_mode()?);
    radio.set_fm_mode(false)?;
    radio.advance(120)?;
    assert!(!radio.fm_mode()?);
    check_irqs(&radio);
    Ok(())
}
