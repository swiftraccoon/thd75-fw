// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! UART receive FIFOs. Each port has its own registered IRQ
//! and software ring. Only one FIFO is fed at a time on the guest thread.

use anyhow::{Context, Result, ensure};
use unicorn_engine::HookType;

use super::{UART0, UART1, UART2};
use crate::irq;
use crate::machine::{Cpu, hook, num, word};

// V1.03 handler 0xC00EFD48 appends at offset 12. The consumer at 0xC00EFEDA
// advances the other index and increments a separate wrap counter.
const RINGS: u64 = 0xc23c_62e8;
const CAPACITY: u32 = 1024;
const FIFO: usize = 16;
const IIR: u64 = 8;

#[derive(Clone, Default)]
pub(super) struct Receiver {
    base: u32,
    fifo: std::collections::VecDeque<u8>,
}

impl Receiver {
    pub(super) fn ready(&self, base: u32) -> bool {
        self.base == base && !self.fifo.is_empty()
    }

    fn interrupt(&self) -> u32 {
        // The stock FCR writes are 0x4F and 0x8F. Deliver short trailing
        // bursts as receive timeouts, without modeling UART bit times.
        let threshold = if self.base == UART0 { 4 } else { 8 };
        match self.fifo.len() {
            0 => 1,
            used if used < threshold => 12,
            _ => 4,
        }
    }
}

pub(super) fn install(cpu: &mut Cpu<'_>, base: u32) -> Result<()> {
    let address = u64::from(base);
    for register in [address, address + IIR] {
        let _ = hook(
            cpu,
            HookType::MEM_READ,
            register,
            register,
            move |cpu, _, reg, width, _| {
                let input = &mut cpu.get_data_mut().output.input;
                if input.base != base {
                    return Ok(());
                }
                ensure!(width == 4, "invalid UART receive read");
                let value = if reg == address {
                    u32::from(input.fifo.pop_front().context("UART receive FIFO empty")?)
                } else {
                    input.interrupt()
                };
                word(cpu, reg, value)
            },
        )?;
    }
    Ok(())
}

impl crate::Radio {
    /// Feed 1 to 256 raw bytes into a modeled UART with DSP service. Each
    /// burst raises IRQ 25 (UART0) or IRQ 53 (UART1). The guest reads the
    /// FIFO and drains its own 1024-byte ring. No host device is opened.
    /// Successful delivery says nothing about application-level acceptance.
    ///
    /// ```no_run
    /// # fn probe(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// let before = radio.telemetry().uart_received;
    /// radio.uart_receive(0, b"\r")?;
    /// assert_eq!(radio.telemetry().uart_received[0], before[0] + 1);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects unknown ports, invalid lengths and inactive receivers.
    /// Delivery errors can follow earlier bursts that the guest processed.
    pub fn uart_receive(&mut self, port: u8, bytes: &[u8]) -> Result<()> {
        feed(&mut self.cpu, port, bytes)
    }
}

pub(super) fn feed(cpu: &mut Cpu<'_>, port: u8, bytes: &[u8]) -> Result<()> {
    ensure!(
        (1..=256).contains(&bytes.len()),
        "expected 1–256 UART bytes"
    );
    let (base, source) = match port {
        0 => (UART0, 25),
        1 => (UART1, 53),
        _ => anyhow::bail!("expected UART 0 or 1"),
    };
    ensure!(super::active(cpu), "UART receive requires DSP service");
    let ring = RINGS + (12 + u64::from(CAPACITY)) * u64::from(port);
    for burst in bytes.chunks(FIFO) {
        receive(cpu, base, source, ring, burst)?;
        let count = cpu
            .get_data_mut()
            .output
            .received
            .get_mut(usize::from(port))
            .context("missing UART input count")?;
        *count = count
            .checked_add(u64::try_from(burst.len())?)
            .context("UART receive count overflow")?;
    }
    Ok(())
}

/// Only the internal controller can supply bytes to UART2. Its replies
/// already run inside the DMA service loop, so never recurse into it.
pub(super) fn controller(cpu: &mut Cpu<'_>, bytes: &[u8]) -> Result<()> {
    let ring = RINGS + 2 * (12 + u64::from(CAPACITY));
    for burst in bytes.chunks(FIFO) {
        receive(cpu, UART2, 61, ring, burst)?;
    }
    Ok(())
}

