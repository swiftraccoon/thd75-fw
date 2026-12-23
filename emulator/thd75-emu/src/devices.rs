// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Application peripherals and startup through the stock DSP timeout.

use std::collections::VecDeque;

use anyhow::{Context, Result, ensure};
use unicorn_engine::{HookType, Prot, RegisterARM as Arm};

use crate::machine::{Cpu, current, hook, num, run, watch, word};
use crate::{card, irq, mic, peer};

// For the two receive paths, GPIO inputs 0.13 and 0.15 signal ready to
// V1.03 task 15 (0xC00D45FE). TIMER2 compare 2 drives the settling sequence.
pub(crate) const GPIO_IN: u64 = 0x01e2_6020;
const RX_READY: u32 = (1 << 13) | (1 << 15);
const TIMER2_COUNTER: u64 = 0x01f0_c010;
const TIMER2_PERIOD: u64 = 0x01f0_c018;
const TIMER2_COMPARE: u64 = 0x01f0_c068;
// Task 15 sets these bits at 0xC00D5618 and clears them via 0xC00D5644.
const RX_PENDING: u64 = 0xc23e_5d22;
const BAND_A: u32 = 1 << 11;
const BAND_A_B: u32 = BAND_A | (1 << 12);
const BROADCAST_FM: u32 = 1 << 13;

pub(crate) const DSP: u64 = 0x60e0_0000;
pub(crate) const GPIO: u64 = 0x01e2_6098;
pub(crate) const CARD_PIN: u64 = 0x01e2_60c0;
const KEY_LATCH: u64 = GPIO + 20;
const KEY_BIT: u32 = 128;
const RECEIVE: u64 = 0x01c2_2018;
pub(crate) const FS_STATE: u64 = 0xc23e_5b39;
const UI: u64 = 0xc23e_590c;
const SLEEP: u64 = 0xc00b_ea1a;

#[derive(Clone, Default)]
pub(crate) struct Devices {
    pub(crate) signals: std::collections::BTreeMap<u32, u8>,
    pub(crate) station_info: std::collections::BTreeMap<u32, (String, crate::Tone)>,
    pub(crate) signal_schedule: std::collections::BTreeMap<(u32, u32), crate::Station>,
    pub(crate) settle_until: u32,
    pub(crate) card: card::Card,
    pub(crate) peer: peer::Peer,
    pub(crate) mic: mic::Mic,
    pub(crate) delivery: Option<irq::Delivery>,
    #[cfg(test)]
    pub(crate) irq_counts: std::collections::BTreeMap<u32, u32>,
    pub(crate) ticks: u32,
    pub(crate) rtc_phase: Option<u32>,
    pub(crate) dsp_timeouts: u32,
    pub(crate) key_irqs: u32,
    dsp_copied: bool,
    pub(crate) dsp_writes: Vec<crate::dsp::Write>,
    events: Vec<(u32, u32, u32)>,
    expiry: Option<(u32, u32, u32)>,
    keyboard_ready: bool,
    scans: VecDeque<u8>,
    requests: Vec<(u32, u32)>,
    latch_cleared: bool,
    pub(crate) bank0: Edges,
    pub(crate) bank6: Edges,
}

#[derive(Clone, Default)]
pub(crate) struct Edges {
    pub(crate) rising: u32,
    pub(crate) falling: u32,
}

