// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 task 4 PFCS compare branch regression.

use super::{dstar_header_radio, feed_chunk_row};
use crate::dsp::reset::engine::dstar::checkpoint::{self, Checkpoint};
use crate::reception::DirectCall;
use crate::reception::native::{Band, HEADER_BITS, HEADER_CAPTURE_SAMPLES, dsp_bytes};
use anyhow::{Context as _, Result, ensure};

const DECODED_OFFSET: u32 = 0x298;
const DECODED_BITS: usize = 330;

// CRC-16/X-25 (reflected CCITT, init and xorout 0xFFFF) over the 39
// header bytes. This is an independent MSB-first reference using the
// 0x1021 polynomial with reflected input and output. The known check
// value for "123456789" is 0x906E.
fn pfcs_reference(data: &[u8]) -> u16 {
    let mut crc = 0xFFFF_u16;
    for &byte in data {
        crc ^= u16::from(byte.reverse_bits()) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc.reverse_bits() ^ 0xFFFF
}

fn assert_pfcs_branch(
    header: &[u8; 41],
    samples: &[i16],
    valid: bool,
    band: Band,
    label: &str,
) -> Result<()> {
    let fields = header.get(..39).context("short D-STAR header fields")?;
    let computed = pfcs_reference(fields);
    let [low, high] = computed.to_le_bytes();
    let stored_bytes = header
        .get(39..41)
        .and_then(|bytes| bytes.first_chunk::<2>())
        .copied()
        .context("short D-STAR PFCS")?;
    let stored = u16::from_be_bytes(stored_bytes);
    let computed_reg = computed.swap_bytes();
    if valid {
        ensure!(
            stored_bytes == [low, high],
            "{label} {}: valid header PFCS is not little-endian",
            band.name()
        );
        ensure!(
            stored == computed_reg,
            "{label} {}: valid stored PFCS does not match computed PFCS",
            band.name()
        );
    } else {
        ensure!(
            stored_bytes == [low ^ 1, high],
            "{label} {}: damaged PFCS did not flip the stored low byte bit 0",
            band.name()
        );
        ensure!(
            stored == computed_reg ^ 0x0100,
            "{label} {}: damaged stored PFCS has the wrong register byte order",
            band.name()
        );
    }
    let next = samples
        .get(HEADER_CAPTURE_SAMPLES..HEADER_CAPTURE_SAMPLES + 24)
        .context("short block 556")?;
    let mut radio = dstar_header_radio(samples, band, label)?;
    let result = {
        let _checkpoint = Checkpoint::arm(checkpoint::Point::BeforePfcsBranch);
        feed_chunk_row(&mut radio, next, band.column())
    };
    let error = result
        .err()
        .context("block 556 did not reach the PFCS branch checkpoint")?;
    let stop = error
        .downcast_ref::<checkpoint::Stop>()
        .context("unexpected PFCS branch error")?;
    ensure!(
        stop.point == checkpoint::Point::BeforePfcsBranch,
        "{label} {}: unexpected checkpoint point {:?}",
        band.name(),
        stop.point
    );
    let branch = stop
        .pfcs_branch()
        .context("missing PFCS branch register payload")?;
    ensure!(
        branch.a0 == u32::from(valid)
            && branch.a3 == u32::from(stored)
            && branch.a4 == u32::from(computed_reg),
        "{label} {}: unexpected PFCS compare registers {branch:?}",
        band.name()
    );
    let decoded = dsp_bytes(&radio, band.capture() + DECODED_OFFSET, DECODED_BITS)?;
    let mut expected_bits = Vec::with_capacity(DECODED_BITS);
    for &byte in header {
        for shift in 0..8 {
            expected_bits.push((byte >> shift) & 1);
        }
    }
    expected_bits.extend([0, 0]);
    ensure!(
        decoded == expected_bits,
        "{label} {}: decoded header bits differ from encoder",
        band.name()
    );
    let other = band.other();
    ensure!(
        dsp_bytes(&radio, other.capture(), HEADER_BITS)?
            .iter()
            .all(|&bit| bit == 0)
            && dsp_bytes(&radio, other.post_xor(), HEADER_BITS)?
                .iter()
                .all(|&bit| bit == 0)
            && dsp_bytes(&radio, other.capture() + DECODED_OFFSET, DECODED_BITS)?
                .iter()
                .all(|&bit| bit == 0),
        "{label} {}: other band buffers changed",
        band.name()
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn native_dstar_task4_pfcs_branch_matches_header_and_checksum()
-> Result<(), Box<dyn std::error::Error>> {
    if pfcs_reference(b"123456789") != 0x906e {
        return Err(anyhow::anyhow!(
            "independent PFCS reference failed the CRC-16/X-25 check vector"
        )
        .into());
    }
    for (source, suffix) in [("N0CALL", "D75"), ("W1AW", ""), ("AB", "9")] {
        let call = DirectCall::with_text(source, suffix, "Hello from the lab!")?;
        let header = call.header_bytes()?;
        let invalid_header = call.invalid_pfcs_header_bytes()?;
        let padded = format!("{source:<8}{suffix:<4}");
        if header.get(27..39) != Some(padded.as_bytes()) {
            return Err(anyhow::anyhow!(
                "{source}/{suffix}: header does not contain the padded callsign"
            )
            .into());
        }
        let computed = pfcs_reference(header.get(..39).context("short header fields")?);
        let [low, high] = computed.to_le_bytes();
        if source == "N0CALL"
            && suffix == "D75"
            && !(computed == 0xb027 && header.get(39..41) == Some(&[0x27, 0xb0][..]))
        {
            return Err(anyhow::anyhow!("N0CALL/D75: unexpected known PFCS vector").into());
        }
        if header.get(39..41) != Some(&[low, high][..]) {
            return Err(
                anyhow::anyhow!("{source}/{suffix}: valid PFCS is not little-endian").into(),
            );
        }
        if invalid_header.get(..39) != header.get(..39)
            || invalid_header.get(39..41) != Some(&[low ^ 1, high][..])
        {
            return Err(anyhow::anyhow!(
                "{source}/{suffix}: invalid PFCS fixture changed the wrong bytes"
            )
            .into());
        }
        let valid_wave = call.waveform(1200)?;
        let invalid_wave = call.invalid_pfcs_waveform(1200)?;
        if valid_wave == invalid_wave {
            return Err(anyhow::anyhow!(
                "{source}/{suffix}: valid and invalid PFCS waveforms match"
            )
            .into());
        }
        for (variant, samples, header, valid) in [
            ("valid", &valid_wave, &header, true),
            ("invalid PFCS", &invalid_wave, &invalid_header, false),
        ] {
            let label = format!("{source}/{suffix} {variant}");
            for band in [Band::A, Band::B] {
                assert_pfcs_branch(header, samples, valid, band, &label)?;
            }
        }
    }
    Ok(())
}
