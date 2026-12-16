// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Keep Unicorn and its callbacks on one thread. No pointer to an outer
//! session is needed, even while the CPU is inside a peripheral callback.

use crate::{boot::BootTrace, card::Transfer, devices::Devices, display::Display, nor::Nor};
use anyhow::{Context, Result, ensure};
use unicorn_engine::{
    Arch, ArmCpuModel, HookType, MemType, Mode, RegisterARM as Reg, RegisterARMCP, UcHookId,
    Unicorn,
};

pub(crate) type Cpu<'a> = Unicorn<'a, State>;
pub(crate) const KERNEL: u64 = 0xc23e_189c;

pub(crate) struct State {
    pub(crate) nor: Nor,
    pub(crate) boot: BootTrace,
    pub(crate) devices: Devices,
    pub(crate) display: Display,
    pub(crate) output: crate::serial::Output,
    pub(crate) resets: Vec<u32>,
    pub(crate) delays: u64,
    // A saved Unicorn context belongs to exactly one live engine. A token
    // avoids relying on native handles, which can be reused after reset.
    pub(crate) generation: std::rc::Rc<()>,
    pub(crate) fault: Option<anyhow::Error>,
}

pub(crate) fn create(nor: Nor) -> Result<Cpu<'static>> {
    let mut cpu = Unicorn::new_with_data(
        Arch::ARM,
        Mode::ARM,
        State {
            nor,
            boot: BootTrace::default(),
            devices: Devices::default(),
            display: Display::default(),
            output: crate::serial::Output::default(),
            resets: Vec::new(),
            delays: 0,
            generation: std::rc::Rc::new(()),
            fault: None,
        },
    )?;
    cpu.ctl_set_cpu_model(ArmCpuModel::Model_926 as i32)?;
    Ok(cpu)
}

pub(crate) fn num(cpu: &Cpu<'_>, addr: u64, width: usize) -> Result<u32> {
    ensure!(
        matches!(width, 1 | 2 | 4),
        "unsupported {width}-byte register"
    );
    let mut buf = [0; 4];
    cpu.mem_read(
        addr,
        buf.get_mut(..width).context("register exceeds 32 bits")?,
    )
    .with_context(|| format!("read at {addr:#010x}"))?;
    Ok(u32::from_le_bytes(buf))
}

pub(crate) fn word(cpu: &mut Cpu<'_>, addr: u64, value: u32) -> Result<()> {
    cpu.mem_write(addr, &value.to_le_bytes())
        .with_context(|| format!("write at {addr:#010x}"))
}

pub(crate) fn current(cpu: &Cpu<'_>) -> Result<u32> {
    num(cpu, KERNEL + 12, 2)
}

pub(crate) fn cp15(cpu: &Cpu<'_>) -> Result<[u32; 3]> {
    let mut registers = [0; 3];
    for (value, crn) in registers.iter_mut().zip(1..=3) {
        let mut reg = RegisterARMCP {
            cp: 15,
            crn,
            is64: 0,
            sec: 0,
            crm: 0,
            opc1: 0,
            opc2: 0,
            val: 0,
        };
        cpu.reg_read_arm_coproc(&mut reg)?;
        *value = reg.val.try_into()?;
    }
    Ok(registers)
}

// Do not unwind through the native callback. Preserve the first error until
// control returns to the outer guest run, even if another device fires.
pub(crate) fn fail(cpu: &mut Cpu<'_>, error: anyhow::Error) {
    let _ = cpu.get_data_mut().fault.get_or_insert(error);
    let _ = cpu.emu_stop();
}

