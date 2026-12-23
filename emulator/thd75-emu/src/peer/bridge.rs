// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Start the DSP on an ARM snapshot. Return each task 15 mailbox clear
//! to that same DSP before requesting the next interrupt.

mod ack;
mod commands;
pub(super) mod receiver;
mod status;

use std::fmt::Write as _;

use anyhow::{Context as _, Result, ensure};

use super::{prepare, receive};
use crate::images::digest;
use crate::machine::{Cpu, num};
use crate::{Radio, display, dsp, startup};
pub use commands::Receiver;
pub(super) use commands::monitor;

impl Radio {
    /// Boot a disposable guest with the loaded images and fresh settings.
    /// Follow the three DSP messages through ARM task 15 and the twelve
    /// ARM commands back through the same DSP. Report both directions,
    /// modeled inputs, settings writes and the Home frame. With the ARM
    /// paused there, send twelve tagged blocks through the same DSP.
    /// The running session and its profile are untouched.
    ///
    /// ```no_run
    /// # fn run(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// println!("{}", radio.dsp_handshake()?);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on unsupported startup code, a missing or unexpected DSP
    /// publication, an invalid ARM response or failure to reach Home.
    pub fn dsp_handshake(&self) -> Result<String> {
        let settings = startup::defaults(&self.images)?;
        let (mut cpu, _guard) = startup::waiting_for_dsp(&self.images, settings)?;
        exchange(&mut cpu, |_| Ok(()))
    }

    /// Start a disposable guest with fresh settings. Keep the first DSP
    /// packet pending and follow twelve more synthetic audio blocks through
    /// the DSP. Compare with an independent run using source selector 6.
    /// Neither the ARM nor the current session receives the packet.
    ///
    /// ```no_run
    /// # fn run(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// println!("{}", radio.dsp_stream()?);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on unsupported startup or streaming code, unexpected DMA
    /// transfers, mailbox changes or a failure to return to idle.
    pub fn dsp_stream(&self) -> Result<String> {
        let settings = startup::defaults(&self.images)?;
        let (cpu, _guard) = startup::waiting_for_dsp(&self.images, settings)?;
        snapshot(&cpu, dsp::stream_report)
    }

    /// Start an independent receiver after the Monitor and retune steps
    /// of [`Self::dsp_receive`]. The new guest owns its ARM, DSP and fresh
    /// settings. The disposable guest sets battery saver (menu 920) to
    /// Off before tuning so extended silence keeps the serial port awake.
    /// Keep it to [step](Receiver::step) individual audio blocks.
    /// Dropping it discards its changes, including any guest NOR writes.
    ///
    /// ```no_run
    /// # fn run(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// let mut rx = radio.dsp_receiver()?;
    /// let mut drained = Vec::new();
    /// for index in 0..32 {
    ///     drained.push(rx.step(true, index == 0)?);
    /// }
    /// println!("{}", thd75_emu::dsp::Block::digest(&drained));
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the loaded build cannot complete the V1.03 boot,
    /// Monitor, receiver tuning or DSP status exchange.
    pub fn dsp_receiver(&self) -> Result<Receiver> {
        let settings = Receiver::settings(&self.images)?;
        let (mut cpu, _guard) = startup::waiting_for_dsp(&self.images, settings)?;
        let (mut link, _startup) = through_home(&mut cpu, |_| Ok(()))?;
        let _setup = tune(&mut cpu, &mut link)?;
        Receiver::new(cpu, link)
    }

    /// Run a synthetic carrier loss and return through one uninterrupted
    /// V1.03 receiver. Use a fresh guest with the loaded images. Interleave
    /// ARM timer and sampling interrupts with DSP audio blocks, retaining
    /// both DMA buffers. Leave the running session and profile untouched.
    ///
    /// ```no_run
    /// # fn run(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// println!("{}", radio.dsp_continuous()?);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on unsupported firmware, a missing interrupt or inconsistent
    /// processor, shared memory or DMA state.
    pub fn dsp_continuous(&self) -> Result<String> {
        self.dsp_receiver()?.report()
    }

