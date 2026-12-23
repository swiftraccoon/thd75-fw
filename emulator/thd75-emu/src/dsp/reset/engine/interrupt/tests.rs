// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::{
    Completion, Cpu, GATE, SWI_READY,
    vector::{ICR, IPR, LINK},
    word,
};
use crate::dsp::reset::{initialized, packet, prefix};
use anyhow::{Context as _, Result};
use std::{env, path::PathBuf};

pub(super) fn source_one() -> Result<Cpu> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
    let (mut cpu, _, _) = initialized(&data, packet::BASE, &voice, &crate::dsp::ambe::erased())?;
    // The section lacks the ARM startup edits. Supply the source
    // and gain observed in the disposable V1.03 ARM snapshot.
    cpu.memory.store(0x8000_0421, 1, 1)?;
    cpu.memory.store(0x8000_0471, 1, 0x18)?;
    Ok(cpu)
}

pub(super) fn snapshot() -> Result<Cpu> {
    let mut cpu = before_exit()?;
    cpu.idle_task()?;
    Ok(cpu)
}

pub(super) fn before_exit() -> Result<Cpu> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let bytes = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
    let mut cpu = Cpu::start(&bytes, &prefix::run(&bytes, 0x1180_0000)?)?;
    cpu.voice = Some(*voice.first_chunk().context("voice header")?);
    cpu.footer = Some([0xff; 32]);
    cpu.until(0x1182_20c0)?;
    cpu.start_tasks()?;
    let _worker = cpu.ddr()?;
    cpu.table_setup()?;
    cpu.audio_startup()?;
    Ok(cpu)
}

