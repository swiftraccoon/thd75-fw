// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Present one interrupt to the ARM926 and run its high vector through return.

use anyhow::{Context, Result, ensure};
use unicorn_engine::{HookType, Prot, RegisterARM as Arm};

use crate::machine::{Cpu, KERNEL, current, hook, num, run, watch, word};

const SOURCE: u64 = 0xfffe_e904;
const ACK: u64 = 0xfffe_e024;
const VECTOR: u64 = 0xffff_0018;
const DEPTH: u64 = KERNEL + 5;
const TICK: u32 = 74;
pub(crate) const KEY: u32 = 48;
pub(crate) const CARD: u32 = 50;
pub(crate) const DSP_TIMER: u32 = 75;
const HANDLERS: &[(u32, u32)] = &[
    (11, 0xc010_0e55),
    (19, 0xc019_0d9d),
    (25, 0xc00e_fbfd),
    (29, 0xc00b_d285),
    (30, 0xc00b_d221),
    (42, 0xc00c_3759),
    (53, 0xc00e_fc1d),
    (61, 0xc00e_fc3d),
    (76, 0xc018_b5c1),
    (79, 0xc018_b5d7),
    (KEY, 0xc00c_3795),
    (CARD, 0xc00c_37a9),
    (TICK, 0xc018_b569),
    (DSP_TIMER, 0xc018_b595),
];

#[derive(Clone)]
pub(crate) struct Delivery {
    source: u32,
    entered: bool,
    first_ack: Option<u32>,
}

pub(crate) fn install(cpu: &mut Cpu<'_>) -> Result<()> {
    ensure!(
        cpu.mem_read_as_vec(0xffff_0000, 64)? == cpu.mem_read_as_vec(0xc000_0000, 64)?,
        "application vectors differ from high vectors"
    );
    cpu.mem_protect(0xffff_0000, 4096, Prot::ALL)?;
    let _ = hook(
        cpu,
        HookType::MEM_WRITE,
        ACK,
        ACK,
        |cpu, _, _, width, value| {
            ensure!(width == 4, "unexpected interrupt ACK width");
            // The scheduler can acknowledge other sources before this IRQ returns.
            if let Some(delivery) = &mut cpu.get_data_mut().devices.delivery {
                let _ = delivery.first_ack.get_or_insert(u32::try_from(value)?);
            }
            Ok(())
        },
    )?;
    for &(source, entry) in HANDLERS {
        let _ = watch(cpu, u64::from(entry & !1), move |cpu| {
            ensure!(num(cpu, DEPTH, 1)? == 1, "invalid IRQ depth");
            let delivery = cpu
                .get_data_mut()
                .devices
                .delivery
                .as_mut()
                .context("unrequested IRQ handler")?;
            ensure!(
                delivery.source == source && !delivery.entered,
                "unexpected IRQ handler {source}"
            );
            delivery.entered = true;
            Ok(())
        })?;
    }
    Ok(())
}

fn registers(cpu: &Cpu<'_>) -> Result<[u64; 17]> {
    let mut values = [0; 17];
    let regs = [
        Arm::R0,
        Arm::R1,
        Arm::R2,
        Arm::R3,
        Arm::R4,
        Arm::R5,
        Arm::R6,
        Arm::R7,
        Arm::R8,
        Arm::R9,
        Arm::R10,
        Arm::R11,
        Arm::R12,
        Arm::SP,
        Arm::LR,
        Arm::PC,
        Arm::CPSR,
    ];
    for (value, register) in values.iter_mut().zip(regs) {
        *value = cpu.reg_read(register)?;
    }
    Ok(values)
}

pub(crate) fn deliver(cpu: &mut Cpu<'_>, source: u32) -> Result<()> {
    deliver_one(cpu, source)?;
    service(cpu)
}

/// IRQ 29 can queue UART work and IRQ 11 can queue DSP work. Complete only
/// after interrupt return and bound feedback without recursively delivering.
pub(crate) fn service(cpu: &mut Cpu<'_>) -> Result<()> {
    if !crate::serial::active(cpu) {
        return Ok(());
    }
    // V1.03 initializes the internal controller with 197 consecutive
    // UART2 transfers before the next tick. Bound the entire exchange.
    for _ in 0..256 {
        if crate::serial::service_dsp(cpu) && crate::peer::pending(cpu)? {
            if cpu.get_data().dsp.is_some() {
                crate::peer::live::command(cpu)?;
            } else {
                crate::peer::acknowledge(cpu)?;
            }
        } else if !crate::serial::acknowledge(cpu)? {
            return Ok(());
        }
    }
    anyhow::bail!("DSP or UART queue failed to drain")
}

