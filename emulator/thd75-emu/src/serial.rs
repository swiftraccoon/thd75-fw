// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Complete the guest's two outbound UART DMA channels in memory.
//! No host serial port, socket, or radio participates in the exchange.
use std::collections::VecDeque;

use anyhow::{Context, Result, ensure};
use unicorn_engine::HookType;

use crate::irq;
use crate::machine::{Cpu, current, hook, num, word};

const TRIGGER: u64 = 0x01c0_2010;
const PENDING: u64 = 0x01c0_2068;
const CLEAR: u64 = 0x01c0_2070;
const PARAM: u64 = 0x01c0_4000;
const STATUS: u64 = 0xc23d_8948;

struct Transfer {
    channel: u32,
    source: u64,
    // Snapshot the bytes when the guest requests a transfer. The guest
    // must keep this buffer intact until the completion interrupt.
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Output {
    pending: VecDeque<Transfer>,
    active: bool,
    counts: [u32; 2],
}

pub(crate) fn install(cpu: &mut Cpu<'_>) -> Result<()> {
    let _ = hook(
        cpu,
        HookType::MEM_WRITE,
        TRIGGER,
        TRIGGER,
        |cpu, _, _, width, value| {
            let (channel, source, target) = match value {
                0x200 => (9u32, 0xc3e2_0000, 0x01c4_2000),
                0x2000 => (13, 0xc3e3_0000, 0x01d0_c000),
                _ => return Ok(()),
            };
            ensure!(
                width == 4 && current(cpu)? == 7,
                "unexpected serial trigger"
            );
            let base = PARAM + u64::from(channel) * 32;
            let len = num(cpu, base + 28, 4)?;
            ensure!((1..=256).contains(&len), "invalid serial buffer length");
            let descriptor = [
                0x10_0000 | channel << 12,
                source,
                0x1_0001,
                target,
                1,
                0x1_ffff,
                1,
            ];
            for (i, expected) in descriptor.into_iter().enumerate() {
                ensure!(
                    num(cpu, base + i as u64 * 4, 4)? == expected,
                    "unexpected serial descriptor word {i}"
                );
            }
            let source = u64::from(source);
            let bytes = cpu.mem_read_as_vec(source, len as usize)?;
            let queue = &mut cpu.get_data_mut().output.pending;
            ensure!(
                queue.iter().all(|t| t.channel != channel),
                "duplicate UART request"
            );
            queue.push_back(Transfer {
                channel,
                source,
                bytes,
            });
            Ok(())
        },
    )?;
    let _ = hook(
        cpu,
        HookType::MEM_WRITE,
        CLEAR,
        CLEAR,
        |cpu, _, _, width, value| {
            // IRQ 11 and these registers are shared with the microphone
            // controller. Only acknowledge the two UART channel masks.
            if matches!(value, 0x200 | 0x2000) {
                let mask = u32::try_from(value)?;
                let pending = num(cpu, PENDING, 4)?;
                if pending & mask != 0 {
                    ensure!(width == 4 && pending == mask, "invalid serial completion");
                    word(cpu, PENDING, 0)?;
                }
            }
            Ok(())
        },
    )?;
    Ok(())
}

/// Hold queued output until the startup sequence ends. Service completions
/// only after the current interrupt has restored its interrupted context.
pub(crate) fn activate(cpu: &mut Cpu<'_>) -> Result<()> {
    cpu.get_data_mut().output.active = true;
    drain(cpu)?;
    ensure!(
        cpu.get_data().output.counts == [25 + u32::from(crate::fm_enabled(cpu)?), 1],
        "unexpected startup UART traffic"
    );
    Ok(())
}

/// Completing one transfer may queue another. Stop after 160 deliveries to
/// bound the work of a single guest action even if the guest keeps sending.
pub(crate) fn drain(cpu: &mut Cpu<'_>) -> Result<()> {
    if !cpu.get_data().output.active || cpu.get_data().output.pending.is_empty() {
        return Ok(());
    }
    for _ in 0..160 {
        let Some(t) = cpu.get_data_mut().output.pending.pop_front() else {
            break;
        };
        ensure!(
            cpu.mem_read_as_vec(t.source, t.bytes.len())? == t.bytes,
            "guest replaced pending serial bytes"
        );
        ensure!(num(cpu, PENDING, 4)? == 0, "busy DMA at UART completion");
        word(cpu, PENDING, 1 << t.channel)?;
        irq::deliver_one(cpu, 11)?;
        ensure!(
            num(cpu, PENDING, 4)? == 0,
            "serial DMA was not acknowledged"
        );
        let [channel9, channel13] = &mut cpu.get_data_mut().output.counts;
        let count = if t.channel == 13 { channel13 } else { channel9 };
        *count = count.checked_add(1).context("serial count overflow")?;
    }
    ensure!(
        cpu.get_data().output.pending.is_empty()
            && num(cpu, STATUS, 2)? == 0
            && num(cpu, STATUS + 252, 2)? == 0,
        "serial queue failed to drain"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{create, run};
    use crate::nor::{CAPACITY, Nor};
    use crate::peer;
    use unicorn_engine::{Prot, RegisterARM};

    #[test]
    fn shared_dma_acknowledges_only_the_pending_channel() -> Result<()> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.mem_map(0x1000, 4096, Prot::ALL)?;
        cpu.mem_map(0x01c0_2000, 4096, Prot::READ | Prot::WRITE)?;
        install(&mut cpu)?;
        let _ = peer::monitor_dma(&mut cpu)?;
        // A guest STR r0, [r1] exercises both hooks on the same bus write.
        word(&mut cpu, 0x1000, 0xe581_0000)?;
        cpu.reg_write(RegisterARM::R1, CLEAR)?;
        let microphone = 1 << 14;
        for channel in [9, 13] {
            let uart = 1 << channel;
            word(&mut cpu, PENDING, uart)?;
            cpu.reg_write(RegisterARM::R0, microphone)?;
            run(&mut cpu, 0x1000, 0x1004)?;
            assert_eq!(num(&cpu, PENDING, 4)?, uart);
            cpu.reg_write(RegisterARM::R0, u64::from(uart))?;
            run(&mut cpu, 0x1000, 0x1004)?;
            assert_eq!(num(&cpu, PENDING, 4)?, 0);
        }
        assert_eq!(cpu.get_data().devices.mic.transfers, 0);
        word(&mut cpu, PENDING, u32::try_from(microphone)?)?;
        run(&mut cpu, 0x1000, 0x1004)?;
        assert_eq!(u64::from(num(&cpu, PENDING, 4)?), microphone);
        cpu.reg_write(RegisterARM::R0, microphone)?;
        run(&mut cpu, 0x1000, 0x1004)?;
        assert_eq!(num(&cpu, PENDING, 4)?, 0);
        assert_eq!(cpu.get_data().devices.mic.transfers, 1);
        Ok(())
    }
}
