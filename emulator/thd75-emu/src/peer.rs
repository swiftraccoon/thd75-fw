// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Synthetic mailbox and sample responses during stock application startup.

use anyhow::{Context, Result, ensure};
use unicorn_engine::{HookType, RegisterARM as Arm, UcHookId};

use crate::irq::deliver;
use crate::machine::{Cpu, current, hook, num, watch, word};

// V1.03 shares two 20-byte mailboxes with the DSP. The ARM owns TX,
// and the synthetic peer places its ready response in RX.
const TX: u64 = 0x8000_0000;
const RX: u64 = 0x8000_0080;
const INFO: u64 = 0x8000_010c;
const CONTROL: u64 = 0xc23e_5390;
const STATE: u64 = 0xc23e_455a;
const RESULT: u64 = 0xc23e_464a;
const BUSY: u64 = 0xc23e_5bc0;
const QUEUE: u64 = 0xc23d_e494;
pub(crate) const BUS: u64 = 0xc23e_5e9f;
pub(crate) const REQUEST: u64 = 0xc3e5_8000;
pub(crate) const SETUP: [u8; 10] = [0x0e, 0x42, 0x0e, 0x40, 0xc0, 0x93, 0x40, 0x3c, 0x40, 0x38];
pub(crate) const SAMPLE_REQUEST: [[u8; 2]; 17] = [[0, 0x30]; 17];
const BUFFER: u64 = 0xc3e5_0000;
const PARAM: u64 = 0x01c0_41c0;
const PENDING: u64 = 0x01c0_2068;
const CLEAR: u64 = 0x01c0_2070;
const CHANNEL: u32 = 1 << 14;

/// Counts refer only to the scripted startup exchange. No DSP instructions run.
#[derive(Default)]
pub(crate) struct Peer {
    pub(crate) transfers: u32,
    pub(crate) samples: u32,
    pub(crate) sent: u32,
    cancelled: bool,
    accepted: bool,
}

/// Count only channel 14 acknowledgements. UART channels share IRQ 11.
pub(crate) fn monitor_dma(cpu: &mut Cpu<'_>) -> Result<UcHookId> {
    hook(
        cpu,
        HookType::MEM_WRITE,
        CLEAR,
        CLEAR,
        |cpu, _, _, width, value| {
            ensure!(width == 4, "invalid DMA clear width");
            let pending = num(cpu, PENDING, 4)?;
            let mask = u32::try_from(value)?;
            if pending & mask & CHANNEL != 0 {
                word(cpu, PENDING, pending & !mask)?;
                let count = &mut cpu.get_data_mut().devices.mic.transfers;
                *count = count.checked_add(1).context("DMA clear count overflow")?;
            }
            Ok(())
        },
    )
}

fn observe(cpu: &mut Cpu<'_>) -> Result<Vec<UcHookId>> {
    let mut hooks = vec![monitor_dma(cpu)?];
    hooks.push(watch(cpu, 0xc004_72fe, |cpu| {
        if cpu.reg_read(Arm::R0)? == 0x56 {
            ensure!(
                current(cpu)? == 15 && cpu.reg_read(Arm::LR)? == 0xc00d_58b9,
                "DSP timeout cancelled by unexpected caller"
            );
            let peer = &mut cpu.get_data_mut().devices.peer;
            ensure!(!peer.cancelled, "repeated DSP timeout cancellation");
            peer.cancelled = true;
        }
        Ok(())
    })?);
    for (site, group) in [(0xc00d_6c76, 0), (0xc00d_6cac, 1)] {
        hooks.push(watch(cpu, site, move |cpu| {
            let n = cpu.get_data().devices.peer.samples;
            ensure!(
                current(cpu)? == 15
                    && cpu.reg_read(Arm::R0)? == 1
                    && n / 8 == group
                    && num(cpu, RESULT + 1, 1)? == n % 8,
                "unexpected sample {n}"
            );
            cpu.get_data_mut().devices.peer.samples = n + 1;
            Ok(())
        })?);
    }
    hooks.push(watch(cpu, 0xc00d_5644, |cpu| {
        if cpu.reg_read(Arm::R0)? == 9 {
            ensure!(
                current(cpu)? == 15
                    && cpu.reg_read(Arm::R1)? == 0
                    && cpu.reg_read(Arm::LR)? == 0xc00d_6cff,
                "unexpected ARM event 9 result"
            );
            let peer = &mut cpu.get_data_mut().devices.peer;
            ensure!(
                peer.samples == 16 && !peer.accepted,
                "unexpected ARM event 9 timing"
            );
            peer.accepted = true;
        }
        Ok(())
    })?);
    Ok(hooks)
}

