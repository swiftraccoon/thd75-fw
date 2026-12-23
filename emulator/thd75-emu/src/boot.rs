// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Normal boot from the supplied Boot Program through application reset.
//!
//! Only peripheral responses are simulated. The guest tests DDR, selects
//! and copies the installed application, and executes the final branch.

use anyhow::{Result, ensure};
use unicorn_engine::{HookType, MemType, Prot, RegisterARM as Arm, UcHookId};

use crate::images::digest;
use crate::machine::{Cpu, cp15, hook, num, run, watch, word};
use crate::nor;

const ROM: u64 = 0x6000_0000;
const SOURCE: u64 = 0x6020_0000;
const DDR: u64 = 0xc000_0000;
const COPY_SIZE: u64 = 0x30_0000;
const CODE_SIZE: u64 = 0x28_0000;
const BRANCH: u64 = 0x6000_a920;
const DATA_INIT: u64 = 0xc018_0c28;
const READY: u64 = 0x01e2_c000;
const SELECTOR: u64 = 0xffff_1ffb;
const SITES: [u64; 8] = [
    0x6000_0100,
    0x6000_a4c0,
    0x6000_b434,
    0x6000_b694,
    0x6000_a824,
    0x6000_a928,
    0x6000_a88c,
    0x6000_a8c8,
];

fn status_writes(input: u8) -> [(u64, u64, i64); 4] {
    [
        (0x6000_a834, SELECTOR, 0),
        (0x6000_a76c, SELECTOR + 3, i64::from(input)),
        (0x6000_a860, SELECTOR + 4, 0),
        (0x6000_a864, SELECTOR + 2, 255),
    ]
}

#[derive(Clone, Default)]
pub(crate) struct BootTrace {
    input: u8,
    sites: usize,
    statuses: usize,
    wrote_zero: bool,
    checked_markers: bool,
    entered: bool,
}

impl BootTrace {
    fn visit(&mut self, address: u64) -> Result<()> {
        ensure!(
            SITES.get(self.sites) == Some(&address),
            "unexpected boot path at {address:#x}"
        );
        self.sites += 1;
        Ok(())
    }

    fn status(&mut self, pc: u64, address: u64, width: usize, value: i64) -> Result<()> {
        ensure!(
            width == 1
                && status_writes(self.input).get(self.statuses) == Some(&(pc, address, value)),
            "unexpected boot status write at {pc:#x}"
        );
        self.statuses += 1;
        Ok(())
    }

    fn check_copy(&self) -> Result<()> {
        ensure!(
            self.sites == SITES.len()
                && self.statuses == status_writes(self.input).len()
                && self.wrote_zero
                && self.checked_markers,
            "incomplete normal boot trace"
        );
        Ok(())
    }
}

fn transition(cpu: &mut Cpu<'_>, _: MemType, address: u64, width: usize, value: i64) -> Result<()> {
    ensure!(width == 4 && value == 1, "unexpected module transition");
    let base = address - 0x120;
    for module in 0..32 {
        let requested = num(cpu, base + 0xa00 + 4 * module, 4)? & 63;
        word(cpu, base + 0x800 + 4 * module, requested)?;
    }
    Ok(())
}

fn before_copy(cpu: &mut Cpu<'_>) -> Result<()> {
    ensure!(
        cpu.reg_read(Arm::R0)? == DDR
            && cpu.reg_read(Arm::R1)? == SOURCE
            && cpu.reg_read(Arm::R2)? == COPY_SIZE,
        "unexpected boot copy arguments"
    );
    // Read all 27 test patterns from the user's own program while they
    // are still visible in DDR. The application copy overwrites several.
    for entry in (ROM + 0xb5bc..ROM + 0xb694).step_by(8) {
        let address = u64::from(num(cpu, entry, 4)?);
        let expected = num(cpu, entry + 4, 2)?;
        let width = num(cpu, entry + 6, 2)? as usize;
        ensure!(
            (DDR..DDR + 0x400_0000).contains(&address) && matches!(width, 1 | 2),
            "invalid boot test entry at {entry:#x}"
        );
        ensure!(
            num(cpu, address, width)? == expected,
            "DDR test at {address:#x}"
        );
    }
    cpu.get_data_mut().boot.checked_markers = true;
    Ok(())
}

fn application_entry(cpu: &mut Cpu<'_>) -> Result<()> {
    ensure!(
        cpu.reg_read(Arm::SP)? == 0xffff_0608
            && cpu.reg_read(Arm::LR)? == BRANCH + 4
            && cpu.reg_read(Arm::CPSR)? == 0x6000_01d3,
        "unexpected register state at the application reset vector"
    );
    ensure!(
        cp15(cpu)? == [0x5107d, 0x8001_0000, 0x5555_5555],
        "unexpected CP15 state at application entry"
    );
    ensure!(
        digest(&cpu.mem_read_as_vec(0x8001_0000, 0x4000)?)
            == "150df1463f91429c6ec7b26facabc31ad66c9a5754bbd60fc39f28de3596cc51",
        "boot page table mismatch"
    );
    cpu.get_data_mut().boot.entered = true;
    Ok(())
}

