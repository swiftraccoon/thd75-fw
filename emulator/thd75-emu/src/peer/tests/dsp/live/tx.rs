// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Transmit-path checks.

use std::{cell::RefCell, rc::Rc};

use super::{check_irqs, stock};
use crate::machine::{hook, num, watch, word};
use crate::{DspMode, PttState, Radio, View, devices, input};
use anyhow::{Context as _, Result};
use unicorn_engine::{HookType, RegisterARM as Arm};

const PTT_BIT: u32 = 1 << 7;
const BLOCKS_PER_TICK: u64 = 20;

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

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_cycle_closes_open_rx_gates_and_restores_gpio()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.set_signal(144_000_000, 128)?;
    radio.advance(2)?;
    assert_eq!(radio.squelch_open()?, [true, false]);
    let (pins, latch, _, falling) = ptt_state(&radio)?;
    assert_eq!(pins, PTT_BIT, "initial GPIO");
    assert_eq!(latch & 0xff, 0, "initial low latch");
    assert_eq!(falling, PTT_BIT, "initial press edge");
    for cycle in 0..2 {
        let before = radio.telemetry();
        let blocks = radio.dsp_blocks().context("missing DSP blocks")?;
        radio.set_ptt(PttState::Down)?;
        assert_eq!(
            ptt_state(&radio)?,
            (0, latch, 0, 0),
            "press did not latch GPIO and consume press edge (cycle {cycle})"
        );
        assert!(
            radio.set_ptt(PttState::Down).is_err(),
            "accepted repeated press"
        );
        assert_eq!(ptt_state(&radio)?, (0, latch, 0, 0));
        radio.advance(4)?;
        assert_eq!(
            ptt_state(&radio)?,
            (0, latch, PTT_BIT, 0),
            "press did not arm release edge (cycle {cycle})"
        );
        if cycle == 0 {
            let pressed = radio.telemetry();
            assert_eq!(pressed.dsp_sent, before.dsp_sent + 5, "cycle {cycle}");
            assert_eq!(pressed.dsp_replies, before.dsp_replies + 2, "cycle {cycle}");
            assert_eq!(pressed.dsp_timeouts, 0, "cycle {cycle}");
            assert_eq!(radio.squelch_open()?, [false, false], "cycle {cycle}");
        }
        assert_eq!(
            radio.dsp_blocks(),
            Some(blocks + 4 * BLOCKS_PER_TICK),
            "cycle {cycle}"
        );
        let held = radio.dsp_blocks().context("missing DSP blocks")?;
        radio.advance(20)?;
        assert_eq!(
            radio.dsp_blocks(),
            Some(held + 20 * BLOCKS_PER_TICK),
            "cycle {cycle}"
        );
        assert_eq!(radio.telemetry().dsp_timeouts, 0, "cycle {cycle}");
        if cycle == 0 {
            assert_eq!(radio.squelch_open()?, [false, false], "cycle {cycle}");
        }
        check_irqs(&radio);
        radio.set_ptt(PttState::Up)?;
        assert_eq!(
            ptt_state(&radio)?,
            (PTT_BIT, latch, 0, 0),
            "release did not latch GPIO and consume release edge (cycle {cycle})"
        );
        assert!(
            radio.set_ptt(PttState::Up).is_err(),
            "accepted repeated release"
        );
        assert_eq!(ptt_state(&radio)?, (PTT_BIT, latch, 0, 0));
        let released = radio.telemetry();
        let blocks = radio.dsp_blocks().context("missing DSP blocks")?;
        radio.advance(4)?;
        assert_eq!(
            ptt_state(&radio)?,
            (PTT_BIT, latch, 0, PTT_BIT),
            "release did not arm press edge (cycle {cycle})"
        );
        assert_eq!(
            radio.dsp_blocks(),
            Some(blocks + 4 * BLOCKS_PER_TICK),
            "cycle {cycle}"
        );
        assert_eq!(radio.telemetry().dsp_timeouts, 0, "cycle {cycle}");
        assert_eq!(
            radio.telemetry().dsp_sent,
            released.dsp_sent,
            "cycle {cycle}"
        );
        check_irqs(&radio);
    }
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_rejects_invalid_inputs_without_mutating_state()
-> Result<(), Box<dyn std::error::Error>> {
    for mode in [DspMode::Reply, DspMode::Timeout] {
        let mut radio = Radio::with_dsp(stock()?, mode)?;
        let before = radio.telemetry();
        let screen = radio.screen()?;
        let state = ptt_state(&radio)?;
        assert!(radio.set_ptt(PttState::Down).is_err());
        assert!(radio.set_ptt(PttState::Up).is_err());
        assert_eq!(radio.telemetry(), before);
        assert_eq!(radio.screen()?.state, screen.state);
        assert_eq!(ptt_state(&radio)?, state);
    }
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.advance(4)?;
    radio.select_menu("101")?;
    assert_ne!(radio.screen()?.state, View::Home);
    let before = radio.telemetry();
    let screen = radio.screen()?;
    let state = ptt_state(&radio)?;
    let error = radio
        .set_ptt(PttState::Down)
        .err()
        .context("accepted PTT press outside Home")?;
    assert!(error.to_string().contains("Home"), "{error}");
    let error = radio
        .set_ptt(PttState::Up)
        .err()
        .context("accepted PTT release outside Home")?;
    assert!(error.to_string().contains("Home"), "{error}");
    assert!(!error.to_string().contains("press"), "{error}");
    assert_eq!(radio.telemetry(), before);
    assert_eq!(radio.screen()?.state, screen.state);
    assert_eq!(ptt_state(&radio)?, state);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_validates_latch_before_gpio() -> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.advance(4)?;
    let (_, _, rising, falling) = ptt_state(&radio)?;
    word(&mut radio.cpu, input::SHARED_LATCH, 1)?;
    assert!(radio.set_ptt(PttState::Down).is_err());
    assert_eq!(
        ptt_state(&radio)?,
        (PTT_BIT, 1, rising, falling),
        "invalid latch changed GPIO or edges"
    );
    word(&mut radio.cpu, input::SHARED_LATCH, 0)?;
    radio.set_ptt(PttState::Down)?;
    radio.advance(4)?;
    assert_eq!(ptt_state(&radio)?, (0, 0, PTT_BIT, 0));
    radio.set_ptt(PttState::Up)?;
    radio.advance(4)?;
    assert_eq!(ptt_state(&radio)?, (PTT_BIT, 0, 0, PTT_BIT));
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_preserves_upper_latch_and_requires_ticks_after_release()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.advance(4)?;
    let upper = 0x1234_0000;
    word(&mut radio.cpu, input::SHARED_LATCH, upper)?;
    radio.set_ptt(PttState::Down)?;
    assert_eq!(ptt_state(&radio)?, (0, upper, 0, 0), "press latch/edges");
    radio.advance(4)?;
    assert_eq!(
        ptt_state(&radio)?,
        (0, upper, PTT_BIT, 0),
        "press armed release edge"
    );
    radio.set_ptt(PttState::Up)?;
    assert_eq!(
        ptt_state(&radio)?,
        (PTT_BIT, upper, 0, 0),
        "release latch/edges"
    );
    let error = radio
        .set_ptt(PttState::Down)
        .err()
        .context("accepted immediate press after release")?;
    assert!(error.to_string().contains("PTT edge not armed"), "{error}");
    assert_eq!(
        ptt_state(&radio)?,
        (PTT_BIT, upper, 0, 0),
        "failed press changed state"
    );
    radio.advance(4)?;
    assert_eq!(
        ptt_state(&radio)?,
        (PTT_BIT, upper, 0, PTT_BIT),
        "release armed press edge"
    );
    radio.set_ptt(PttState::Down)?;
    assert_eq!(ptt_state(&radio)?, (0, upper, 0, 0), "retry press");
    radio.advance(4)?;
    radio.set_ptt(PttState::Up)?;
    radio.advance(4)?;
    assert_eq!(
        ptt_state(&radio)?,
        (PTT_BIT, upper, 0, PTT_BIT),
        "final PTT state"
    );
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_ptt_preflights_irq_and_restores_after_delivery_fault()
-> Result<(), Box<dyn std::error::Error>> {
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.advance(4)?;
    let initial = ptt_state(&radio)?;
    let cpsr = radio.cpu.reg_read(Arm::CPSR)?;
    let masked = (cpsr & !0x1f) | 0x13;
    radio.cpu.reg_write(Arm::CPSR, masked)?;
    let error = radio
        .set_ptt(PttState::Down)
        .err()
        .context("accepted PTT with masked IRQ")?;
    assert!(
        error.to_string().contains("outside interruptible"),
        "{error}"
    );
    assert_eq!(
        ptt_state(&radio)?,
        initial,
        "preflight failure changed GPIO, latch or edges"
    );
    radio.cpu.reg_write(Arm::CPSR, cpsr)?;
    radio.set_ptt(PttState::Down)?;
    radio.advance(4)?;
    radio.set_ptt(PttState::Up)?;
    radio.advance(4)?;
    assert_eq!(ptt_state(&radio)?, initial, "recovered PTT state");

    let node = num(
        &radio.cpu,
        0xc24a_0834 + 16 * u64::from(input::SHARED_IRQ) + 8,
        4,
    )?;
    let entry_address = u64::from(node) + 12;
    let entry = num(&radio.cpu, entry_address, 4)?;
    word(&mut radio.cpu, entry_address, entry ^ 1)?;
    let error = radio
        .set_ptt(PttState::Down)
        .err()
        .context("accepted PTT with bad handler registration")?;
    assert!(
        error.to_string().contains("registration mismatch"),
        "{error}"
    );
    assert_eq!(
        ptt_state(&radio)?,
        initial,
        "delivery failure did not restore GPIO, latch or edges"
    );
    word(&mut radio.cpu, entry_address, entry)?;
    radio.set_ptt(PttState::Down)?;
    radio.advance(4)?;
    radio.set_ptt(PttState::Up)?;
    radio.advance(4)?;
    assert_eq!(ptt_state(&radio)?, initial, "retry after delivery fault");
    check_irqs(&radio);
    Ok(())
}

#[test]
#[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
fn firmware_dsp_long_ptt_timer_mixer_and_command_absence() -> Result<(), Box<dyn std::error::Error>>
{
    let mut radio = Radio::with_dsp(stock()?, DspMode::Firmware)?;
    radio.advance(4)?;
    radio.set_ptt(PttState::Down)?;
    let timers = Rc::new(RefCell::new(Vec::new()));
    let timers_c = Rc::clone(&timers);
    let _ = watch(&mut radio.cpu, 0xc018_b4e6, move |cpu| {
        timers_c.borrow_mut().push((
            u32::try_from(cpu.reg_read(Arm::R0)?)?,
            u32::try_from(cpu.reg_read(Arm::R1)?)?,
        ));
        Ok(())
    })?;
    let commands = Rc::new(RefCell::new(Vec::new()));
    let commands_c = Rc::clone(&commands);
    let reading = Rc::new(RefCell::new(false));
    let reading_c = Rc::clone(&reading);
    let _ = hook(
        &mut radio.cpu,
        HookType::MEM_READ,
        0x8000_0000,
        0x8000_0013,
        move |cpu, _, _, _, _| {
            if *reading_c.borrow() || cpu.get_data().dsp.is_none() {
                return Ok(());
            }
            *reading_c.borrow_mut() = true;
            let mut packet = [0; 20];
            let result = cpu.mem_read(0x8000_0000, &mut packet);
            *reading_c.borrow_mut() = false;
            result?;
            if packet[0] & 0x80 != 0 {
                commands_c.borrow_mut().push(packet);
            }
            Ok(())
        },
    )?;
    let mut timer_0x59 = None;
    let mut seen_timers = 0;
    let mut seen_commands = 0;
    let mut commands_at_1819 = Vec::new();
    while radio.dsp_blocks().context("missing blocks")? < 1900 {
        let _ = radio.dsp_input(&[0; 144])?;
        let blocks = radio.dsp_blocks().context("missing blocks")?;
        let now_timers = timers.borrow().len();
        for &(code, arg) in timers.borrow().iter().skip(seen_timers) {
            if code == 0x59 {
                assert!(timer_0x59.is_none(), "repeated timer 0x59 expiry");
                timer_0x59 = Some((blocks, arg));
            }
        }
        seen_timers = now_timers;
        let now_commands = commands.borrow().len();
        if now_commands != seen_commands {
            if blocks <= 1819 {
                commands_at_1819.extend(commands.borrow().iter().skip(seen_commands).copied());
            }
            seen_commands = now_commands;
        }
        if blocks == 1819 {
            assert_eq!(
                radio.dsp_memory(0x1183_4580, 1)?,
                1,
                "mixer enable at block 1819"
            );
            assert_eq!(
                radio.dsp_memory(0x1183_4582, 1)?,
                0,
                "mixer gate at block 1819"
            );
        }
    }
    assert_eq!(timer_0x59, Some((1900, 3)), "timer 0x59 expiry");
    assert_eq!(radio.dsp_memory(0x1183_4580, 1)?, 1, "mixer enable");
    assert_eq!(radio.dsp_memory(0x1183_4582, 1)?, 0, "mixer gate");
    let commands = commands.borrow();
    assert!(
        !commands
            .iter()
            .any(|packet| packet.first_chunk::<2>() == Some(&[0x82, 0x04])),
        "unexpected command 0x82 0x04: {commands:02x?}"
    );
    assert!(
        !commands_at_1819
            .iter()
            .any(|packet| packet.first_chunk::<2>() == Some(&[0x82, 0x04])),
        "command 0x82 0x04 sent before block 1819"
    );
    check_irqs(&radio);
    Ok(())
}