/// Service a programmed 16-bit receive transfer. During UI operation single
/// words get a zero reply irrespective of the command. Startup checks its
/// precise command sequence. Channel 2 carries the microphone sample.
pub(crate) fn complete(cpu: &mut Cpu<'_>, expected: Option<&[u8]>, sample: u8) -> Result<()> {
    let count = num(cpu, REQUEST, 2)?;
    ensure!(
        num(cpu, BUS, 1)? == 2
            && matches!(count, 1 | 5 | 17)
            && num(cpu, REQUEST + 2, 2)? == if count == 1 { 0x20f } else { 0x10f },
        "unexpected DMA request"
    );
    let length = 2 * count as usize;
    if let Some(expected) = expected {
        ensure!(
            cpu.mem_read_as_vec(REQUEST + 8, length)? == expected,
            "unexpected DMA payload"
        );
    } else {
        ensure!(count == 1, "expected a single-word transfer");
    }
    let size = (count << 16) | 2;
    for (offset, value) in [
        (4, 0x01c4_1040),
        (8, size),
        (12, u32::try_from(BUFFER)?),
        (36, u32::try_from(REQUEST + 8)?),
        (40, size),
        (44, 0x01c4_1038),
    ] {
        ensure!(
            num(cpu, PARAM + offset, 4)? == value,
            "DMA descriptor mismatch at +{offset}"
        );
    }
    let mut data = vec![0; length];
    if count == 17 {
        let (words, _) = data.as_chunks_mut::<2>();
        for (channel, pair) in (0_u16..16).zip(words.iter_mut().skip(1)) {
            let value = if channel == 2 { u16::from(sample) } else { 0 };
            *pair = ((channel << 12) | (value << 4)).to_le_bytes();
        }
    }
    let prior = cpu.get_data().devices.mic.transfers;
    ensure!(num(cpu, PENDING, 4)? == 0, "DMA already pending");
    cpu.mem_write(BUFFER, &data)?;
    word(cpu, PENDING, CHANNEL)?;
    deliver(cpu, 11)?;
    ensure!(
        num(cpu, PENDING, 4)? == 0 && cpu.get_data().devices.mic.transfers == prior + 1,
        "DMA completion missing"
    );
    Ok(())
}

/// Present one ready message, then allow the two groups of samples to finish.
pub(crate) fn exchange(cpu: &mut Cpu<'_>) -> Result<()> {
    let hooks = observe(cpu)?;
    ensure!(
        num(cpu, CONTROL, 4)? == 0xffff_0000
            && num(cpu, STATE, 2)? == 1
            && num(cpu, RESULT, 1)? == 127,
        "ARM receiver is not waiting"
    );
    ensure!(
        cpu.mem_read_as_vec(RX, 20)? == [0; 20]
            && cpu.mem_read_as_vec(TX, 20)? == [0; 20]
            && cpu.mem_read_as_vec(INFO, 16)? == [0; 16],
        "mailbox is not empty"
    );
    complete(cpu, Some(&SETUP), 255)?;
    for code in [8, 4, 12, 2, 10, 6, 14, 1] {
        complete(cpu, Some(&[0, code]), 255)?;
    }
    complete(cpu, Some(&SETUP), 255)?;
    ensure!(
        num(cpu, BUS, 1)? == 1,
        "startup transfer queue did not drain"
    );

    let mut packet = [0u8; 20];
    packet[..5].copy_from_slice(&[0x80, 0x80, 0, 1, 0]);
    cpu.mem_write(INFO + 12, &[0x80])?;
    cpu.mem_write(RX, &packet)?;
    deliver(cpu, 30)?;
    packet[0] &= 0x7f;
    ensure!(
        cpu.mem_read_as_vec(RX, 20)? == packet
            && num(cpu, CONTROL, 4)? == 0x00ff_0100
            && num(cpu, STATE, 2)? == 2
            && num(cpu, RESULT, 1)? == 0
            && cpu.mem_read_as_vec(0xc23e_581c, 16)? == cpu.mem_read_as_vec(INFO, 16)?
            && cpu.get_data().devices.peer.cancelled,
        "ready response was not consumed"
    );

    for index in 1..=16 {
        deliver(cpu, 76)?;
        complete(cpu, Some(SAMPLE_REQUEST.as_flattened()), 255)?;
        ensure!(
            num(cpu, BUS, 1)? == 1
                && num(cpu, 0xc23e_41ec, 4)? == 255
                && cpu.get_data().devices.peer.samples == index,
            "sample {index} missing"
        );
    }
    let devices = &mut cpu.get_data_mut().devices;
    let peer = &mut devices.peer;
    peer.transfers = devices.mic.transfers;
    ensure!(
        peer.transfers == 26 && peer.accepted,
        "ARM did not complete DSP startup"
    );
    for id in hooks {
        cpu.remove_hook(id)?;
    }
    drain(cpu, &[0x8107, 0x8200, 0x8107, 0x8116, 0x8109, 0x8109])
}