    /// Compare DSP output with and without a Monitor key press on band A.
    /// The disposable guest starts with fresh settings. The ARM processes
    /// the key and sends the command before the first receiver comparison.
    /// On the Monitor path the ARM reads both channel statuses. The
    /// DSP processes all 17 commands from a synthetic carrier before
    /// two copies of its state receive silence and an impulse. Compare
    /// 32 blocks of serial output under the reported load assumption.
    /// Repeat the impulse on independent copies after carrier loss and
    /// reacquisition to check both the closed and reopened paths.
    /// The running session and profile stay unchanged.
    ///
    /// ```no_run
    /// # fn run(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// println!("{}", radio.dsp_receive()?);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the guest cannot reach Home, the ARM fails to enable Monitor,
    /// or the ARM or DSP cannot process the command or samples.
    pub fn dsp_receive(&self) -> Result<String> {
        let settings = startup::defaults(&self.images)?;
        let (mut cpu, _guard) = startup::waiting_for_dsp(&self.images, settings)?;
        let (mut link, _startup) = through_home(&mut cpu, |_| Ok(()))?;
        let mut report = link.receive_baseline()?;
        let (setup, levels) = tune(&mut cpu, &mut link)?;
        report.push_str(&setup);
        let (trace, reference) = link
            .receive_carrier(levels)
            .context("comparing open-channel DSP output")?;
        writeln!(
            report,
            "{trace}\nCarrier cycle from +90, each impulse runs on a separate DSP copy"
        )?;
        let mut comparisons = String::new();
        let commands = commands::carrier_cycle(&mut cpu, &mut link, |snapshot, open| {
            writeln!(
                comparisons,
                "{}",
                snapshot.transition_probe(open, &reference)?
            )?;
            Ok(())
        })?;
        report.push_str(&commands);
        report.push_str(comparisons.trim_end());
        Ok(report)
    }
}

// Keep the Monitor scan, status interrupts and retune identical for
// both experiments. The paired processors are ready at block +90.
fn tune(cpu: &mut Cpu<'_>, link: &mut dsp::Link) -> Result<(String, [u32; 2])> {
    let mut report = String::new();
    monitor(cpu, link)?;
    writeln!(
        report,
        "Monitor opened band A's mix gate at tick 110, ARM command 0x8108 acknowledged via IRQ 29"
    )?;
    report.push_str(&status::receive(cpu, link)?);
    let levels = commands::receiver(cpu, link, &mut report)
        .context("exchanging receiver commands after Monitor")?;
    report.push_str(&status::retune(cpu, link)?);
    Ok((report, levels))
}

// V1.03 writes PINMUX10 at 0xC0071CBC, then OUT_DATA01 and DIR01
// at 0xC0071DCA and 0xC0071DCC. These words survive task 15's DSP
// release through the first ARM sleep. Take the values from the guest
// so that the DSP's read-modify-writes preserve unrelated pin settings.
pub(super) fn pins(cpu: &Cpu<'_>) -> Result<dsp::Pins> {
    Ok(dsp::Pins {
        pinmux: num(cpu, 0x01c1_4128, 4)?,
        direction: num(cpu, 0x01e2_6010, 4)?,
        output: num(cpu, 0x01e2_6014, 4)?,
    })
}

fn snapshot<T>(
    cpu: &Cpu<'_>,
    run: impl FnOnce(&[u8], u32, &[u8], &[u8], dsp::Pins) -> Result<T>,
) -> Result<T> {
    // Use task 15's destinations, including its shared RAM edits after
    // the three copies. Read both resource inputs from the ARM's DDR.
    let mut data = Vec::new();
    for (base, offset, length) in dsp::COPIES {
        ensure!(data.len() as u64 == offset, "noncontiguous DSP image");
        data.extend(cpu.mem_read_as_vec(base, length)?);
    }
    let entry = num(cpu, 0x01c1_4044, 4)?;
    let mut voice = [0; 34];
    cpu.mem_read(0xc2a0_0000, &mut voice)?;
    let resource = cpu.mem_read_as_vec(
        u64::from(dsp::ambe::RESOURCE_BASE),
        dsp::ambe::RESOURCE_SIZE,
    )?;

    run(&data, entry, &voice, &resource, pins(cpu)?)
}

fn launch(cpu: &Cpu<'_>) -> Result<dsp::Link> {
    // The DSP must have pulsed CHIPSIG. Never substitute the separate
    // direct service experiment when the completion interrupt is absent.
    snapshot(cpu, dsp::interrupt_reply)
}

// The second handler reads the status word at 0x80000130. The rest
// of the shared bank is returned at the next handoff after the ARM has
// copied the packet and written the new ownership bit.
fn followups(cpu: &mut Cpu<'_>, link: &mut dsp::Link) -> Result<String> {
    let mut report = String::new();
    for remaining in [1, 0] {
        let packet = link.next()?;
        let status = link
            .shared()?
            .get(0x130..0x134)
            .context("missing DSP status word")?;
        cpu.mem_write(0x8000_0130, status)?;
        let header = ack::next(cpu, packet)?;
        link.acknowledge(header)?;
        writeln!(
            report,
            "DSP packet {packet:02x?}  ARM cleared {header:#010x}  pending {remaining}"
        )?;
    }
    cpu.mem_write(0x8000_0000, link.shared()?)?;
    Ok(report)
}

