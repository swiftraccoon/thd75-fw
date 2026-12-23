// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 DSP execution, receiver diagnostics and offline tone analysis.
//! The core returns raw serial samples. Only the GUI can open a speaker.

pub(crate) mod ambe;
mod audio;
mod receiver;
pub use crate::peer::Receiver;
pub use receiver::{Block, BlockDigest, serial_pcm};
mod reset;
pub(crate) use reset::runtime_header;

use crate::machine::{Cpu, current, hook};
use crate::{Radio, images::digest};
use anyhow::{Context as _, Result, ensure};
pub use audio::{AudioGate, AudioSpan, MAX_WAV_BYTES, MonitoredAudio, receiver_pcm16};
use std::fmt::Write as _;
use unicorn_engine::{HookType, RegisterARM};

/// Read-only diagnostics available in both emulator front ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Probe {
    /// Trace DSP startup and inspect the mailbox and tone tables.
    Startup,
    /// Trace ARM and DSP startup traffic, then test the audio path at Home.
    Handshake,
    /// Compare twelve follow-up DMA cycles with an isolated loopback run.
    Stream,
    /// Compare DSP output at Home with the result of pressing Monitor on band A.
    Receive,
    /// Measure buffered serial audio while the ARM and DSP handle a carrier change.
    Continuous,
}

impl Probe {
    /// Run on the loaded images without advancing the radio. See
    /// [`Radio::dsp_report`], [`Radio::dsp_handshake`], [`Radio::dsp_stream`],
    /// [`Radio::dsp_receive`] and [`Radio::dsp_continuous`] for examples.
    ///
    /// # Errors
    ///
    /// Propagates the selected probe's firmware and execution checks.
    pub fn run(self, radio: &Radio) -> Result<String> {
        match self {
            Self::Startup => radio.dsp_report(),
            Self::Handshake => radio.dsp_handshake(),
            Self::Stream => radio.dsp_stream(),
            Self::Receive => radio.dsp_receive(),
            Self::Continuous => radio.dsp_continuous(),
        }
    }
}

/// ARM destination, file offset and byte count. Shared with the live transfer
/// check at 0xC00BCE90, before task 15 reuses shared RAM for mailboxes.
pub(crate) const COPIES: [(u64, u64, usize); 3] = [
    (0x1180_0000, 0, 0x40000),
    (0x8000_0000, 0x40000, 0x20000),
    (0xc200_0000, 0x60000, 0xa0000),
];

const CONTROL: u64 = 0x01c1_0a3c;
const ENTRY: u64 = 0x01c1_4044;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Write {
    task: u32,
    pc: u32,
    address: u64,
    value: u32,
}

pub(crate) fn observe(cpu: &mut Cpu<'_>) -> Result<()> {
    for target in [CONTROL, ENTRY] {
        let _ = hook(
            cpu,
            HookType::MEM_WRITE,
            target,
            target,
            |cpu, _, address, width, value| {
                // Keep just the startup sequence. A later power-down can
                // touch the same control register.
                if cpu.get_data().devices.dsp_writes.len() < 4 {
                    ensure!(width == 4, "invalid DSP register width");
                    let event = Write {
                        task: current(cpu)?,
                        pc: cpu.reg_read(RegisterARM::PC)?.try_into()?,
                        address,
                        value: value.try_into()?,
                    };
                    cpu.get_data_mut().devices.dsp_writes.push(event);
                }
                Ok(())
            },
        )?;
    }
    Ok(())
}

fn field<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    data.get(offset..)
        .and_then(|d| d.first_chunk())
        .copied()
        .with_context(|| format!("missing {N} bytes at DSP file offset {offset:#x}"))
}

fn word(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(field(data, offset)?))
}