/// Supply peripherals at the scheduler's first App entry.
pub(crate) fn install(cpu: &mut Cpu<'_>, dsp: &[u8], disk: Option<Vec<u8>>) -> Result<()> {
    ensure!(dsp.len() == 0x10_0000, "unexpected DSP image size");
    cpu.mem_map(DSP, dsp.len() as u64, Prot::READ)?;
    cpu.mem_write(DSP, dsp)?;
    crate::dsp::observe(cpu)?;
    card::install(cpu, disk)?;
    irq::install(cpu)?;
    install_edges(cpu, GPIO_IN)?;
    install_edges(cpu, GPIO)?;
    crate::rtc::initialize(cpu)?;
    for address in [
        0x01e2_7120,
        0x01c1_0120,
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

/// The power and menu-cancel inputs share bank 0. Likewise the keypad
/// and encoder independently arm edges on bank 6. A write of
/// one sets or clears only those pins. Unicorn commits the raw write after
/// its callback, so return the accumulated masks when the ARM reads them.
fn install_edges(cpu: &mut Cpu<'_>, base: u64) -> Result<()> {
    let _ = hook(
        cpu,
        HookType::MEM_READ | HookType::MEM_WRITE,
        base + 4,
        base + 16,
        move |cpu, op, address, width, value| {
            let offset = address - base;
            ensure!(
                width == 4 && offset.is_multiple_of(4),
                "invalid GPIO edge register"
            );
            let devices = &mut cpu.get_data_mut().devices;
            let edges = if base == GPIO_IN {
                &mut devices.bank0
            } else {
                &mut devices.bank6
            };
            let mask = if offset <= 8 {
                &mut edges.rising
            } else {
                &mut edges.falling
            };
            if op == unicorn_engine::MemType::READ {
                let enabled = *mask;
                word(cpu, address, enabled)?;
            } else if matches!(offset, 4 | 12) {
                *mask |= u32::try_from(value)?;
            } else {
                *mask &= !u32::try_from(value)?;
            }
            Ok(())
        },
    )?;
    Ok(())
}

fn external(cpu: &mut Cpu<'_>, address: u64, value: u32) -> Result<()> {
    match address {
        0x01e2_7120 | 0x01c1_0120 => {
            let base = address - 0x120;
            // V1.03 requests PSC1 module 13 before initializing UART2.
            let modules: &[u64] = if address == 0x01e2_7120 {
                &[12, 13, 18]
            } else {
                &[9, 15]
            };
            for &module in modules {
                let requested = num(cpu, base + 0xa00 + 4 * module, 4)? & 63;
                ensure!(
                    matches!(requested, 0 | 2 | 3),
                    "unknown power state {requested}"
                );
                word(cpu, base + 0x800 + 4 * module, requested)?;
            }
        }
        KEY_LATCH => {
            ensure!(
                num(cpu, KEY_LATCH, 4)? == value,
                "wrong bank 6 interrupt latch"
            );
            let devices = &mut cpu.get_data_mut().devices;
            ensure!(!devices.latch_cleared, "duplicate bank 6 latch clear");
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
    for (destination, offset, length) in crate::dsp::COPIES {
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
    run_app(cpu, factory)?;
    let reply = reply && !factory;
    if reply {
        peer::exchange(cpu)?;
    } else if !factory {
        wait_for_dsp(cpu)?;
    }
    finish_startup(cpu, factory, reply)
}

// The disposable handshake uses the same task boundary, but gets its
// first publication from the interrupt path in the loaded DSP image.
pub(crate) fn run_app(cpu: &mut Cpu<'_>, factory: bool) -> Result<()> {
    let pc = cpu.reg_read(Arm::PC)?;
    ensure!(
        current(cpu)? == 16 && pc == 0xc00b_7f58,
        "expected App entry"
    );
    run(cpu, pc | 1, SLEEP)?;
    ensure!(
        current(cpu)? == 2 && num(cpu, 0xc23e_576f, 1)? == 1,
        "expected sleep task"
    );
    ensure!(
        cpu.get_data().devices.dsp_copied != factory,
        "unexpected DSP copy state"
    );
    Ok(())
}

fn finish_startup(cpu: &mut Cpu<'_>, factory: bool, reply: bool) -> Result<()> {
    finish_startup_with(cpu, factory, reply, peer::after_startup)
}

// Both routes must finish servicing the tick 8 commands before the
// card mount. The disposable handshake runs the loaded DSP for them.
pub(crate) fn finish_startup_with(
    cpu: &mut Cpu<'_>,
    factory: bool,
    reply: bool,
    after: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<()> {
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
        after(cpu)?;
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
        // Menu 700 adds FM to A+B (0x3800). Tuning B to WFM replaces
        // the second receiver (0x2800) and changes the startup exchange.
        let receivers = num(cpu, RX_PENDING, 2)? & (BAND_A_B | BROADCAST_FM);
        peer::finish(cpu, receivers == (BAND_A | BROADCAST_FM))?;
    }
    Ok(())
}

/// TIMER2 time since the last IRQ 76, in serial audio blocks. The guest
/// reprograms CMP2 more frequently when tuning than during steady reception.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AdcClock {
    counter: u32,
    elapsed: u32,
}

impl AdcClock {
    /// Advance half a millisecond. The caller delivers a due compare before
    /// the next DSP interrupt. A compare outside the timed loop, such as
    /// one during a panel retune, starts a new interval.
    pub(crate) fn advance(&mut self, cpu: &Cpu<'_>) -> Result<bool> {
        let counter = num(cpu, TIMER2_COUNTER, 4)?;
        if counter != self.counter {
            self.counter = counter;
            self.elapsed = 0;
        }
        let period = num(cpu, TIMER2_PERIOD, 4)?;
        let deadline = num(cpu, TIMER2_COMPARE, 4)?;
        let blocks = compare_blocks(counter, deadline, period)?;
        self.elapsed += 1;
        if self.elapsed < blocks {
            return Ok(false);
        }
        self.elapsed = 0;
        Ok(true)
    }
}

// V1.03 advances CMP0 by 928,000 counts per ARM tick and wraps both
// compares at PRD12. A 20-block tick gives 46,400 counts per bank.
fn compare_blocks(counter: u32, deadline: u32, period: u32) -> Result<u32> {
    const PER_BANK: u32 = 928_000 / crate::dsp::Block::BLOCKS_PER_TICK;
    ensure!(
        period == 9_280_000 && counter <= period && deadline <= period,
        "invalid TIMER2 counter {counter}, CMP2 {deadline}, PRD12 {period}"
    );
    let counts = if deadline > counter {
        deadline - counter
    } else {
        period - counter + deadline
    };
    ensure!(
        counts > 0 && counts.is_multiple_of(PER_BANK),
        "unexpected TIMER2 compare interval {counts}"
    );
    Ok(counts / PER_BANK)
}

#[test]
fn receiver_compare_preserves_short_deadlines_and_timer_wrap()
-> Result<(), Box<dyn std::error::Error>> {
    const PERIOD: u32 = 9_280_000;
    for millis in 1..=5 {
        let step = 92_800 * millis;
        assert_eq!(compare_blocks(0, step, PERIOD)?, 2 * millis);
        assert_eq!(
            compare_blocks(PERIOD - 92_800, step - 92_800, PERIOD)?,
            2 * millis
        );
    }
    assert_eq!(compare_blocks(PERIOD, 464_000, PERIOD)?, 10);
    assert!(compare_blocks(0, 92_801, PERIOD).is_err());
    assert!(compare_blocks(0, PERIOD + 1, PERIOD).is_err());
    assert!(compare_blocks(PERIOD + 1, 0, PERIOD).is_err());
    assert!(compare_blocks(0, 92_800, 0).is_err());
    Ok(())
}

#[test]
fn receiver_clock_follows_rearmed_deadlines_and_external_compares()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::nor::{CAPACITY, Nor};

    let mut cpu = crate::machine::create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
    cpu.mem_map(0x01f0_c000, 4096, Prot::READ | Prot::WRITE)?;
    word(&mut cpu, TIMER2_PERIOD, 9_280_000)?;
    let mut clock = AdcClock::default();
    // Match the first three intervals of a V1.03 cold start.
    for (counter, deadline, blocks) in [(0, 92_800, 2), (92_800, 185_600, 2), (185_600, 371_200, 4)]
    {
        word(&mut cpu, TIMER2_COUNTER, counter)?;
        word(&mut cpu, TIMER2_COMPARE, deadline)?;
        for n in 1..=blocks {
            assert_eq!(clock.advance(&cpu)?, n == blocks);
        }
    }

    // A panel action can deliver IRQ 76 outside the stream. Its new
    // interval starts with a fresh phase even across the timer wrap.
    word(&mut cpu, TIMER2_COUNTER, 371_200)?;
    word(&mut cpu, TIMER2_COMPARE, 464_000)?;
    assert!(!clock.advance(&cpu)?);
    word(&mut cpu, TIMER2_COUNTER, 9_187_200)?;
    word(&mut cpu, TIMER2_COMPARE, 371_200)?;
    for n in 1..=10 {
        assert_eq!(clock.advance(&cpu)?, n == 10);
    }
    Ok(())
}

/// Deliver a receiver timer match with the guest's programmed deadline.
pub(crate) fn compare(cpu: &mut Cpu<'_>) -> Result<()> {
    word(cpu, GPIO_IN, num(cpu, GPIO_IN, 4)? | RX_READY)?;
    word(cpu, TIMER2_COUNTER, num(cpu, TIMER2_COMPARE, 4)?)?;
    irq::deliver(cpu, 76)?;
    if !cpu.get_data().devices.peer.receivers_ready && num(cpu, RX_PENDING, 2)? & BAND_A_B == 0 {
        cpu.get_data_mut().devices.peer.receivers_ready = true;
    }
    Ok(())
}

/// Advance receiver work until the guest finishes tuning and updates the LCD.
/// The firmware owns the deadlines and flags.
pub(crate) fn settle(cpu: &mut Cpu<'_>) -> Result<()> {
    if !crate::serial::active(cpu) {
        return Ok(());
    }
    let mut compares = 0;
    let mut ticks = 0;
    loop {
        let pending = num(cpu, RX_PENDING, 2)?;
        if pending & BAND_A_B != 0 {
            // Both receivers take 16 compares at startup. Subsequent retunes
            // normally finish in 5–7. Bound a stalled peripheral or modified guest.
            ensure!(
                compares < 48,
                "receiver did not settle within 48 comparisons"
            );
            // A retune may arrive while the ARM's sleep request is
            // still in flight or after the DSP has entered Battery Saver.
            // Task 15 needs the audio interrupts that complete the
            // transition. Bound wake ticks separately because the
            // guest varies the number of compares while tuning.
            if cpu.get_data().dsp.is_some()
                && (num(cpu, 0x8000_012c, 1)? == 1 || num(cpu, 0x8000_0130, 1)? == 1)
            {
                ensure!(ticks < 48, "receiver did not wake within 48 ticks");
                irq::advance(cpu, 1)?;
                ticks += 1;
            } else {
                if crate::reception::active(cpu)? {
                    mic::drain(cpu, 255)?;
                }
                compare(cpu)?;
                compares += 1;
            }
        } else if pending & BROADCAST_FM != 0 {
            // WFM uses a system timer. Let the guest complete its wait
            // before another numeric entry can become a panel shortcut.
            ensure!(ticks < 120, "broadcast FM did not settle within 120 ticks");
            irq::advance(cpu, 1)?;
            ticks += 1;
        } else {
            return Ok(());
        }
    }
}

fn key_line_ready(cpu: &Cpu<'_>) -> Result<()> {
    ensure!(
        num(cpu, GPIO, 4)? & KEY_BIT != 0
            && cpu.get_data().devices.bank6.falling & KEY_BIT != 0
            && cpu.get_data().devices.scans.is_empty(),
        "keyboard FIFO or GPIO not ready"
    );
    Ok(())
}

/// Send one active-low GPIO edge and supply a press and release over I²C.
pub(crate) fn scan(cpu: &mut Cpu<'_>, key: u8) -> Result<()> {
    hold(cpu, key, 0)
}

pub(crate) fn hold(cpu: &mut Cpu<'_>, key: u8, ticks: u16) -> Result<()> {
    ensure!(key < 0x70, "invalid key scan {key:#x}");
    if ticks == 0 {
        return transitions(cpu, key, Some(key | 0x80));
    }
    transitions(cpu, key, None)?;
    key_interval(cpu, ticks)?;
    transitions(cpu, key | 0x80, None)
}

// Each pair of scan codes arrives in one keyboard interrupt. Reverse the
// release order so the first contact stays closed around the second.
pub(crate) fn chord(cpu: &mut Cpu<'_>, first: u8, second: u8, ticks: u16) -> Result<()> {
    transitions(cpu, first, Some(second))?;
    key_interval(cpu, ticks)?;
    transitions(cpu, second | 0x80, Some(first | 0x80))
}

fn key_interval(cpu: &mut Cpu<'_>, ticks: u16) -> Result<()> {
    for _ in 0..ticks {
        settle(cpu)?;
        irq::advance(cpu, 1)?;
    }
    Ok(())
}

pub(crate) fn front_interrupt(cpu: &mut Cpu<'_>, bit: u32) -> Result<()> {
    ensure!(num(cpu, KEY_LATCH, 4)? == 0, "busy bank 6 interrupt latch");
    cpu.get_data_mut().devices.latch_cleared = false;
    word(cpu, KEY_LATCH, bit)?;
    irq::deliver(cpu, irq::KEY)?;
    ensure!(
        cpu.get_data().devices.latch_cleared,
        "bank 6 interrupt latch still set"
    );
    word(cpu, KEY_LATCH, 0)
}

// The keyboard controller also reports a completed light transition.
// V1.03 dispatches status bit 3 at 0xC00BEFDC and consumes register
// 0x7B bit 2 at 0xC00BF19C. An outstanding transfer would leave the
// shutdown task waiting for the controller after storage has flushed.
pub(crate) fn acknowledge_light(cpu: &mut Cpu<'_>) -> Result<()> {
    const LIGHT_STATUS: u64 = 0xc23e_4cd0;
    if num(cpu, LIGHT_STATUS, 4)? & 0x1_0000 == 0 {
        return Ok(());
    }
    key_line_ready(cpu)?;
    let devices = &mut cpu.get_data_mut().devices;
    devices.requests.clear();
    devices.scans.extend([8, 4]);
    let levels = num(cpu, GPIO, 4)?;
    word(cpu, GPIO, levels & !KEY_BIT)?;
    front_interrupt(cpu, KEY_BIT)?;
    key_line_ready(cpu)?;
    ensure!(
        cpu.get_data().devices.requests == [(0x91, 1), (0x7b, 1)],
        "unexpected light completion sequence"
    );
    Ok(())
}

fn transitions(cpu: &mut Cpu<'_>, first: u8, second: Option<u8>) -> Result<()> {
    key_line_ready(cpu)?;
    let devices = &mut cpu.get_data_mut().devices;
    devices.requests.clear();
    devices
        .scans
        .extend([0x40, 4, first, 0x7f, 0x7f, 0x7f, 0x7f]);
    devices.scans.extend(second);
    devices.scans.push_back(0x7f);
    let levels = num(cpu, GPIO, 4)?;
    word(cpu, GPIO, levels & !KEY_BIT)?;
    front_interrupt(cpu, KEY_BIT)?;
    key_line_ready(cpu)?;
    let devices = &mut cpu.get_data_mut().devices;
    let expected = [(0x91, 1), (7, 1), (0x10, 1), (11, 4), (0x10, 1), (0x10, 1)];
    ensure!(
        devices.requests
            == expected
                .get(..5 + usize::from(second.is_some()))
                .context("invalid keyboard sequence length")?,
        "unexpected keyboard I2C sequence {:?}",
        devices.requests
    );
    devices.key_irqs = devices
        .key_irqs
        .checked_add(1)
        .context("keyboard IRQ counter overflow")?;
    Ok(())
}
