// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Delayed notifications, edited status bytes and a missing DSP interrupt.

use std::{cell::Cell, rc::Rc};

use anyhow::{Context as _, Result, ensure};
use unicorn_engine::{Prot, RegisterARM as Arm};

use super::{MIRROR, stock};
use crate::dsp::Pins;
use crate::irq::{DSP_TIMER, deliver};
use crate::machine::{Cpu, create, current, num, watch, word};
use crate::nor::{CAPACITY, Nor};
use crate::peer::{INFO, RX, STARTUP_PACKET, STATE, TX, bridge};
use crate::{DspMode, Radio, peer, startup};

#[test]
fn snapshot_reads_guest_pin_registers() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
    cpu.mem_map(0x01c1_4000, 4096, Prot::READ | Prot::WRITE)?;
    word(&mut cpu, 0x01c1_4128, 0x1234_5678)?;
    assert!(bridge::pins(&cpu).is_err(), "accepted missing GPIO bank");
    cpu.mem_map(0x01e2_6000, 4096, Prot::READ | Prot::WRITE)?;
    word(&mut cpu, 0x01e2_6010, 0xfedc_ba98)?;
    word(&mut cpu, 0x01e2_6014, 0x6000_0001)?;
    assert_eq!(
        bridge::pins(&cpu)?,
        Pins {
            pinmux: 0x1234_5678,
            direction: 0xfedc_ba98,
            output: 0x6000_0001,
        }
    );
    Ok(())
}