/// Acknowledge the published packet only after checking the complete mailbox,
/// sequence number and outstanding guest queue length.
fn drain(cpu: &mut Cpu<'_>, expected: &[u16]) -> Result<()> {
    for (position, prefix) in expected.iter().enumerate() {
        let mut packet = [0u8; 20];
        packet[..2].copy_from_slice(&prefix.to_be_bytes());
        packet[2] = u8::try_from(cpu.get_data().devices.peer.sent)?;
        ensure!(
            cpu.mem_read_as_vec(TX, 20)? == packet
                && num(cpu, BUSY, 1)? == 1
                && num(cpu, QUEUE, 2)? as usize == expected.len() - position - 1,
            "unexpected DSP transmission"
        );
        cpu.mem_write(TX, &[packet[0] & 0x7f])?;
        deliver(cpu, 29)?;
        cpu.get_data_mut().devices.peer.sent += 1;
    }
    ensure!(
        num(cpu, BUSY, 1)? == 0 && num(cpu, QUEUE, 2)? == 0 && num(cpu, TX, 1)? & 0x80 == 0,
        "DSP transmit queue did not drain"
    );
    Ok(())
}

pub(crate) fn after_startup(cpu: &mut Cpu<'_>) -> Result<()> {
    drain(cpu, &[0x8320, 0x8011])
}

pub(crate) fn finish(cpu: &mut Cpu<'_>) -> Result<()> {
    // With menu 700 enabled the firmware publishes two more messages
    // after the usual four, with sequence numbers 12 and 13.
    let packets: &[u16] = if crate::fm_enabled(cpu)? {
        &[0x8104, 0x8011, 0x8310, 0x8210, 0x8011, 0x8104]
    } else {
        &[0x8104, 0x8011, 0x8310, 0x8210]
    };
    drain(cpu, packets)?;
    ensure!(
        cpu.get_data().devices.peer.sent as usize == 8 + packets.len() && num(cpu, STATE, 2)? == 4,
        "incomplete DSP exchange"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::env;
    use std::path::PathBuf;

    use anyhow::{Context, Result};

    use crate::images::digest;
    use crate::{DspMode, Images, Key, Radio, View};

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn startup_reply_and_timeout() -> Result<()> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let home = "d6eb1014f27f43d993816603a1783c2d4933ffdce02dd10b94701981878d3f15";
        let grid = "959fc596783671f0e0d2135ae2c5bca0ae04fffc379c206a185131aa62a8e394";
        let group = "759f22d7d49c19fa835ac2e1b502f0b531796b8195a25ec31854b4b604d18e70";
        let item = "0a08d716f9323f5e72eab3e744d8fc4f8129de38618037e28020561c57c17063";
        for mode in [DspMode::Timeout, DspMode::Reply] {
            let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, mode)?;
            let reply = mode == DspMode::Reply;
            let devices = &radio.cpu.get_data().devices;
            let expected = if reply {
                // 26 sample transfers and 26 UART completions share IRQ 11.
                BTreeMap::from([(11, 52), (29, 12), (30, 1), (74, 110), (76, 16)])
            } else {
                BTreeMap::from([(74, 110), (75, 601)])
            };
            assert_eq!(devices.irq_counts, expected);
            assert_eq!(devices.dsp_timeouts, u32::from(!reply));
            let peer = &devices.peer;
            assert_eq!(
                (peer.transfers, peer.samples, peer.sent),
                if reply { (26, 16, 12) } else { (0, 0, 0) }
            );
            assert_eq!(
                digest(&devices.card.disk),
                "cfb4c0f3e4b5900694c1948c3a08760942001518434bffa0160d36337e07b651"
            );
            assert_eq!(radio.frame_digest()?, home);
            for (key, view, code, frame) in [
                (Key::Menu, View::Grid, None, grid),
                (Key::Enter, View::Group, Some("10-"), group),
                (Key::Enter, View::Item, Some("100"), item),
                (Key::Left, View::Group, Some("10-"), group),
                (Key::Left, View::Grid, None, grid),
                (Key::Menu, View::Home, None, home),
            ] {
                radio.press(key)?;
                let screen = radio.screen()?;
                assert_eq!((screen.state, screen.code.as_deref()), (view, code));
                assert_eq!(radio.frame_digest()?, frame);
            }
            assert_eq!(radio.cpu.get_data().devices.key_irqs, 6);
            assert_eq!(radio.cpu.get_data().nor.bus_writes, 0);
        }
        Ok(())
    }
}