#[test]
fn completion_registers_require_one_ordered_read_and_clear()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = Cpu::start(&[], &prefix::Trace::default())?;
    assert!(cpu.read_data(IPR, 4).is_err());
    assert!(cpu.write_data(ICR, 4, 1).is_err());
    cpu.completion = Some(Completion::Pending(1, 0x4420));
    assert!(cpu.read_data(IPR, 2).is_err());
    assert!(cpu.write_data(ICR, 4, 1).is_err());
    assert_eq!(cpu.read_data(IPR, 4)?, 1);
    assert!(cpu.read_data(IPR, 4).is_err());
    assert!(cpu.read_data(LINK, 2).is_err());
    assert!(cpu.write_data(ICR, 4, 2).is_err());
    assert!(cpu.write_data(ICR, 2, 1).is_err());
    cpu.write_data(ICR, 4, 1)?;
    assert!(cpu.write_data(ICR, 4, 1).is_err());
    assert!(cpu.read_data(LINK, 4).is_err());
    assert_eq!(cpu.read_data(LINK, 2)?, 0x4420);
    assert!(cpu.read_data(LINK, 2).is_err());
    assert!(cpu.memory.changes.is_empty(), "EDMA leaked into RAM");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn unrelated_interrupt_does_not_acknowledge_or_run_the_callback()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = snapshot()?;
    let before = cpu.regs;
    let start = cpu.memory.changes.len();
    let _vector = cpu.enter_completion(2, 0x4400)?;
    assert!(
        cpu.completion == Some(Completion::Read(2, 0x4400)),
        "wrong EDMA bit cleared"
    );
    assert!(cpu.write_data(ICR, 4, 1).is_err());
    cpu.finish_interrupt(&before)?;
    assert_eq!(cpu.pc, super::WAKING);
    cpu.resume_idle()?;
    assert_eq!(cpu.memory.load(GATE, 8)?, 0x0000_ffff_0000_0001);
    assert_eq!(word(&cpu.memory, SWI_READY)?, 0);
    assert!(
        cpu.memory
            .changes
            .iter()
            .skip(start)
            .all(|&(a, _)| !(GATE..GATE + 8).contains(&a)
                && !(SWI_READY..SWI_READY + 4).contains(&a)),
        "spurious completion dispatched a software interrupt"
    );
    let before = cpu.regs;
    cpu.regs.ier &= !0x100;
    assert!(cpu.enter_completion(1, 0x4400).is_err());
    cpu.regs = before;
    cpu.regs.csr &= !1;
    assert!(cpu.enter_completion(1, 0x4400).is_err());
    cpu.regs = before;
    let mut changed = cpu.clone();
    changed.write_data(0x0180_0108, 4, 9)?;
    assert!(changed.enter_completion(1, 0x4400).is_err());
    *cpu.progress.routes.get_mut(4).context("missing route")? = 9;
    assert!(cpu.enter_completion(1, 0x4400).is_err());
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn both_links_split_all_words_and_countdown_comes_from_guest()
-> Result<(), Box<dyn std::error::Error>> {
    let base = snapshot()?;
    let post = base.progress.post.as_ref().context("missing post")?;
    for (link, source, count) in [(0x4400, 0x1182_cbb8, 6_u8), (0x4420, 0x1182_c978, 3)] {
        let mut cpu = base.clone();
        // MVK.L1 count,A7. Change the loaded constant, leaving the
        // actual interrupt, counter and indirect service calls intact.
        cpu.memory
            .store(0x1181_49fa, 2, 0x07a6 | (u64::from(count) << 13))?;
        let mut frame = [0; 144];
        for (x, n) in frame.iter_mut().zip(1..) {
            *x = n;
        }
        let (irq, interrupted) = cpu.completions(post, &frame)?;
        assert_eq!(irq.links.last(), Some(&link));
        assert!(
            irq.links
                .windows(2)
                .all(|pair| matches!(pair, [0x4420, 0x4400] | [0x4400, 0x4420]))
        );
        assert_eq!(irq.countdown, (0..count).rev().collect::<Vec<_>>());
        assert_eq!(irq.source, source);
        assert_eq!(irq.nonzero, 0);
        assert_eq!(irq.tx_links.last(), Some(&(link + 0x40)));
        assert_eq!(irq.nodes, [0x1183_9280, 0x1183_92a0]);
        assert_eq!(irq.builders, [0x8000_5b20, 0x8000_69c0]);
        for (lane, channel) in (0..).zip([0, 3, 1, 4, 2, 5]) {
            for i in 0..24 {
                let address = 0x1182_cdf8 + 96 * lane + 4 * i;
                assert_eq!(word(&cpu.memory, address)?, i * 6 + channel + 1);
            }
        }
        assert_eq!(cpu.pc, 0x1181_4c1c);
        assert_eq!(cpu.signals, None);
        // Keep these tagged samples in the lanes through all four
        // audio calls. Odd and even countdowns select opposite TX sets.
        let changes = cpu.memory.changes.len();
        let groups = cpu.progress.packets;
        assert!(cpu.sample_calls()?.is_none(), "unexpected open DSP channel");
        let output = if link == 0x4400 {
            0x1182_c7f8
        } else {
            0x1182_c678
        };
        assert_eq!(cpu.output_frame()?, output);
        assert_eq!(output, irq.drained);
        let notification = cpu.resume_receiver(post, irq.nodes, &interrupted)?;
        let publication = cpu.publish(post, groups, changes, 1)?;
        assert_eq!(publication.packet, crate::peer::STARTUP_PACKET);
        cpu.resume_interrupted(&interrupted, notification[0])?;
        assert_eq!(cpu.pc, super::WAKING);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn broken_interrupt_route_or_incomplete_stores_fail_locally()
-> Result<(), Box<dyn std::error::Error>> {
    let base = snapshot()?;
    let post = base.progress.post.as_ref().context("missing post")?;
    // MVK.S1 0xc960,A3 points at the other zero-filled input buffer.
    // Output bytes alone cannot establish which source was selected.
    let mut redirected = base.clone();
    redirected.memory.store(0x1182_22ac, 4, 0x01e4_b028)?;
    let error = redirected
        .trigger(post)
        .err()
        .context("wrong buffer accepted")?;
    assert!(
        error.to_string().contains("wrong DSP input base"),
        "{error}"
    );
    for address in [
        0x1183_e908, // INT8 number
        0x1182_788c, // completion acknowledgement
        0x1182_4d08, // software interrupt ready bit
        0x1181_4ad4, // load countdown
        0x1182_2344, // store to lane zero
        0x1181_4c18, // service call
        0x1181_4d10, // audio capture call
        0x1181_4d18, // both channels
        0x1181_4d20, // mixer
        0x1181_4d24, // final audio call
        0x1182_6654, // masked PCM pointer setup
        0x1181_4d4c, // epilogue call
        0x1180_f874, // packet sequence store
        0x1180_f8c0, // CHIPSIG
    ] {
        let mut cpu = base.clone();
        let parallel = cpu.memory.load(address, 4)? & 1;
        cpu.memory.store(address, 4, parallel)?;
        assert!(
            cpu.trigger(post).is_err(),
            "accepted damaged DSP path at {address:#010x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn audio_notification_follows_the_service_request_before_interrupt_return()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = snapshot()?;
    let post = cpu.progress.post.clone().context("missing post")?;
    let (deferred, interrupted) = cpu.completions(&post, &[0; 144])?;
    let changes = cpu.memory.changes.len();
    let groups = cpu.progress.packets;
    assert!(cpu.sample_calls()?.is_none(), "unexpected open DSP channel");
    assert_eq!(cpu.output_frame()?, 0x1182_c7f8);
    for (address, width) in [
        (post.mailbox + 0x34, 2),
        (super::LOCK + 8, 4),
        (0x1183_92c4, 4),
    ] {
        let mut damaged = cpu.clone();
        damaged.memory.store(address, width, 0)?;
        assert!(
            damaged
                .resume_receiver(&post, deferred.nodes, &interrupted)
                .is_err(),
            "accepted missing {address:#x}"
        );
        assert_eq!(damaged.signals, None);
    }
    let notification = cpu.resume_receiver(&post, deferred.nodes, &interrupted)?;
    assert_eq!(notification, [0x1183_92c0, 0x8000_6820]);
    assert_eq!(cpu.signals, None);
    let reply = cpu.publish(&post, groups, changes, 1)?;
    assert_eq!(reply.packet, crate::peer::STARTUP_PACKET);
    assert_eq!(reply.ready, 1);
    assert_eq!(cpu.signals, Some(2));
    cpu.resume_interrupted(&interrupted, notification[0])?;
    assert_eq!(cpu.pc, super::WAKING);
    assert!(cpu.completion.is_none());
    assert_eq!(word(&cpu.memory, post.ring + 40)?, notification[1]);
    assert_eq!(word(&cpu.memory, 0x1183_eb6c)?, 2);
    assert_eq!(word(&cpu.memory, post.ring + 20)?, deferred.builders[0]);
    Ok(())
}