pub(super) struct Startup {
    pub(super) link: dsp::Link,
    pub(super) hooks: Vec<unicorn_engine::UcHookId>,
    first: u32,
    later: String,
}

// Keep the live session and disposable report on the same interrupt
// path. Both must validate task 15's copy and return all three headers.
pub(super) fn startup_exchange(
    cpu: &mut Cpu<'_>,
    before_irq: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<Startup> {
    let mut link = launch(cpu)?;
    let dsp::Reply { packet, info, .. } = link.first();
    ensure!(
        packet[..4] == [0x80, 0x80, 0, 1],
        "unexpected DSP startup envelope {:02x?}",
        &packet[..4]
    );
    ensure!(
        info[13] == 0,
        "DSP voice check failed with status {:#04x}",
        info[13]
    );
    let (first, hooks) = ack::startup(cpu, packet, info, before_irq)?;
    ensure!(
        cpu.mem_read_as_vec(0xc23e_581c, 16)? == info,
        "ARM copied different DSP information"
    );
    link.levels([num(cpu, 0x8000_0d30, 4)?, num(cpu, 0x8000_1130, 4)?])?;
    link.acknowledge(first)?;
    let later = followups(cpu, &mut link)?;
    Ok(Startup {
        link,
        hooks,
        first,
        later,
    })
}

// Tests can pause between publication and IRQ 30 to exercise the guest
// timeout boundary. The diagnostic delivers the notification immediately.
pub(super) fn exchange(
    cpu: &mut Cpu<'_>,
    before_irq: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<String> {
    let (link, mut report) = through_home(cpu, before_irq)?;
    let audio = link.after_home()?;
    report.push_str(&audio);
    Ok(report)
}

pub(super) fn through_home(
    cpu: &mut Cpu<'_>,
    before_irq: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<(dsp::Link, String)> {
    let before = cpu.get_data().nor.data.clone();
    let Startup {
        mut link,
        hooks,
        first,
        later,
    } = startup_exchange(cpu, before_irq)?;
    let dsp::Reply {
        packet,
        info,
        completions,
    } = link.first();
    let (ambe, voice) = (info[12], info[13]);
    let status = packet[4];
    let ready = ambe & 0x80 != 0;
    let result = if status == 0 && ready { 0 } else { 127 };
    let commands = commands::finish(cpu, hooks, &mut link)?;
    let total = link.frames()?;
    let state = cpu.get_data();
    let peer = &state.devices.peer;
    let nor = &state.nor;
    ensure!(!nor.is_pending(), "incomplete settings write");
    let changed = before.iter().zip(&nor.data).filter(|(a, b)| a != b).count();
    let frame = digest(&display::frame(cpu)?);
    let report = format!(
        "Isolated V1.03 DSP startup with fresh settings\n\
         DSP DDR worker and both table builders returned, McASP started after two EDMA passes\n\
         DSP task 6 reached IDLE, resumed via IRP after each interrupt and returned to IDLE\n\
         DSP INT8 with {completions} synthetic RX frames before first packet, four audio calls returned\n\
         Paired DMA through Home  {total} frames of 144 zero words, 96 TX words drained per frame\n\
         DSP packet {packet:02x?}  ARM cleared {first:#010x}  pending 2\n\
         {later}DSP INFO {info:02x?}\n\
         DSP CHIPSIG bit 2 set then cleared, IRQ 30 delivered and acknowledged three times\n\
         ARM task 15 read status {status:#04x}, voice {voice:#04x}, canceled startup timer 0x56\n\
         AMBE {ambe:#04x} (erased footer), ready flag {} (bit 7), bit 0 = {}\n\
         {commands}\n\
         Modeled inputs supplied {} samples, ARM sent {} commands through Home\n\
         ARM event 9 result {result}, disposable NOR programs {}, bus writes {}, changed bytes {changed}\n\
         Home tick {}, frame SHA-256 {frame}\n",
        if ready { "set" } else { "clear" },
        ambe & 1,
        peer.samples,
        peer.sent,
        nor.transactions,
        nor.bus_writes,
        state.devices.ticks
    );
    Ok((link, report))
}
