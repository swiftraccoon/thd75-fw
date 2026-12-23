// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Live mailbox service follows the branches executed by the guest.
//! Neither the order of ARM commands nor the block of a channel status
//! can be inferred from the startup trace once the operator is in control.

mod power;

use super::{Link, Signal, command, word};
use anyhow::{Context as _, Result, ensure};

const TX: u32 = 0x8000_0000;
const COUNTER: u32 = TX + 0x148;

impl Link {
    // The ARM owns command bytes and receiver configuration. Keep DSP
    // code, mailbox records and the service counters private to the DSP.
    fn import_live(&mut self, shared: &[u8], command: bool) -> Result<u32> {
        let prior = self.shared()?;
        ensure!(prior.len() == shared.len(), "short live DSP bank");
        let header = u32::from_le_bytes(*shared.first_chunk().context("missing live ARM header")?);
        ensure!(
            command == (header & 0x80 != 0),
            "inconsistent live ARM command"
        );
        // Most audio blocks have no ARM stores. Compare the whole bank
        // before falling back to checking ownership of individual bytes.
        if prior == shared {
            return Ok(header);
        }
        for (i, (&a, &b)) in prior
            .iter()
            .zip(shared)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
        {
            ensure!(
                (command && i < 20) || matches!(i, 0x12c..=0x12f|0x134..=0x13b|0x400..=0x14ff),
                "unexpected live ARM store at {i:#x} ({a:#x} -> {b:#x})"
            );
        }
        self.cpu
            .memory
            .bytes
            .get_mut(0x4_0000..0x6_0000)
            .context("missing DSP bank")?
            .copy_from_slice(shared);
        Ok(header)
    }

    pub(crate) fn live_frame(
        &mut self,
        shared: &[u8],
        input: &[u32; 144],
        command: bool,
        replies: u32,
    ) -> Result<[u32; 96]> {
        self.cpu.check_idle()?;
        let header = self.import_live(shared, command)?;
        let cpu = &mut self.cpu;
        cpu.begin_live_block()?;
        let services = word(&cpu.memory, COUNTER)?;
        ensure!(
            word(&cpu.memory, 0x1182_9d28)? == services,
            "live DSP service counter mismatch"
        );
        if command {
            let (handler, callback) = command::targets(header)?;
            cpu.receive_command(&self.post, header, handler, callback)?;
            cpu.command_signal = Some(Signal::Waiting);
        }
        let frame = cpu.transfer_frame(input)?;
        let prior = cpu.regs;
        let groups = cpu.progress.packets;
        let changes = cpu.memory.changes.len();
        let mut power = power::Power::dispatch(cpu, &self.startup, &self.post, frame.rx_link)?;
        let rx = cpu.service_frame(frame.rx_link)?;
        ensure!(cpu.bank(rx)? == *input, "wrong DSP receive buffer");
        if command {
            ensure!(
                cpu.command_signal == Some(Signal::Cleared)
                    && word(&cpu.memory, TX)? == header & !0x80
                    && word(&cpu.memory, 0x1182_9c60)? == header & !0x80,
                "DSP failed to acknowledge live ARM command"
            );
        }
        let queued = word(&cpu.memory, 0x1183_eb6c)?;
        if queued != 0 {
            cpu.until(0x8000_4640)?;
            cpu.deferred_post(&self.post, 1)?;
        }
        cpu.until(0x1181_4c1c)?;
        let mut channels = Vec::new();
        while !matches!(cpu.pc, 0x1181_4d10 | 0x1181_4d4c) {
            match cpu.pc {
                0x1182_34c0 => power.serial(cpu)?,
                0x1182_7a20 => cpu.receive_serial()?,
                0x1182_8720 => {
                    cpu.retire()?;
                    let channel = u8::try_from(cpu.regs.read(false, 4)?)?;
                    // Channel 2 is the reset notification, not a third
                    // receiver band. Keep the two-transition bound.
                    ensure!(
                        channel < 3 && channels.len() < 2,
                        "invalid DSP channel transition"
                    );
                    let value = cpu.post_transition(&self.post, channel)?;
                    channels.push([channel, value]);
                }
                _ => cpu.issue()?,
            }
        }
        power.finish_audio(cpu, frame.source)?;
        let batch = super::super::resume::live::Batch {
            replies,
            queued,
            groups,
            changes,
            power: power.posted,
            channels: &channels,
        };
        cpu.resume_live(&self.post, &prior, &batch)?;
        cpu.command_signal = None;
        cpu.resume_idle()?;
        ensure!(
            word(&cpu.memory, COUNTER)? == services.wrapping_add(1)
                && word(&cpu.memory, 0x1182_9d28)? == services.wrapping_add(1),
            "incomplete DSP service"
        );
        Ok(frame.output)
    }
}
