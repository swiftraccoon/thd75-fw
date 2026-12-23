// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Shared bank-0 GPIO input helpers for the power, PTT and menu-cancel edges.

use anyhow::{Result, ensure};
use unicorn_engine::RegisterARM as Arm;

use crate::devices;
use crate::machine::{Cpu, KERNEL, current, num};

/// Interrupt number shared by bank-0 GPIO edges.
pub(crate) const SHARED_IRQ: u32 = 42;

/// Low half of the shared bank-0 interrupt latch at `GPIO_IN + 20`.
/// Only the low half belongs to bank 0. Preserve the upper half when restoring.
pub(crate) const SHARED_LATCH: u64 = devices::GPIO_IN + 20;

/// Check the IRQ delivery preconditions that do not depend on the pin.
pub(crate) fn preflight_irq(cpu: &Cpu<'_>, source: u32) -> Result<()> {
    let cpsr = cpu.reg_read(Arm::CPSR)?;
    ensure!(
        cpsr & 0xbf == 0x3f,
        "IRQ {source} outside interruptible Thumb system mode"
    );
    ensure!(cpu.get_data().devices.delivery.is_none(), "nested IRQ");
    ensure!(num(cpu, KERNEL + 5, 1)? == 0, "nested IRQ");
    let _ = current(cpu)?;
    Ok(())
}

/// Combine an operation result with a cleanup result, preserving both errors.
pub(crate) fn combine(outcome: Result<()>, cleanup: Result<()>, label: &str) -> Result<()> {
    match (outcome, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(cleanup.context(format!("{label} after {error:#}"))),
    }
}