pub(crate) fn deliver_one(cpu: &mut Cpu<'_>, source: u32) -> Result<()> {
    let task = current(cpu)?;
    let before = registers(cpu)?;
    let [.., pc, cpsr] = before;
    ensure!(
        cpsr & 0xbf == 0x3f,
        "IRQ {source} outside interruptible Thumb system mode"
    );
    ensure!(
        num(cpu, DEPTH, 1)? == 0 && cpu.get_data().devices.delivery.is_none(),
        "nested IRQ"
    );
    let (_, entry) = HANDLERS
        .iter()
        .find(|(id, _)| *id == source)
        .context("unsupported IRQ")?;
    let node = u64::from(num(cpu, 0xc24a_0834 + 16 * u64::from(source) + 8, 4)?);
    ensure!(
        num(cpu, node + 10, 2)? == source && num(cpu, node + 12, 4)? == *entry,
        "IRQ {source} registration mismatch"
    );

    cpu.get_data_mut().devices.delivery = Some(Delivery {
        source,
        entered: false,
        first_ack: None,
    });
    word(cpu, SOURCE, source)?;
    // Enter IRQ mode before setting the banked registers. The interrupted PC
    // is even, and SPSR retains its Thumb bit for the guest exception return.
    cpu.reg_write(Arm::CPSR, (cpsr & !63) | 0x92)?;
    ensure!(
        cpu.reg_read(Arm::SP)? == 0xc24a_23e0,
        "unexpected banked IRQ stack"
    );
    cpu.reg_write(Arm::SPSR, cpsr)?;
    cpu.reg_write(Arm::LR, pc + 4)?;
    run(cpu, VECTOR, pc).with_context(|| format!("executing IRQ {source}"))?;
    let delivery = cpu
        .get_data_mut()
        .devices
        .delivery
        .take()
        .context("missing IRQ state")?;
    ensure!(
        delivery.entered && delivery.first_ack == Some(source),
        "IRQ {source} did not enter and acknowledge its registered handler"
    );
    ensure!(
        before == registers(cpu)?,
        "IRQ {source} changed the interrupted registers"
    );
    ensure!(
        current(cpu)? == task && num(cpu, DEPTH, 1)? == 0,
        "IRQ {source} failed to resume task {task}"
    );
    word(cpu, SOURCE, 0x8000_0000)?;
    #[cfg(test)]
    {
        *cpu.get_data_mut()
            .devices
            .irq_counts
            .entry(source)
            .or_default() += 1;
    }
    Ok(())
}

pub(crate) fn advance(cpu: &mut Cpu<'_>, count: u32) -> Result<()> {
    for _ in 0..count {
        if cpu.get_data().dsp.is_some() && crate::serial::active(cpu) {
            crate::peer::live::advance(cpu, true)?;
        } else {
            crate::reception::tick(cpu)?;
            timer(cpu)?;
        }
    }
    Ok(())
}

// The microphone path supplies its own sample compares.
pub(crate) fn system_tick(cpu: &mut Cpu<'_>) -> Result<()> {
    if cpu.get_data().dsp.is_some() && crate::serial::active(cpu) {
        return crate::peer::live::advance(cpu, false);
    }
    timer(cpu)
}

pub(crate) fn timer(cpu: &mut Cpu<'_>) -> Result<()> {
    let ticks = &mut cpu.get_data_mut().devices.ticks;
    *ticks = ticks.checked_add(1).context("timer overflow")?;
    crate::reception::scheduled(cpu);
    crate::rtc::tick(cpu)?;
    deliver(cpu, TICK)?;
    // V1.03 registers timer 5 at 0xC006CEF4 to wake sleeping tasks
    // (0xC0052962). The controller teardown at 0xC00C3C44 waits on
    // this queue. A tick on timer 0 alone never wakes its worker.
    if num(cpu, KERNEL + 8, 4)? != 0 && num(cpu, 0xc23e_3388, 1)? & 0x20 != 0 {
        deliver(cpu, 79)?;
    }
    crate::serial::gps::scheduled(cpu)?;
    crate::reception::detect_tones(cpu)
}