fn receive(cpu: &mut Cpu<'_>, base: u32, source: u32, ring: u64, burst: &[u8]) -> Result<()> {
    let address = u64::from(base);
    ensure!(
        num(cpu, address + 4, 4)? & 1 != 0 && num(cpu, address + 12, 4)? & 0x80 == 0,
        "UART receive interrupt disabled or divisor latch active"
    );
    let start = num(cpu, ring + 4, 2)?;
    let epoch = num(cpu, ring + 9, 1)?;
    ensure!(
        start < CAPACITY
            && num(cpu, ring + 6, 2)? == CAPACITY
            && num(cpu, ring + 2, 2)? == start
            && num(cpu, ring + 8, 1)? == epoch,
        "UART ring unavailable"
    );
    let input = &mut cpu.get_data_mut().output.input;
    ensure!(input.fifo.is_empty(), "previous UART input still pending");
    input.base = base;
    input.fifo.extend(burst);
    if base == UART2 {
        irq::deliver_one(cpu, source)?;
    } else {
        irq::deliver(cpu, source)?;
    }
    let input = &mut cpu.get_data_mut().output.input;
    ensure!(input.fifo.is_empty(), "UART interrupt left unread bytes");
    input.base = 0;

    // Completing the controller baud change reinitializes the guest
    // UART and clears its ring before the interrupt returns.
    if base == UART2 && burst == [4, 14, 4, 1, 0x36, 0xff, 0] {
        ensure!(
            num(cpu, ring, 4)? == 0
                && num(cpu, ring + 4, 2)? == 0
                && num(cpu, ring + 6, 2)? == CAPACITY
                && num(cpu, ring + 8, 2)? == 0,
            "controller baud change did not reset UART ring"
        );
        return Ok(());
    }

    let length = u32::try_from(burst.len())?;
    let end = (start + length) % CAPACITY;
    let wrap = (epoch + (start + length) / CAPACITY) & 0xff;
    ensure!(
        num(cpu, ring, 2)? == length
            && num(cpu, ring + 2, 2)? == end
            && num(cpu, ring + 4, 2)? == end
            && num(cpu, ring + 8, 1)? == wrap
            && num(cpu, ring + 9, 1)? == wrap,
        "guest did not drain UART ring"
    );
    for (i, &expected) in burst.iter().enumerate() {
        let offset = (start + u32::try_from(i)?) % CAPACITY;
        ensure!(
            num(cpu, ring + 12 + u64::from(offset), 1)? == u32::from(expected),
            "guest UART ring data mismatch"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{create, run};
    use crate::nor::{CAPACITY as NOR_CAPACITY, Nor};
    use crate::{DspMode, Images, Radio};
    use std::env;
    use std::path::PathBuf;
    use unicorn_engine::{Prot, RegisterARM};

    #[test]
    fn pending_data_and_timeout_are_port_specific() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = create(Nor::new(&[], vec![0xff; NOR_CAPACITY])?)?;
        cpu.mem_map(0x1000, 4096, Prot::ALL)?;
        for base in [UART0, UART1] {
            cpu.mem_map(u64::from(base), 4096, Prot::READ | Prot::WRITE)?;
        }
        super::super::install(&mut cpu)?;
        // Guest LDR r0, [r1]. Follow the order used by V1.03's FIFO loop.
        word(&mut cpu, 0x1000, 0xe591_0000)?;
        for (base, other, threshold) in [(UART0, UART1, 4), (UART1, UART0, 8)] {
            let input = &mut cpu.get_data_mut().output.input;
            input.base = base;
            input.fifo.extend(0..threshold);
            let mut read = |register: u32| -> Result<u64> {
                cpu.reg_write(RegisterARM::R1, u64::from(register))?;
                run(&mut cpu, 0x1000, 0x1004)?;
                Ok(cpu.reg_read(RegisterARM::R0)?)
            };
            assert_eq!(read(other + 0x14)?, 0x60);
            assert_eq!(read(base + 8)?, 4);
            assert_eq!(read(base + 0x14)?, 0x61);
            assert_eq!(read(base)?, 0);
            assert_eq!(read(base + 8)?, 12);
            for byte in 1..threshold {
                assert_eq!(read(base)?, u64::from(byte));
            }
            assert_eq!(read(base + 0x14)?, 0x60);
            assert_eq!(read(base + 8)?, 1);
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn receive_bursts_cross_both_guest_ring_boundaries() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Reply)?;
        let before = radio.telemetry();
        assert!(radio.uart_receive(0, &[]).is_err());
        assert!(radio.uart_receive(1, &[0; 257]).is_err());
        assert!(radio.uart_receive(2, &[0]).is_err());
        assert!(radio.uart_output(2).is_err());
        assert_eq!(radio.telemetry(), before);
        for (port, source) in [(0, 25), (1, 53)] {
            // Misalign the final FIFO with the end of the 1024-byte ring.
            radio.uart_receive(port, b"ID\r")?;
            for byte in [0, 0x55, 0, 0] {
                radio.uart_receive(port, &[byte; 256])?;
            }
            assert_eq!(
                radio.cpu.get_data().devices.irq_counts.get(&source),
                Some(&65)
            );
        }
        assert_eq!(radio.telemetry().uart_received, [1027, 1027]);
        assert_eq!(radio.telemetry().uart_bytes, before.uart_bytes);
        radio.reload()?;
        assert_eq!(radio.telemetry(), before);
        Ok(())
    }
}
