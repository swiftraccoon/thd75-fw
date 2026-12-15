// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Application peripherals and startup through the stock DSP timeout.

use std::collections::VecDeque;

use anyhow::{Context, Result, ensure};
use unicorn_engine::{HookType, Prot, RegisterARM as Arm};

use crate::machine::{Cpu, current, hook, num, run, watch, word};
use crate::{card, irq, mic, peer};

const DSP: u64 = 0x60e0_0000;
const RTC: u64 = 0x01c2_3000;
const GPIO: u64 = 0x01e2_6098;
pub(crate) const CARD_PIN: u64 = 0x01e2_60c0;
const KEY_LATCH: u64 = GPIO + 20;
const KEY_BIT: u32 = 128;
const RECEIVE: u64 = 0x01c2_2018;
pub(crate) const FS_STATE: u64 = 0xc23e_5b39;
const UI: u64 = 0xc23e_590c;
const SLEEP: u64 = 0xc00b_ea1a;

#[derive(Default)]
pub(crate) struct Devices {
    pub(crate) card: card::Card,
    pub(crate) peer: peer::Peer,
    pub(crate) mic: mic::Mic,
    pub(crate) delivery: Option<irq::Delivery>,
    #[cfg(test)]
    pub(crate) irq_counts: std::collections::BTreeMap<u32, u32>,
    pub(crate) ticks: u32,
    pub(crate) dsp_timeouts: u32,
    pub(crate) key_irqs: u32,
    dsp_copied: bool,
    events: Vec<(u32, u32, u32)>,
    expiry: Option<(u32, u32, u32)>,
    keyboard_ready: bool,
    scans: VecDeque<u8>,
    requests: Vec<(u32, u32)>,
    latch_cleared: bool,
}

/// Supply peripherals at the scheduler's first App entry.
pub(crate) fn install(cpu: &mut Cpu<'_>, dsp: &[u8], disk: Option<Vec<u8>>) -> Result<()> {
    ensure!(dsp.len() == 0x10_0000, "unexpected DSP image size");
    cpu.mem_map(DSP, dsp.len() as u64, Prot::READ)?;
    cpu.mem_write(DSP, dsp)?;
    card::install(cpu, disk)?;
    irq::install(cpu)?;
    // Fixed BCD clock for reproducible display and filesystem timestamps.
    cpu.mem_write(RTC + 0x44, &[2])?;
    for (offset, value) in [
        (0, 0x58),
        (4, 0x21),
        (8, 0x13),
        (12, 0x14),
        (16, 0x12),
        (20, 0x26),
    ] {
        word(cpu, RTC + offset, value)?;
    }
    for address in [
        0x01e2_7120,
        0x01c1_0120,
        GPIO + 8,
        GPIO + 16,
        CARD_PIN + 8,
        CARD_PIN + 16,
        KEY_LATCH,
    ] {
        let _ = hook(
            cpu,
            HookType::MEM_WRITE,
            address,
            address,
            |cpu, _, address, width, value| {
                ensure!(width == 4, "invalid peripheral write width");
                external(cpu, address, u32::try_from(value)?)
            },
        )?;
    }
    let _ = hook(
        cpu,
        HookType::MEM_READ,
        RECEIVE,
        RECEIVE + 3,
        |cpu, _, address, width, _| {
            ensure!(
                address == RECEIVE
                    && width == 4
                    && cpu.reg_read(Arm::PC)? == 0xc00d_7acc
                    && current(cpu)? == 24,
                "unexpected I2C receive"
            );
            receive(cpu)
        },
    )?;
    let _ = watch(cpu, 0xc00b_ce90, check_dsp)?;
    let _ = watch(cpu, 0xc00d_7b74, request)?;
    let _ = watch(cpu, 0xc006_d428, |cpu| {
        let event = (
            current(cpu)?,
            u32::try_from(cpu.reg_read(Arm::R0)?)?,
            u32::try_from(cpu.reg_read(Arm::R1)?)?,
        );
        if cpu.get_data().devices.ticks <= 8 {
            cpu.get_data_mut().devices.events.push(event);
        }
        Ok(())
    })?;
    let _ = watch(cpu, 0xc018_b4e6, |cpu| {
        ensure!(current(cpu)? == 5, "expiry outside timer task");
        let tick = cpu.get_data().devices.ticks;
        let code = u32::try_from(cpu.reg_read(Arm::R0)?)?;
        let arg = u32::try_from(cpu.reg_read(Arm::R1)?)?;
        let devices = &mut cpu.get_data_mut().devices;
        devices.expiry = Some((tick, code, arg));
        // More than one timer may expire on a single tick.
        if code == 0xb3 {
            ensure!(
                devices.card.confirmation.replace(tick).is_none(),
                "duplicate unmount timer"
            );
        }
        Ok(())
    })?;
    let _ = watch(cpu, 0xc00d_9cbc, |cpu| {
        ensure!(current(cpu)? == 22, "keyboard initializer outside task 22");
        let devices = &mut cpu.get_data_mut().devices;
        ensure!(
            !devices.keyboard_ready && devices.ticks == 0,
            "unexpected keyboard initialization"
        );
        devices.keyboard_ready = true;
        Ok(())
    })?;
    Ok(())
}

