// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Model UART receive interrupts and transmit DMA entirely in memory.
//! No host serial port, socket, or radio participates in the exchange.

use std::collections::VecDeque;

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use unicorn_engine::HookType;

use crate::irq;
use crate::machine::{Cpu, current, hook, num, word};

const TRIGGER: u64 = 0x01c0_2010;
const PENDING: u64 = 0x01c0_2068;
const CLEAR: u64 = 0x01c0_2070;
const PARAM: u64 = 0x01c0_4000;
const STATUS: u64 = 0xc23d_8948;
const UART0: u32 = 0x01c4_2000;
const UART1: u32 = 0x01d0_c000;
const UART2: u32 = 0x01d0_d000;
const BUILT_IN_GPS: u64 = 0xc0c0_1100;
const HISTORY: usize = 4096;

mod controller;
pub(crate) mod gps;
mod input;

/// Activity since the most recent boot, including startup. The counters
/// describe completed guest transfers. No serial port or DSP hardware is used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Telemetry {
    /// Guest timer interrupts (IRQ 74), independent of wall-clock time.
    pub ticks: u32,
    /// Mailbox packets sent by the ARM and acknowledged by the selected DSP.
    pub dsp_sent: u32,
    /// DSP messages consumed by the ARM.
    pub dsp_replies: u32,
    /// Guest DSP startup timeouts.
    pub dsp_timeouts: u32,
    /// Most recent group 0 command 0x90 byte. Tone reports use other groups.
    pub dsp_last_status: Option<u8>,
    /// Raw ADC inputs on channels 6 and 7, in band A, band B order.
    pub receiver_samples: [u8; 2],
    /// Completed outbound DMA transfers, in UART0, UART1 order.
    pub uart_transfers: [u32; 2],
    /// Bytes sent by those transfers, in UART0, UART1 order.
    pub uart_bytes: [u64; 2],
    /// Bytes drained through the guest's receive rings, in UART0, UART1 order.
    pub uart_received: [u64; 2],
}

impl crate::Radio {
    /// Return the current boot's activity without advancing the guest.
    /// Both reply and firmware modes service outbound UART and DSP traffic.
    #[must_use]
    pub fn telemetry(&self) -> Telemetry {
        let state = self.cpu.get_data();
        Telemetry {
            ticks: state.devices.ticks,
            dsp_sent: state.devices.peer.sent,
            dsp_replies: state.devices.peer.replies,
            dsp_timeouts: state.devices.dsp_timeouts,
            dsp_last_status: state.devices.peer.last_status,
            receiver_samples: state.devices.peer.receiver_samples.unwrap_or_default(),
            uart_transfers: state.output.counts,
            uart_bytes: state.output.bytes,
            uart_received: state.output.received,
        }
    }

    /// Read the most recent 4096 completed transmit bytes from UART0 or
    /// UART1, oldest first, including startup traffic. This window resets
    /// on reboot and stays empty in timeout mode. The corresponding
    /// [byte counter](Telemetry::uart_bytes) tracks the untruncated length.
    ///
    /// # Errors
    ///
    /// Rejects ports outside 0 and 1.
    pub fn uart_output(&self, port: u8) -> Result<&[u8]> {
        self.cpu
            .get_data()
            .output
            .history
            .get(usize::from(port))
            .map(Vec::as_slice)
            .context("expected UART 0 or 1")
    }

    /// SHA-256 over every byte sent on this UART since boot, in completion
    /// order. Includes bytes that have left the [output window](Self::uart_output).
    /// Reading a digest leaves the running hash intact for the next transfer.
    ///
    /// # Errors
    ///
    /// Rejects ports outside 0 and 1.
    pub fn uart_digest(&self, port: u8) -> Result<[u8; 32]> {
        let stream = self
            .cpu
            .get_data()
            .output
            .streams
            .get(usize::from(port))
            .context("expected UART 0 or 1")?;
        Ok(stream.clone().finalize().into())
    }
}