fn publish(cpu: &mut Cpu<'_>, status: u8) -> Result<()> {
    assert_eq!(bridge::pins(cpu)?, Pins::STOCK);
    let report = bridge::exchange(cpu, |cpu| {
        // Only the mailbox crosses back to the ARM at this boundary.
        assert_eq!(bridge::pins(cpu)?, Pins::STOCK);
        // Delay only the notification. The packet alone does not cancel
        // the timeout, even one compare before timer 0x56 expires.
        for _ in 0..600 {
            deliver(cpu, DSP_TIMER)?;
        }
        let mut expected = STARTUP_PACKET;
        expected[4] = status;
        assert_eq!(cpu.mem_read_as_vec(RX, 20)?, expected);
        assert_eq!(num(cpu, INFO + 12, 1)?, 1);
        assert_eq!(num(cpu, STATE, 2)?, 1);
        assert_eq!(cpu.get_data().nor.bus_writes, 0);
        let peer = &cpu.get_data().devices.peer;
        assert!(
            !peer.cancelled && peer.event_result.is_none() && peer.startup.is_none(),
            "unsignaled DSP response"
        );
        Ok(())
    })?;
    assert_eq!(num(cpu, MIRROR, 1)?, 1);
    let devices = &cpu.get_data().devices;
    assert_eq!(devices.irq_counts.get(&30), Some(&3));
    assert_eq!(devices.irq_counts.get(&29), Some(&12));
    assert_eq!(devices.peer.replies, 3);
    assert_eq!(num(cpu, 0x8000_0148, 4)?, 15);
    assert_eq!(num(cpu, TX, 4)?, 0x000b_1002);
    assert_eq!((devices.peer.samples, devices.peer.sent), (16, 12));
    assert!(report.contains(&format!("read status {status:#04x}")));
    assert!(report.contains(peer::tests::HOME));
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn diagnostic_does_not_change_running_guest() -> Result<(), Box<dyn std::error::Error>> {
    let radio = Radio::with_dsp(stock()?, DspMode::Timeout)?;
    assert_eq!(radio.dsp_startup_status(), None);
    let snapshot = || -> Result<_> {
        Ok((
            radio.frame_digest()?,
            radio.telemetry(),
            radio.storage_digests(),
            radio.dsp_startup_status(),
        ))
    };
    let before = snapshot()?;
    let stream = radio.dsp_stream()?;
    assert!(stream.contains("6 startup frames and 12 follow-up frames"));
    assert!(stream.contains("0 nonzero of 1152 words"));
    assert!(stream.contains("no ARM delivery"));
    assert_eq!(snapshot()?, before);
    let received = radio.dsp_receive()?;
    assert!(received.starts_with("DSP receive"), "{received}");
    assert!(received.contains("Monitor opened band A"), "{received}");
    for anchor in [
        "Band A state 3 at +22, first nonzero at +28, 120 nonzero filtered samples, 0 in mix buffer",
        "Band B state 3 at +20, first nonzero at +20, 312 nonzero filtered samples, 0 in mix buffer",
        "Tagged TX  0 nonzero of 2976 words",
    ] {
        assert_eq!(received.matches(anchor).count(), 2, "{received}");
    }
    assert!(
        received.contains("17 nonzero of 24 Q15 samples"),
        "{received}"
    );
    for anchor in [
        "ARM commands 13..29 acknowledged via IRQ 29",
        "Zero-input TX  0 nonzero of 3072 words",
        "Impulse TX  558 nonzero of 3072 words",
        "first difference +99 row 16 column 0",
        "Closed TX  0 nonzero of 3072 words",
        "Reopened TX  558 nonzero of 3072 words",
        "Reopened vs original impulse  0 changed words",
    ] {
        assert!(received.contains(anchor), "{received}");
    }
    assert_eq!(snapshot()?, before);
    let cycle = radio.dsp_continuous()?;
    assert!(
        cycle.contains("Continuous TX  1113 nonzero of 17280 words"),
        "{cycle}"
    );
    assert_eq!(snapshot()?, before);
    let report = radio.dsp_handshake()?;
    assert_eq!(snapshot()?, before);
    for anchor in [
        "Isolated V1.03 DSP startup",
        "DSP DDR worker and both table builders returned",
        "6 synthetic RX frames",
        "Paired DMA through Home  20 frames",
        "96 TX words drained per frame",
        "DSP task 6 reached IDLE",
        "four audio calls returned",
        "DSP INFO [44, 70, 31, 2e, 30, 31, 2e, 30, 30, 52, 30, 30, 01, 00, 00, 00]",
        "IRQ 30 delivered and acknowledged three times",
        "ARM cleared 0x01008000  pending 2",
        "ARM cleared 0x01019000  pending 1",
        "ARM cleared 0x0202a001  pending 0",
        "DSP firmware acknowledged 12 of 12 ARM commands via IRQ 29",
        "[8107, 8200, 8107, 8116, 8109, 8109]  [8320, 8011]  [8104, 8011, 8310, 8210]",
        "read status 0x00, voice 0x00, canceled startup timer 0x56",
        "AMBE 0x01 (erased footer), ready flag clear (bit 7), bit 0 = 1",
        "event 9 result 127",
        "disposable NOR programs 3, bus writes 141, changed bytes 3",
        "Home tick 110",
        "ARM paused at Home, DSP source 1, 12 more tagged frames",
        "Post-Home TX  0 nonzero of 1152 words",
        peer::tests::HOME,
    ] {
        assert!(report.contains(anchor), "missing {anchor} in {report}");
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn wrong_command_stops_before_arm_delivery() -> Result<(), Box<dyn std::error::Error>> {
    let mut images = stock()?;
    // Take the command and length operands from the DSP's 0x92 builder.
    // Service header validation rejects the edited builder before publication.
    images.dsp.copy_within(0x45b6c..0x45b70, 0x455ec);
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    let error = bridge::exchange(&mut cpu, |_| Ok(()))
        .err()
        .context("unexpected ARM delivery")?;
    assert_eq!(
        error.root_cause().to_string(),
        "invalid queued DSP header for builder 0x800055e0"
    );
    assert!(
        cpu.get_data().devices.irq_counts.is_empty(),
        "unexpected IRQ"
    );
    assert_eq!(cpu.mem_read_as_vec(RX, 20)?, [0; 20]);
    assert_eq!(cpu.mem_read_as_vec(INFO, 16)?, [0; 16]);
    assert_eq!(cpu.get_data().nor.bus_writes, 0);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn interrupt_publication_reaches_arm_task_15() -> Result<(), Box<dyn std::error::Error>> {
    let mut images = stock()?;
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    publish(&mut cpu, 0)?;
    let nor = &cpu.get_data().nor;
    assert_eq!(nor.transactions, 3);
    assert!(!nor.is_pending(), "incomplete AMBE status write");
    let recorded = nor.data.clone();
    drop(cpu);

    // Keep the guest's original settings page on reboot. Change only the
    // DSP wrapper's status instruction to MVK.L2 1,B5 before the ARM copy.
    *images.dsp.get_mut(0x423a7).context("status operand")? = 0x26;
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, recorded.clone())?;
    assert_eq!(num(&cpu, MIRROR, 1)?, 1);
    publish(&mut cpu, 1)?;
    assert_eq!(cpu.get_data().nor.bus_writes, 0);
    assert!(cpu.get_data().nor.data == recorded, "AMBE page changed");
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn rerouted_int8_leaves_arm_to_time_out() -> Result<(), Box<dyn std::error::Error>> {
    let mut images = stock()?;
    *images.dsp.get_mut(0x98980).context("INT8 route")? = 9;
    let (mut cpu, guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    let error = bridge::exchange(&mut cpu, |_| Ok(()))
        .err()
        .context("unexpected publication")?;
    assert_eq!(
        error.root_cause().to_string(),
        "no DSP completion interrupt"
    );
    for _ in 0..600 {
        deliver(&mut cpu, DSP_TIMER)?;
    }
    assert_eq!(cpu.mem_read_as_vec(RX, 20)?, [0; 20]);
    assert_eq!(cpu.mem_read_as_vec(INFO, 16)?, [0; 16]);
    assert_eq!(cpu.mem_read_as_vec(TX, 20)?, [0; 20]);
    // Timeout posts event 9 from a different caller, then the ARM
    // signals its own first transmission without taking any samples.
    cpu.remove_hook(guard)?;
    let expired = Rc::new(Cell::new(false));
    let seen = Rc::clone(&expired);
    let _ = watch(&mut cpu, 0xc00d_5644, move |cpu| {
        if cpu.reg_read(Arm::R0)? == 9 {
            ensure!(
                current(cpu)? == 15
                    && cpu.reg_read(Arm::LR)? == 0xc00d_3cc3
                    && cpu.reg_read(Arm::R1)? == 127,
                "unexpected timeout event"
            );
            seen.set(true);
        }
        Ok(())
    })?;
    deliver(&mut cpu, DSP_TIMER)?;
    assert!(expired.get(), "missing ARM timeout event");
    assert_eq!(num(&cpu, TX, 2)?, 0x0781);
    assert_eq!(num(&cpu, 0x01c1_4174, 4)?, 8);
    assert_eq!(num(&cpu, STATE, 2)?, 1);
    let devices = &cpu.get_data().devices;
    assert_eq!(devices.irq_counts.get(&30), None);
    assert_eq!(devices.irq_counts.get(&DSP_TIMER), Some(&601));
    assert_eq!(cpu.get_data().nor.bus_writes, 0);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn rerouted_int9_keeps_the_first_arm_command_pending() -> Result<(), Box<dyn std::error::Error>> {
    let mut images = stock()?;
    *images.dsp.get_mut(0x98981).context("INT9 route")? = 66;
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    let error = bridge::exchange(&mut cpu, |_| Ok(()))
        .err()
        .context("accepted missing DSP command interrupt")?;
    assert_eq!(
        error.root_cause().to_string(),
        "DSP INT9 disabled, busy or rerouted"
    );
    let devices = &cpu.get_data().devices;
    assert_eq!(devices.irq_counts.get(&30), Some(&3));
    assert_eq!(devices.irq_counts.get(&29), None);
    assert_eq!((devices.peer.samples, devices.peer.sent), (16, 0));
    assert_eq!(num(&cpu, TX, 4)?, 0x0000_0781);
    assert_eq!(num(&cpu, 0x8000_0148, 4)?, 3);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn monitor_opens_band_a_before_the_first_receiver_compare() -> Result<(), Box<dyn std::error::Error>>
{
    let images = stock()?;
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    let (mut link, _report) = bridge::through_home(&mut cpu, |_| Ok(()))?;
    bridge::monitor(&mut cpu, &mut link)?;
    let devices = &cpu.get_data().devices;
    assert!(crate::serial::active(&cpu), "UART service still deferred");
    assert_eq!(devices.ticks, 110);
    assert_eq!(devices.irq_counts.get(&48), Some(&1));
    assert_eq!(devices.irq_counts.get(&76), Some(&16));
    assert_eq!(devices.irq_counts.get(&29), Some(&13));
    assert_eq!(devices.peer.sent, 13);
    assert_eq!(num(&cpu, TX, 4)?, 0x000c_0801);
    assert_eq!(num(&cpu, TX + 0x148, 4)?, 16);
    assert_eq!(cpu.mem_read_as_vec(TX + 0x479, 2)?, [1, 0]);
    assert_eq!(num(&cpu, 0xc23e_4744, 1)?, 0);
    let mut report = String::new();
    let levels = bridge::receiver::observe(&mut cpu, &mut report)?;
    assert_eq!(levels, [0x0001_8000, 0x7f]);
    let devices = &cpu.get_data().devices;
    assert_eq!(devices.ticks, 110);
    assert_eq!(devices.irq_counts.get(&76), Some(&33));
    assert_eq!(devices.irq_counts.get(&11), Some(&151));
    assert_eq!(devices.irq_counts.get(&29), Some(&13));
    assert_eq!(devices.peer.sent, 13);
    assert_eq!(num(&cpu, TX, 4)?, 0x000d_0881);
    assert_eq!(num(&cpu, peer::QUEUE, 2)?, 16);
    assert_eq!(num(&cpu, TX + 0x148, 4)?, 16);
    assert_eq!(num(&cpu, 0xc23e_4744, 1)?, 3);
    assert!(crate::serial::modeled_dsp(&cpu), "service still deferred");
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn misdirected_monitor_leaves_the_command_pending() -> Result<(), Box<dyn std::error::Error>> {
    // Redirect the A gate literal used at 0xC00BDAAC to the B gate.
    // The command alone cannot distinguish which receiver was selected.
    let mut images = stock()?;
    for bytes in std::iter::once(&mut images.firmware)
        .chain(images.boot.as_mut().map(|boot| &mut boot.installed))
    {
        let gate = bytes.get_mut(0xbdd18).context("band A gate")?;
        assert_eq!(*gate, 0x79);
        *gate = 0x7a;
    }
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    let (mut link, _report) = bridge::through_home(&mut cpu, |_| Ok(()))?;
    let error = bridge::monitor(&mut cpu, &mut link)
        .err()
        .context("accepted band B gate")?;
    assert_eq!(error.to_string(), "Monitor did not open band A");
    assert!(crate::serial::active(&cpu), "UART service still deferred");
    assert_eq!(cpu.mem_read_as_vec(TX + 0x479, 2)?, [0, 1]);
    assert_eq!(num(&cpu, TX, 4)?, 0x000c_0881);
    assert_eq!(cpu.get_data().devices.irq_counts.get(&29), Some(&12));
    assert_eq!(num(&cpu, TX + 0x148, 4)?, 15);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn shorter_dsp_countdown_changes_the_first_bank_but_keeps_all_commands()
-> Result<(), Box<dyn std::error::Error>> {
    // MVK.L1 6,A7 -> MVK.L1 3,A7. Frames gated by this instruction
    // do not advance the DSP service counter sampled by the ARM.
    let mut images = stock()?;
    let count = images.dsp.get_mut(0x149fb).context("startup countdown")?;
    assert_eq!(*count, 0xc7);
    *count = 0x67;
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    let report = bridge::exchange(&mut cpu, |_| Ok(()))?;
    assert!(
        report.contains("3 synthetic RX frames")
            && report.contains("Paired DMA through Home  17 frames"),
        "edited countdown ignored"
    );
    assert_eq!(cpu.get_data().devices.irq_counts.get(&30), Some(&3));
    assert_eq!(cpu.get_data().devices.irq_counts.get(&29), Some(&12));
    assert_eq!(num(&cpu, 0x8000_0148, 4)?, 15);
    assert!(report.contains(peer::tests::HOME), "Home changed");
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn changed_third_builder_stops_after_two_arm_reads() -> Result<(), Box<dyn std::error::Error>> {
    let mut images = stock()?;
    // Keep the group 1 builder but take the command and length from 0x92.
    // Service header validation rejects the third builder before publication.
    images.dsp.copy_within(0x45b6c..0x45b70, 0x4682c);
    let (mut cpu, _guard) = startup::waiting_for_dsp(&images, startup::defaults(&images)?)?;
    let error = bridge::exchange(&mut cpu, |_| Ok(()))
        .err()
        .context("unexpected third ARM delivery")?;
    assert_eq!(
        error.root_cause().to_string(),
        "invalid queued DSP header for builder 0x80006820"
    );
    assert_eq!(num(&cpu, RX, 4)?, 0x0101_9000);
    let devices = &cpu.get_data().devices;
    assert_eq!(devices.irq_counts.get(&30), Some(&2));
    assert_eq!(devices.irq_counts.get(&29), None);
    assert_eq!((devices.peer.samples, devices.peer.sent), (0, 0));
    Ok(())
}