/// Observe one instruction. Unicorn owns the callback for the CPU lifetime.
/// Keep the ID only for observers removed before the end of the session.
pub(crate) fn watch(
    cpu: &mut Cpu<'_>,
    addr: u64,
    mut f: impl FnMut(&mut Cpu<'_>) -> Result<()> + 'static,
) -> Result<UcHookId> {
    Ok(cpu.add_code_hook(addr, addr, move |cpu, pc, _| {
        if let Err(error) = f(cpu) {
            fail(
                cpu,
                error.context(format!("instruction hook at {pc:#010x}")),
            );
        }
    })?)
}

/// Observe memory accesses in an inclusive address range. Like [`watch`],
/// dropping the returned ID leaves the callback installed.
pub(crate) fn hook(
    cpu: &mut Cpu<'_>,
    kind: HookType,
    begin: u64,
    end: u64,
    mut f: impl FnMut(&mut Cpu<'_>, MemType, u64, usize, i64) -> Result<()> + 'static,
) -> Result<UcHookId> {
    Ok(
        cpu.add_mem_hook(kind, begin, end, move |cpu, op, addr, width, value| {
            if let Err(error) = f(cpu, op, addr, width, value) {
                fail(cpu, error.context(format!("device hook at {addr:#010x}")));
                return false;
            }
            true
        })?,
    )
}

pub(crate) fn run(cpu: &mut Cpu<'_>, start: u64, stop: u64) -> Result<()> {
    // Odd entry points select Thumb. Use an instruction budget so scheduling
    // delays on the host cannot interrupt a valid factory initialization.
    // Unicorn reports success on budget exhaustion, so verify the stop PC.
    // The scheduler runs an entire 1,280-page configuration transfer
    // before returning from one keypad IRQ. The ordinary budget only
    // covers about 140 KiB of an export. Keep other operations bounded.
    let limit = match cpu.get_data().devices.card.transfer {
        Transfer::Idle => 30_000_000,
        Transfer::Config => 120_000_000,
        // Menu 812 parses and commits a UTF-16 list with 2,558 entries in
        // 390–420 million instructions during a single interrupt.
        Transfer::RepeaterList => 600_000_000,
    };
    let result = cpu.emu_start(start, stop, 0, limit);
    if let Some(fault) = cpu.get_data_mut().fault.take() {
        return Err(fault);
    }
    let pc = cpu.reg_read(Reg::PC)?;
    result.with_context(|| format!("guest {start:#010x} to {stop:#010x} failed at {pc:#010x}"))?;
    ensure!(
        pc == stop,
        "guest stopped at {pc:#010x}, expected {stop:#010x} from {start:#010x}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nor::CAPACITY;
    use unicorn_engine::Prot;

    #[test]
    fn arm_thumb_and_context_roundtrip() -> Result<()> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.mem_map(0x1000, 4096, Prot::ALL)?;
        // Synthetic MOV R0,#42 (ARM), ADDS R0,#1 (Thumb).
        cpu.mem_write(0x1000, &[42, 0, 0xa0, 0xe3, 1, 0x30])?;
        run(&mut cpu, 0x1000, 0x1004)?;
        assert_eq!(cpu.reg_read(Reg::R0)?, 42);
        let saved = cpu.context_init()?;
        run(&mut cpu, 0x1005, 0x1006)?;
        assert_eq!(cpu.reg_read(Reg::R0)?, 43);
        word(&mut cpu, 0x1100, 0x1234)?;
        cpu.context_restore(&saved)?;
        assert_eq!(cpu.reg_read(Reg::R0)?, 42);
        assert_eq!(num(&cpu, 0x1100, 2)?, 0x1234);
        assert!(num(&cpu, 0x1100, 8).is_err());
        Ok(())
    }

    #[test]
    fn stop_surfaces_callback_cause() -> Result<()> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.mem_map(0x1000, 4096, Prot::ALL)?;
        let _ = watch(&mut cpu, 0x1000, |_| anyhow::bail!("test stop"))?;
        let err = run(&mut cpu, 0x1000, 0x1004)
            .err()
            .context("callback error lost")?;
        assert_eq!(err.root_cause().to_string(), "test stop");
        Ok(())
    }
}