#[derive(Clone)]
struct Transfer {
    channel: u32,
    source: u64,
    // Snapshot the bytes when the guest requests a transfer. The guest
    // must keep this buffer intact until the completion interrupt.
    bytes: Vec<u8>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Service {
    #[default]
    Held,
    UartOnly,
    UartAndDsp,
}

#[derive(Clone, Default)]
pub(crate) struct Output {
    pending: VecDeque<Transfer>,
    service: Service,
    counts: [u32; 2],
    bytes: [u64; 2],
    history: [Vec<u8>; 2],
    streams: [Sha256; 2],
    received: [u64; 2],
    input: input::Receiver,
    controller: controller::State,
    route: std::collections::BTreeMap<u32, gps::Position>,
}

pub(crate) fn install(cpu: &mut Cpu<'_>) -> Result<()> {
    // The ARM polls the line status at 0xC00EFAC6 before starting DMA.
    // Both the holding and shift registers are empty between transfers.
    // Leaving this at reset value zero costs 65,535 polls per packet.
    for (channel, base) in [(9, UART0), (13, UART1), (31, UART2)] {
        input::install(cpu, base)?;
        let status = u64::from(base) + 0x14;
        let _ = hook(
            cpu,
            HookType::MEM_READ,
            status,
            status,
            move |cpu, _, _, width, _| {
                ensure!(width == 4, "invalid UART status read");
                let busy = cpu
                    .get_data()
                    .output
                    .pending
                    .iter()
                    .any(|t| t.channel == channel);
                let ready = cpu.get_data().output.input.ready(base);
                word(cpu, status, u32::from(ready) | if busy { 0 } else { 0x60 })
            },
        )?;
    }
    let _ = hook(
        cpu,
        HookType::MEM_WRITE,
        TRIGGER,
        TRIGGER,
        |cpu, _, _, width, value| {
            let (channel, source, target) = match value {
                0x200 => (9u32, 0xc3e2_0000, UART0),
                0x2000 => (13, 0xc3e3_0000, UART1),
                0x8000_0000 => (31, 0xc3e4_0000, UART2),
                _ => return Ok(()),
            };
            ensure!(
                width == 4 && current(cpu)? == 7,
                "unexpected serial trigger"
            );
            let base = PARAM + u64::from(channel) * 32;
            let len = num(cpu, base + 28, 4)?;
            // H4 commands carry a four-byte header and up to 255 bytes.
            let limit = if target == UART2 { 259 } else { 256 };
            ensure!((1..=limit).contains(&len), "invalid serial buffer length");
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
            // controller. Only acknowledge the UART channel masks.
            if matches!(value, 0x200 | 0x2000 | 0x8000_0000) {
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
    cpu.get_data_mut().output.service = Service::UartAndDsp;
    irq::service(cpu)?;
    // Menu 400 controls whether task 17 starts the GPS on UART1.
    // UART0 must still drain the radio's startup commands in both cases.
    let [radio, gps] = cpu.get_data().output.counts;
    ensure!(
        radio > 0 && u32::from(gps > 0) == num(cpu, BUILT_IN_GPS, 1)?,
        "startup UART traffic disagrees with radio or GPS state"
    );
    Ok(())
}

pub(crate) fn active(cpu: &Cpu<'_>) -> bool {
    cpu.get_data().output.service != Service::Held
}

#[cfg(test)]
pub(crate) fn modeled_dsp(cpu: &Cpu<'_>) -> bool {
    service_dsp(cpu) && cpu.get_data().dsp.is_none()
}

pub(crate) fn service_dsp(cpu: &Cpu<'_>) -> bool {
    cpu.get_data().output.service == Service::UartAndDsp
}

// irq::service normally drains both UART and DSP queues after every IRQ.
// Keep both queues intact while a diagnostic runs the actual DSP. A
// sequence that also triggers a UART transfer needs a separate handoff.
pub(crate) fn defer(cpu: &mut Cpu<'_>, run: impl FnOnce(&mut Cpu<'_>) -> Result<()>) -> Result<()> {
    with_service(cpu, Service::Held, run)
}

// Receiver tuning still needs UART interrupts. Keep the ARM's DSP
// publications pending while collecting the guest's ADC level words.
pub(crate) fn defer_dsp(
    cpu: &mut Cpu<'_>,
    run: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<()> {
    with_service(cpu, Service::UartOnly, run)
}

fn with_service(
    cpu: &mut Cpu<'_>,
    service: Service,
    run: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<()> {
    let previous = std::mem::replace(&mut cpu.get_data_mut().output.service, service);
    let result = run(cpu);
    cpu.get_data_mut().output.service = previous;
    result?;
    ensure!(
        cpu.get_data().output.pending.is_empty(),
        "UART transfer pending after DSP diagnostic"
    );
    Ok(())
}

pub(crate) fn acknowledge(cpu: &mut Cpu<'_>) -> Result<bool> {
    if let Some(t) = cpu.get_data_mut().output.pending.pop_front() {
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
        if t.channel == 31 {
            controller::respond(cpu, &t.bytes)?;
            return Ok(true);
        }
        let output = &mut cpu.get_data_mut().output;
        let port = usize::from(t.channel == 13);
        let count = output.counts.get_mut(port).context("missing UART count")?;
        let bytes = output.bytes.get_mut(port).context("missing UART bytes")?;
        let history = output
            .history
            .get_mut(port)
            .context("missing UART history")?;
        let stream = output
            .streams
            .get_mut(port)
            .context("missing UART stream")?;
        *count = count.checked_add(1).context("serial count overflow")?;
        *bytes += u64::try_from(t.bytes.len())?;
        // Each DMA descriptor is at most 256 bytes. Bound storage even if
        // the radio is left running for many hours.
        let discard = (history.len() + t.bytes.len()).saturating_sub(HISTORY);
        drop(history.drain(..discard));
        history.extend_from_slice(&t.bytes);
        stream.update(t.bytes);
        return Ok(true);
    }
    ensure!(
        num(cpu, STATUS, 2)? == 0 && num(cpu, STATUS + 252, 2)? == 0,
        "serial queue failed to drain"
    );
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{create, run};
    use crate::nor::{CAPACITY, Nor};
    use crate::peer;
    use unicorn_engine::{Prot, RegisterARM};

    #[test]
    fn receiver_capture_holds_only_dsp_and_restores_service_on_error()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.get_data_mut().output.service = Service::UartAndDsp;
        let result = defer_dsp(&mut cpu, |cpu| {
            assert!(active(cpu), "UART service disabled during receiver capture");
            assert!(!modeled_dsp(cpu), "modeled DSP could consume a command");
            anyhow::bail!("interrupted capture")
        });
        assert_eq!(
            result.err().context("lost capture failure")?.to_string(),
            "interrupted capture"
        );
        assert!(modeled_dsp(&cpu), "modeled DSP still held after failure");
        Ok(())
    }

    #[test]
    fn deferred_irq_service_preserves_unexpected_uart_writes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.get_data_mut().output.service = Service::UartAndDsp;
        let result = defer(&mut cpu, |cpu| {
            ensure!(!active(cpu), "automatic service still active");
            cpu.get_data_mut().output.pending.push_back(Transfer {
                channel: 9,
                source: 0xc3e2_0000,
                bytes: vec![42],
            });
            irq::service(cpu)
        });
        assert_eq!(
            result
                .err()
                .context("ignored pending UART write")?
                .to_string(),
            "UART transfer pending after DSP diagnostic"
        );
        assert!(active(&cpu), "automatic service still deferred");
        let pending = &cpu.get_data().output.pending;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending.front().context("lost UART write")?.bytes, [42]);
        Ok(())
    }

    #[test]
    fn transmitter_status_is_independent_per_uart() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.mem_map(0x1000, 4096, Prot::ALL)?;
        cpu.mem_map(u64::from(UART0), 4096, Prot::READ | Prot::WRITE)?;
        cpu.mem_map(u64::from(UART1), 4096, Prot::READ | Prot::WRITE)?;
        install(&mut cpu)?;
        // LDR r0, [r1, #0x14] reads the line status as task 7 does.
        word(&mut cpu, 0x1000, 0xe591_0014)?;
        cpu.get_data_mut().output.pending.push_back(Transfer {
            channel: 9,
            source: 0xc3e2_0000,
            bytes: vec![0],
        });
        for (base, expected) in [(UART0, 0), (UART1, 0x60)] {
            cpu.reg_write(RegisterARM::R1, u64::from(base))?;
            run(&mut cpu, 0x1000, 0x1004)?;
            assert_eq!(cpu.reg_read(RegisterARM::R0)?, expected);
        }
        cpu.get_data_mut().output.pending.clear();
        cpu.reg_write(RegisterARM::R1, u64::from(UART0))?;
        run(&mut cpu, 0x1000, 0x1004)?;
        assert_eq!(cpu.reg_read(RegisterARM::R0)?, 0x60);
        Ok(())
    }

    #[test]
    fn shared_dma_acknowledges_only_the_pending_channel() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.mem_map(0x1000, 4096, Prot::ALL)?;
        cpu.mem_map(0x01c0_2000, 4096, Prot::READ | Prot::WRITE)?;
        install(&mut cpu)?;
        let _ = peer::monitor_dma(&mut cpu)?;
        // A guest STR r0, [r1] exercises both hooks on the same bus write.
        word(&mut cpu, 0x1000, 0xe581_0000)?;
        cpu.reg_write(RegisterARM::R1, CLEAR)?;
        let microphone = 1 << 14;
        for channel in [9, 13, 31] {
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
