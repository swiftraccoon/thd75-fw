// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Sustained dual-active digest. Both receivers stay open on independent
//! tones while the guest advances a fixed number of blocks. The digest
//! covers every serial TX word; no wall-clock threshold is asserted.

use std::time::Instant;

use anyhow::{Context as _, Result};

use super::{energy, sample, stock, tone_energy};
use crate::{DspMode, Radio, dsp};

const WARMUP: u32 = 80;
const BLOCKS: u32 = 2000;
const LONG_BLOCKS: u32 = 20_000;
// SHA-256 over every serial TX word from the measured blocks. This
// catches a change to either band's audio or to the interleaved lanes.
const EXPECTED_DIGEST: &str = "b546e261394557214ad2e2a6f3b1304df43ce15934cee43b2c3eb77a977c7a85";
const EXPECTED_LONG_DIGEST: &str =
    "22c6fa23f7d26d547ec55613b979346b7352338f96dd8df6e1d53c9befbc0f4c";

fn run_dual_active(blocks: u32, expected_digest: &str) -> Result<()> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    radio.set_signal(430_000_000, 155)?;
    radio.advance(12)?;
    assert_eq!(
        radio.signal_levels()?,
        [128, 155],
        "both carriers are not present"
    );
    assert_eq!(
        radio.squelch_open()?,
        [true, true],
        "both bands did not open"
    );
    let rate = f64::from(dsp::Block::PCM_RATE);
    let mut inputs = Vec::with_capacity((WARMUP + blocks) as usize);
    for block in 0..WARMUP + blocks {
        let mut input = [0; 144];
        for (row, i) in input.as_chunks_mut::<6>().0.iter_mut().zip(0..24) {
            let t = f64::from(block * 24 + i) / rate;
            row[0] = sample(t, 700.0, false);
            row[3] = sample(t, 1100.0, false);
        }
        inputs.push(input);
    }
    let (warmup, measured) = inputs
        .split_at_checked(WARMUP as usize)
        .context("short input schedule")?;
    for input in warmup {
        let _ = radio.dsp_input(input)?;
    }
    let before = radio.telemetry();
    let mut outputs = Vec::with_capacity(measured.len());
    let start = Instant::now();
    for input in measured {
        outputs.push(radio.dsp_input(input)?);
    }
    let elapsed = start.elapsed();
    let after = radio.telemetry();
    assert_eq!(after.dsp_timeouts, 0, "DSP timed out");
    assert_eq!(
        after.ticks,
        before.ticks + blocks / 20,
        "unexpected guest tick count"
    );
    assert_eq!(
        radio.signal_levels()?,
        [128, 155],
        "a carrier was lost during the run"
    );
    assert_eq!(
        radio.squelch_open()?,
        [true, true],
        "a band closed during the run"
    );
    let mut digest = dsp::BlockDigest::default();
    let mut samples = Vec::with_capacity(measured.len() * 24);
    for output in &outputs {
        digest.update_tx(output);
        samples.extend(dsp::serial_pcm(output));
    }
    let total = energy(&samples);
    let band_a = tone_energy(&samples, 700.0) / total;
    let band_b = tone_energy(&samples, 1100.0) / total;
    assert!(
        band_a > 0.2 && band_b > 0.2,
        "unbalanced dual-band mix {band_a} {band_b}"
    );
    let digest = digest.finish();
    assert_eq!(digest, expected_digest, "unexpected dual-active audio");
    let guest = f64::from(blocks) * 24.0 / rate;
    let wall = elapsed.as_secs_f64();
    let throughput = guest / wall;
    let per_block = wall * 1e6 / f64::from(blocks);
    println!(
        "dual_active blocks={blocks} guest_s={guest:.3} wall_s={wall:.3} \
         guest_per_wall={throughput:.2} us_per_block={per_block:.1} \
         digest={digest} ticks={} timeouts={}",
        after.ticks, after.dsp_timeouts
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn sustained_dual_active_native_dsp_digest() -> Result<(), Box<dyn std::error::Error>> {
    Ok(run_dual_active(BLOCKS, EXPECTED_DIGEST)?)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn sustained_dual_active_native_dsp_long_digest() -> Result<(), Box<dyn std::error::Error>> {
    Ok(run_dual_active(LONG_BLOCKS, EXPECTED_LONG_DIGEST)?)
}