fn external(cpu: &mut Cpu<'_>, address: u64, value: u32) -> Result<()> {
    match address {
        0x01e2_7120 | 0x01c1_0120 => {
            let base = address - 0x120;
            let modules = if address == 0x01e2_7120 {
                [12, 18]
            } else {
                [9, 15]
            };
            for module in modules {
                let requested = num(cpu, base + 0xa00 + 4 * module, 4)? & 63;
                ensure!(
                    matches!(requested, 0 | 2 | 3),
                    "unknown power state {requested}"
                );
                word(cpu, base + 0x800 + 4 * module, requested)?;
            }
        }
        KEY_LATCH => {
            let devices = &mut cpu.get_data_mut().devices;
            ensure!(
                value == KEY_BIT && !devices.latch_cleared,
                "unexpected keyboard latch clear"
            );
            devices.latch_cleared = true;
        }
        _ => {
            let enabled = num(cpu, address - 4, 4)?;
            word(cpu, address - 4, enabled & !value)?;
        }
    }
    Ok(())
}

/// Verify the three ARM copies before the guest reuses DSP shared memory.
fn check_dsp(cpu: &mut Cpu<'_>) -> Result<()> {
    ensure!(current(cpu)? == 15, "DSP copy outside task 15");
    for (destination, offset, length) in [
        (0x1180_0000, 0, 0x40000),
        (0x8000_0000, 0x40000, 0x20000),
        (0xc200_0000, 0x60000, 0xa0000),
    ] {
        ensure!(
            cpu.mem_read_as_vec(destination, length)?
                == cpu.mem_read_as_vec(DSP + offset, length)?,
            "DSP copy mismatch at {destination:#x}"
        );
    }
    let devices = &mut cpu.get_data_mut().devices;
    ensure!(!devices.dsp_copied, "repeated DSP copy");
    devices.dsp_copied = true;
    Ok(())
}

fn request(cpu: &mut Cpu<'_>) -> Result<()> {
    let id = cpu.reg_read(Arm::R0)?;
    let reg = u32::try_from(cpu.reg_read(Arm::R1)?)?;
    let size = u32::try_from(cpu.reg_read(Arm::R2)?)?;
    let sender = cpu.reg_read(Arm::R3)?;
    if id == 0x6b {
        ensure!(
            current(cpu)? == 3
                && sender == 3
                && size == 2
                && matches!(reg, 0x20 | 0x28 | 0x2a | 0x2c | 0x3a),
            "unexpected auxiliary I2C request"
        );
    } else {
        ensure!(
            id == 0x44 && current(cpu)? == 22 && sender == 22,
            "unexpected keyboard request"
        );
        cpu.get_data_mut().devices.requests.push((reg, size));
    }
    Ok(())
}

fn receive(cpu: &mut Cpu<'_>) -> Result<()> {
    // Background reads return zero. The key line goes high when the last
    // FIFO byte has been consumed, independently of the guest's UI state.
    let Some(byte) = cpu.get_data_mut().devices.scans.pop_front() else {
        return word(cpu, RECEIVE, 0);
    };
    word(cpu, RECEIVE, u32::from(byte))?;
    if cpu.get_data().devices.scans.is_empty() {
        let levels = num(cpu, GPIO, 4)?;
        word(cpu, GPIO, levels | KEY_BIT)?;
    }
    Ok(())
}

/// Leave the DSP unanswered. The guest timer expires on the 601st IRQ 75.
fn wait_for_dsp(cpu: &mut Cpu<'_>) -> Result<()> {
    for _ in 0..600 {
        irq::deliver(cpu, irq::DSP_TIMER)?;
    }
    let devices = &cpu.get_data().devices;
    ensure!(
        devices.events == [(1, 5, 0)] && !devices.keyboard_ready,
        "early DSP response"
    );
    irq::deliver(cpu, irq::DSP_TIMER)?;
    let devices = &mut cpu.get_data_mut().devices;
    ensure!(devices.expiry == Some((0, 0x56, 1)), "DSP timeout missing");
    devices.dsp_timeouts = 1;
    Ok(())
}