impl Radio {
    /// Report actual task 15 writes and per-segment SHA-256 digests,
    /// then trace DSP tasks, the queued message and resource checks.
    /// Compare the INT8 and direct service paths on private RAM.
    /// This works in timeout mode and leaves the running ARM alone.
    ///
    /// ```no_run
    /// # fn inspect(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// let report = radio.dsp_report()?;
    /// println!("{report}");
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects an incomplete startup trace, unidentified reset sequence,
    /// malformed records, invalid task switches, unexpected mailbox stores,
    /// an inconsistent AMBE resource, footer or payload copy, or inconsistent
    /// tone tables.
    pub fn dsp_report(&self) -> Result<String> {
        let data = &self.images.dsp;
        let tag = field::<12>(data, 0x5fff0)?;
        ensure!(tag.iter().all(u8::is_ascii_graphic), "invalid DSP tag");
        let mut result = format!(
            "C674x  DATA_00E0  {}  Three ARM copies verified  {:?} peer\n",
            std::str::from_utf8(&tag)?,
            self.dsp
        );
        let writes = &self.cpu.get_data().devices.dsp_writes;
        let [off, entry, enable, release] = writes.as_slice() else {
            anyhow::bail!("missing task 15 DSP startup writes");
        };
        ensure!(
            writes.iter().all(|w| w.task == 15)
                && entry.address == ENTRY
                && [off, enable, release].map(|w| (w.address, w.value))
                    == [(CONTROL, 0), (CONTROL, 3), (CONTROL, 0x103)],
            "unexpected DSP startup sequence {writes:?}"
        );
        for w in writes {
            writeln!(
                result,
                "  task {}  {:#010x}  [{:#010x}] = {:#010x}",
                w.task, w.pc, w.address, w.value
            )?;
        }
        for (addr, offset, length) in COPIES {
            let start = usize::try_from(offset)?;
            let segment = data
                .get(start..start + length)
                .context("truncated DSP copy")?;
            writeln!(
                result,
                "  {offset:#08x} -> {addr:#010x}  {length:6} bytes  SHA-256 {}",
                digest(segment)
            )?;
        }
        // Initializer 15 copies the 192 KiB 0x60700000 NOR window to
        // DDR. Pass the complete resource to the DSP.
        let resource = self
            .cpu
            .mem_read_as_vec(u64::from(ambe::RESOURCE_BASE), ambe::RESOURCE_SIZE)?;
        let init = reset::inspect(data, entry.value, &self.images.data, &resource)?;
        writeln!(
            result,
            "Reset prefix  {} instructions  B15={:#010x}  B14={:#010x}  branch={:#010x}  A4={:#010x}",
            init.trace.executed,
            init.trace.stack,
            init.trace.dp,
            init.trace.target,
            init.trace.table
        )?;
        init.describe(&mut result)?;
        let tones = audio::Tables::read(data)?;
        let mismatches = tones.label_mismatches(&self.images.firmware);
        let labels = 154 - mismatches.len();
        for line in mismatches {
            writeln!(result, "{line}")?;
        }
        write!(
            result,
            "{labels}/154 ARM tone labels agree with DSP data (50 CTCSS, 104 DCS). The probe is isolated from the ARM peer."
        )?;
        Ok(result)
    }
}

// Replay only the two values observed on private DSP memory. The test
// supplies IRQ 30 separately to a new ARM guest with disposable settings.
#[cfg(test)]
pub(crate) fn startup_reply(images: &crate::Images) -> Result<([u8; 20], u8)> {
    let result = reset::inspect(&images.dsp, 0x1180_0000, &images.data, &ambe::erased())?;
    let reply = result.progress.service.context("no DSP publication")?;
    Ok((reply.packet, reply.ready))
}

// The entire INFO block travels with the interrupt-driven publication.
pub(crate) struct Reply {
    pub(crate) packet: [u8; 20],
    pub(crate) info: [u8; 16],
    pub(crate) completions: usize,
}

pub(crate) use reset::{
    APRS_RING, APRS_RING_BYTES, Link, Pins, aprs_ring, handshake as interrupt_reply,
    stream as stream_report,
};
#[cfg(test)]
pub(crate) use reset::{
    PLAYBACK, PLAYBACK_BUFFER_BYTES, RECORDING_BUFFER_BYTES, RECORDING_BYTES, RECORDING_DDR,
};

#[cfg(test)]
mod tests;