fn observe(cpu: &mut Cpu<'_>) -> Result<Vec<UcHookId>> {
    let mut hooks = Vec::new();
    for address in [0x01c1_0120, 0x01e2_7120] {
        hooks.push(hook(
            cpu,
            HookType::MEM_WRITE,
            address,
            address,
            transition,
        )?);
    }
    hooks.push(hook(
        cpu,
        HookType::MEM_READ,
        READY,
        READY,
        |cpu, _, _, width, _| {
            ensure!(width == 4, "unexpected power status read width");
            let status = num(cpu, READY, 4)?;
            word(cpu, READY, status | 0x8000)
        },
    )?);
    hooks.push(hook(
        cpu,
        HookType::MEM_WRITE,
        SELECTOR,
        SELECTOR + 4,
        |cpu, _, address, width, value| {
            let pc = cpu.reg_read(Arm::PC)?;
            cpu.get_data_mut().boot.status(pc, address, width, value)
        },
    )?);
    // The last controller table pair is zero. Allow only the observed
    // single store to page zero, then remove the page before application entry.
    hooks.push(hook(
        cpu,
        HookType::MEM_READ | HookType::MEM_WRITE,
        0,
        4095,
        |cpu, kind, address, width, value| {
            ensure!(
                (kind, address, width, value) == (MemType::WRITE, 0, 4, 0)
                    && cpu.reg_read(Arm::PC)? == 0x6000_a784
                    && !cpu.get_data().boot.wrote_zero,
                "unexpected page zero access"
            );
            cpu.get_data_mut().boot.wrote_zero = true;
            Ok(())
        },
    )?);
    // Include the alternate route as a negative control.
    for site in SITES.into_iter().chain([0x6000_a86c]) {
        hooks.push(watch(cpu, site, move |cpu| {
            cpu.get_data_mut().boot.visit(site)
        })?);
    }
    hooks.push(watch(cpu, 0x6000_a91c, before_copy)?);
    Ok(hooks)
}

/// Leave the CPU at the application data initializer with settings MMIO active.
pub(crate) fn handoff(
    cpu: &mut Cpu<'_>,
    program: &[u8],
    installed: &[u8],
    input: u8,
) -> Result<()> {
    ensure!(program.len() == 0x2_0000, "invalid boot sector size");
    ensure!(
        installed.len() == usize::try_from(COPY_SIZE)?,
        "invalid installed image size"
    );
    let rw = Prot::READ | Prot::WRITE;
    let rx = Prot::READ | Prot::EXEC;
    cpu.mem_protect(DDR, CODE_SIZE, rw)?;
    cpu.mem_write(DDR, &vec![0; installed.len()])?;
    for address in [0, 0x6800_0000, 0xb000_0000] {
        cpu.mem_map(address, 4096, rw)?;
    }
    cpu.mem_map(ROM, program.len() as u64, rx)?;
    cpu.mem_write(ROM, program)?;
    cpu.mem_map(SOURCE, COPY_SIZE, Prot::READ)?;
    cpu.mem_write(SOURCE, installed)?;

    cpu.get_data_mut().boot.input = input;
    let hooks = observe(cpu)?;
    run(cpu, ROM + 4, BRANCH)?;
    cpu.get_data().boot.check_copy()?;
    ensure!(
        cpu.mem_read_as_vec(DDR, installed.len())? == installed,
        "guest boot copy differs from installed application"
    );
    ensure!(
        cpu.mem_read_as_vec(SELECTOR, 5)? == [0, 0, 255, input, 0],
        "unexpected boot status bytes"
    );
    for id in hooks {
        cpu.remove_hook(id)?;
    }
    cpu.mem_unmap(0, 4096)?;
    cpu.mem_protect(DDR, CODE_SIZE, rx)?;
    let entry = watch(cpu, DDR, application_entry)?;
    run(cpu, BRANCH, DATA_INIT)?;
    cpu.remove_hook(entry)?;
    ensure!(cpu.get_data().boot.entered, "missing application entry");
    ensure!(
        cpu.mem_read_as_vec(ROM, program.len())? == program,
        "boot ROM changed"
    );
    cpu.mem_unmap(ROM, program.len() as u64)?;
    nor::attach(cpu)?;
    for (address, value) in [(0xc080_0000, 2), (0xc100_0000, 4), (0xc200_0000, 8)] {
        ensure!(
            num(cpu, address, 2)? == value,
            "missing DDR marker at {address:#x}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_trace_checks_selected_input() -> Result<(), Box<dyn std::error::Error>> {
        let mut trace = BootTrace {
            input: 12,
            ..BootTrace::default()
        };
        trace.status(0x6000_a834, SELECTOR, 1, 0)?;
        assert!(
            trace.status(0x6000_a76c, SELECTOR + 3, 1, 0).is_err(),
            "accepted the default input"
        );
        Ok(trace.status(0x6000_a76c, SELECTOR + 3, 1, 12)?)
    }

    #[test]
    fn boot_trace_requires_order_and_explicit_status_writes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut trace = BootTrace::default();
        assert!(trace.visit(0x6000_a86c).is_err());
        assert!(trace.visit(SITES[1]).is_err());
        for address in SITES {
            trace.visit(address)?;
        }
        assert!(trace.visit(SITES[0]).is_err());
        assert!(trace.status(status_writes(0)[0].0, SELECTOR, 4, 0).is_err());
        for (pc, address, value) in status_writes(0) {
            trace.status(pc, address, 1, value)?;
        }
        assert!(trace.check_copy().is_err());
        trace.wrote_zero = true;
        assert!(trace.check_copy().is_err());
        trace.checked_markers = true;
        Ok(trace.check_copy()?)
    }
}