/// Resume App directly. The scheduler switches to the sleep task, where each
/// subsequent IRQ returns to the same instruction after runnable tasks yield.
pub(crate) fn start(cpu: &mut Cpu<'_>, factory: bool, reply: bool) -> Result<()> {
    let pc = cpu.reg_read(Arm::PC)?;
    ensure!(
        current(cpu)? == 16 && pc == 0xc00b_7f58,
        "expected App entry"
    );
    let reply = reply && !factory;
    run(cpu, pc | 1, SLEEP)?;
    ensure!(
        current(cpu)? == 2 && num(cpu, 0xc23e_576f, 1)? == 1,
        "expected sleep task"
    );
    ensure!(
        cpu.get_data().devices.dsp_copied != factory,
        "unexpected DSP copy state"
    );
    if reply {
        peer::exchange(cpu)?;
    } else if !factory {
        wait_for_dsp(cpu)?;
    }
    ensure!(
        cpu.get_data().devices.keyboard_ready && num(cpu, 0xc23e_5e8c, 1)? == 1,
        "keyboard startup missing"
    );
    irq::advance(cpu, 8)?;
    let mode = if factory { 11 } else { 1 };
    ensure!(
        cpu.get_data().devices.events
            == [
                (1, 5, 0),
                (1, 4, 0),
                (1, 3, 0),
                (1, 2, mode),
                (1, 1, mode),
                (1, 0, mode),
            ],
        "unexpected startup message sequence"
    );
    if factory {
        return Ok(());
    }
    if reply {
        peer::after_startup(cpu)?;
    }

    irq::advance(cpu, 1)?;
    ensure!(num(cpu, FS_STATE, 1)? == 0, "premature card mount");
    irq::advance(cpu, 1)?;
    ensure!(
        num(cpu, FS_STATE, 1)? == 2 && cpu.get_data().devices.card.identifications == 1,
        "SD mount missing at tick 10"
    );
    irq::advance(cpu, 99)?;
    ensure!(
        cpu.mem_read_as_vec(UI, 3)? == [5, 2, 7],
        "premature home screen"
    );
    irq::advance(cpu, 1)?;
    ensure!(
        matches!(cpu.get_data().devices.expiry, Some((110, 0x9a, _)))
            && cpu.mem_read_as_vec(UI, 3)? == [5, 3, 7],
        "home screen missing at tick 110"
    );
    if reply {
        peer::finish(cpu)?;
    }
    Ok(())
}

fn key_line_ready(cpu: &Cpu<'_>) -> Result<()> {
    ensure!(
        num(cpu, GPIO, 4)? & KEY_BIT != 0
            && num(cpu, GPIO + 12, 4)? & KEY_BIT != 0
            && cpu.get_data().devices.scans.is_empty(),
        "keyboard FIFO or GPIO not ready"
    );
    Ok(())
}

/// Send one active-low GPIO edge and supply a press and release over I²C.
pub(crate) fn scan(cpu: &mut Cpu<'_>, key: u8) -> Result<()> {
    ensure!(key < 0x70, "invalid key scan {key:#x}");
    key_line_ready(cpu)?;
    let devices = &mut cpu.get_data_mut().devices;
    devices.latch_cleared = false;
    devices.requests.clear();
    devices
        .scans
        .extend([0x40, 4, key, 0x7f, 0x7f, 0x7f, 0x7f, key | 0x80, 0x7f]);
    let levels = num(cpu, GPIO, 4)?;
    word(cpu, GPIO, levels & !KEY_BIT)?;
    word(cpu, KEY_LATCH, KEY_BIT)?;
    irq::deliver(cpu, irq::KEY)?;
    word(cpu, KEY_LATCH, 0)?;
    key_line_ready(cpu)?;
    let devices = &mut cpu.get_data_mut().devices;
    ensure!(devices.latch_cleared, "keyboard interrupt latch still set");
    ensure!(
        devices.requests == [(0x91, 1), (7, 1), (0x10, 1), (11, 4), (0x10, 1), (0x10, 1)],
        "unexpected keyboard I2C sequence"
    );
    devices.key_irqs = devices
        .key_irqs
        .checked_add(1)
        .context("keyboard IRQ counter overflow")?;
    Ok(())
}
