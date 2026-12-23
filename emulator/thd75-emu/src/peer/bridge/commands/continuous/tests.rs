// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::{Images, peer::bridge, startup};
use std::{env, path::PathBuf};

fn tuned() -> Result<Receiver> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let images = Images::load(&path, boot.as_deref())?;
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, Receiver::settings(&images)?)?;
    let (mut link, _startup) = bridge::through_home(&mut cpu, |_| Ok(()))?;
    let _setup = bridge::tune(&mut cpu, &mut link)?;
    Receiver::new(cpu, link)
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_filter_tail_and_already_queued_banks() -> Result<(), Box<dyn std::error::Error>> {
    // Clear downstream histories one stage at a time just before
    // command 30. The words queued by +168 and +169 must still drain,
    // even when no filter retains a single earlier sample.
    let mut queued = None;
    for (stages, total, last) in [(0, 309, 1264), (1, 108, 440), (2, 48, 188), (3, 48, 188)] {
        let mut rx = tuned()?;
        let initial = *rx
            .cpu
            .get_data()
            .devices
            .irq_counts
            .get(&76)
            .context("missing receiver compare count")?;
        for n in 91..170 {
            let block = rx.step(false, n == 151)?;
            assert_eq!(block.tick, 110 + (n - 90) / 20);
            assert_eq!(
                rx.cpu.get_data().devices.irq_counts.get(&76),
                Some(&(initial + (n - 90) / 10))
            );
            assert!(block.gate && block.squelch);
        }
        rx.link.clear_mix_history(stages)?;
        let mut words = Vec::new();
        for n in 170..=190 {
            let block = rx.step(false, false)?;
            assert_eq!(block.number, n);
            assert_eq!(block.command, (n == 170).then_some(30));
            assert!(!block.gate, "mix open at +{n}");
            assert_eq!(block.squelch, n < 180);
            words.extend(block.output);
        }
        let prefix = words.first_chunk::<192>().context("missing queued banks")?;
        assert_eq!(*queued.get_or_insert(*prefix), *prefix);
        assert_eq!(words.iter().filter(|&&w| w != 0).count(), total);
        assert_eq!(words.iter().rposition(|&w| w != 0), Some(last));
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_continuous_handles_rapid_gate_changes_and_command_frame_input()
-> Result<(), Box<dyn std::error::Error>> {
    let mut rx = tuned()?;
    let before = rx.cpu.get_data().devices.irq_counts.clone();
    let mut blocks = Vec::new();
    for n in 0_u32..13_800 {
        // The first close requires eight ADC completions and each
        // following rise needs four. This alternates at both limits.
        let block = rx.step(n % 120 >= 80, matches!(n % 120, 79 | 119))?;
        let expected = match n % 120 {
            79 => Some(30 + 2 * (n / 120)),
            119 => Some(31 + 2 * (n / 120)),
            _ => None,
        };
        assert_eq!(
            block.command,
            expected.map(|id| id.to_le_bytes()[0]),
            "step {n}"
        );
        if block.command.is_some() {
            assert_ne!(block.gate, block.squelch, "step {n}");
        }
        assert_eq!(block.tick, 110 + (n + 1) / 20);
        if n == 7639 {
            // Command 156 straddles the end of the 2,000-byte message
            // log, 80 audio blocks after the previous gate command.
            assert_eq!(num(&rx.cpu, TX + 0x97d0, 4)?, 0x0001_0009);
            assert_eq!(rx.cpu.mem_read_as_vec(TX + 0xa7cd, 3)?, [0xbe, 0xef, 1]);
            assert_eq!(
                rx.cpu.mem_read_as_vec(TX + 0xa000, 11)?,
                [8, 0, 0, 0, 0, 0x9c, 0, 0, 0x50, 0xee, 0xee]
            );
        }
        if n < 1000 {
            blocks.push(block);
        }
    }
    let devices = &rx.cpu.get_data().devices;
    for (id, count) in [(29, 230), (30, 0), (74, 690), (76, 1380)] {
        assert_eq!(
            devices.irq_counts.get(&id).copied().unwrap_or_default()
                - before.get(&id).copied().unwrap_or_default(),
            count,
            "IRQ {id}"
        );
    }
    // Guest counters continue to 260 while the ARM wire byte wraps to 4.
    assert_eq!(num(&rx.cpu, peer::CONTROL, 1)?, 4);
    assert_eq!(num(&rx.cpu, TX + 0x97e0, 4)?, 260);
    assert_eq!(devices.peer.sent, 260);
    assert_eq!(devices.peer.replies, 9);
    assert_eq!(num(&rx.cpu, TX + 0x148, 4)?, 13_905);
    assert_eq!(
        Block::digest(&blocks),
        "fec9afb531a8e036eba1d81651896e1b2c1f78b0234dbadc8e7549563f09407b"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_continuous_rejects_changed_arm_memory_and_stale_dma()
-> Result<(), Box<dyn std::error::Error>> {
    let mut rx = tuned()?;
    let prior = rx.link.shared()?.to_vec();
    // An ARM-side change to shared code cannot reach the DSP.
    let at = TX + 0x3000;
    let instruction = num(&rx.cpu, at, 4)?;
    crate::machine::word(&mut rx.cpu, at, instruction ^ 1)?;
    assert!(rx.step(true, false).is_err(), "accepted a code update");
    assert_eq!(rx.link.shared()?, prior);
    assert!(rx.step(true, false).is_err(), "resumed a failed guest");
    let mut rx = tuned()?;
    for bank in &mut rx.banks {
        bank[0] ^= 1;
    }
    let error = rx.step(true, true).err().context("accepted stale DMA")?;
    assert!(
        error
            .root_cause()
            .to_string()
            .contains("stale DSP receive output"),
        "{error:#}"
    );
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_continuous_reopens_after_a_long_carrier_gap() -> Result<(), Box<dyn std::error::Error>> {
    let mut rx = tuned()?;
    // Menu 920 must survive reboot. With factory settings the ARM
    // could ask the DSP to enter power saving after five idle seconds.
    assert_eq!(num(&rx.cpu, 0xc0c0_1076, 1)?, 0);
    for n in 0..10_200 {
        let block = rx.step(false, false)?;
        assert_eq!(block.command, (n == 79).then_some(30));
        assert_eq!(block.gate, n < 79);
        assert_eq!(block.squelch, n < 89);
    }
    for n in 0..64 {
        let block = rx.step(true, false)?;
        assert_eq!(block.command, (n == 39).then_some(31));
        assert_eq!(block.gate, n >= 39);
        assert_eq!(block.squelch, n >= 49);
    }
    assert_eq!(num(&rx.cpu, TX + 0x148, 4)?, 10_369);
    Ok(())
}
