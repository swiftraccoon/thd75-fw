// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Service the ARM mailbox using the live DSP, a diagnostic bridge or
//! explicitly modeled responses. The ARM handles its own interrupts.

mod bridge;
pub(crate) mod live;
pub use bridge::Receiver;

use anyhow::{Context, Result, ensure};
use unicorn_engine::{HookType, RegisterARM as Arm, UcHookId};

use crate::irq::{deliver, deliver_one};
use crate::machine::{Cpu, current, hook, num, watch, word};

// V1.03 shares two 20-byte mailboxes with the DSP. The ARM owns TX,
// and the synthetic peer places its ready response in RX.
const TX: u64 = 0x8000_0000;
const RX: u64 = 0x8000_0080;
// Compare the entire modeled reply with the independent DSP service
// probe. The ARM also requires an information flag outside this packet.
pub(crate) const STARTUP_PACKET: [u8; 20] = [
    0x80, 0x80, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const INFO: u64 = 0x8000_010c;
const CONTROL: u64 = 0xc23e_5390;
const STATE: u64 = 0xc23e_455a;
const RESULT: u64 = 0xc23e_464a;
const BUSY: u64 = 0xc23e_5bc0;
const QUEUE: u64 = 0xc23d_e494;
pub(crate) const BUS: u64 = 0xc23e_5e9f;
pub(crate) const REQUEST: u64 = 0xc3e5_8000;
pub(crate) const SETUP: [u8; 10] = [0x0e, 0x42, 0x0e, 0x40, 0xc0, 0x93, 0x40, 0x3c, 0x40, 0x38];
pub(crate) const SAMPLE_REQUEST: [[u8; 2]; 17] = [[0, 0x30]; 17];
const BUFFER: u64 = 0xc3e5_0000;
const PARAM: u64 = 0x01c0_41c0;
const PENDING: u64 = 0x01c0_2068;
const CLEAR: u64 = 0x01c0_2070;
const CHANNEL: u32 = 1 << 14;
// V1.03 0xC00A749E decodes IC2029's 17-word response into this
// channel-indexed array. Read the guest's copies, not the peer's inputs.
const ADC: u64 = 0xc23e_41e4;

/// First reply consumed by this ARM guest and its subsequent event 9.
/// A simulated reply can set the AMBE ready bit without a voice decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DspStartupStatus {
    /// Source of this session's startup reply.
    pub mode: crate::DspMode,
    /// First byte of the mailbox payload.
    pub packet_status: u8,
    /// AMBE resource status from byte 12 of the ARM's INFO copy.
    pub ambe_status: u8,
    /// Prerecorded voice prompt status from byte 13 of the same copy.
    pub prompt_status: u8,
    /// Result passed by ARM task 15 to event 9 after the 16 startup samples.
    pub event_result: u8,
}

impl DspStartupStatus {
    /// Bit 7 of the AMBE status. This alone cannot verify D-STAR decoding.
    #[must_use]
    pub const fn ambe_ready_bit(self) -> bool {
        self.ambe_status & 0x80 != 0
    }
}

impl std::fmt::Display for DspStartupStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = match self.mode {
            crate::DspMode::Firmware => "firmware",
            crate::DspMode::Reply => "simulated reply",
            crate::DspMode::Timeout => "timeout",
        };
        write!(
            f,
            "DSP startup ({source})  packet {:#04x}  prompts {:#04x}  AMBE {:#04x} (ready bit {})  ARM event 9 = {}",
            self.packet_status,
            self.prompt_status,
            self.ambe_status,
            if self.ambe_ready_bit() {
                "set"
            } else {
                "clear"
            },
            self.event_result
        )
    }
}

/// Samples and transfers describe startup. Mailbox counters keep advancing
/// after startup and the guest's one-byte sequence numbers wrap at 256.
#[derive(Clone, Default)]
pub(crate) struct Peer {
    pub(crate) transfers: u32,
    pub(crate) samples: u32,
    pub(crate) sent: u32,
    pub(crate) replies: u32,
    pub(crate) last_status: Option<u8>,
    // Before the first completed tuning cycle, task 15 can leave
    // intermediate values in the live receiver frequency records.
    pub(crate) receivers_ready: bool,
    pub(crate) receiver_samples: Option<[u8; 2]>,
    pub(crate) power: Option<[u8; 3]>,
    cancelled: bool,
    startup: Option<[u8; 3]>,
    event_result: Option<u8>,
}

impl crate::Radio {
    /// Read this guest's startup observation, or `None` in timeout mode.
    /// Later mailbox traffic and disposable probes leave it unchanged.
    #[must_use]
    pub fn dsp_startup_status(&self) -> Option<DspStartupStatus> {
        let peer = &self.cpu.get_data().devices.peer;
        let [packet_status, ambe_status, prompt_status] = peer.startup?;
        Some(DspStartupStatus {
            mode: self.dsp,
            packet_status,
            ambe_status,
            prompt_status,
            event_result: peer.event_result?,
        })
    }

    /// Supply one synthetic group 0, command 0x90 mailbox event with a
    /// one-byte zero status. The guest handles it through IRQ 30. This is
    /// an experimental input. A DSP leaf builds the header on private RAM.
    ///
    /// ```no_run
    /// # fn probe(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// let before = radio.telemetry();
    /// radio.dsp_status()?;
    /// assert_eq!(radio.telemetry().dsp_replies, before.dsp_replies + 1);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires [`crate::DspMode::Reply`] and the V1.03 runtime receiver.
    /// Delivery can fail after the guest has started processing the event.
    pub fn dsp_status(&mut self) -> Result<()> {
        self.dsp_status_value(0)
    }

    /// Deliver a group 0, command 0x90 status byte through the DSP mailbox.
    /// V1.03 at 0xC00A2B40 branches on zero versus nonzero. The byte has no
    /// calibrated physical meaning in this model. Every call advances the
    /// guest's receive sequence even if the payload is unchanged.
    ///
    /// # Errors
    ///
    /// Requires reply mode and an available guest mailbox in runtime state
    /// 4 or 6. A mismatched DSP header stops delivery. A guest fault
    /// can occur after the ARM consumes the status.
    pub fn dsp_status_value(&mut self, status: u8) -> Result<()> {
        ensure!(self.dsp == crate::DspMode::Reply, "DSP reply mode required");
        status_packet(&mut self.cpu, 0, status)?;
        self.cpu.get_data_mut().devices.peer.last_status = Some(status);
        Ok(())
    }

    /// Set synthetic 8-bit ADC noise inputs for the A and B squelch paths.
    /// Use [`Self::set_signal`] for frequency-dependent meter inputs.
    /// The inputs also apply to later microphone samples until reboot,
    /// a new sample, a scan, or a simulated carrier replaces them.
    ///
    /// Each call finishes pending receiver setup, then runs 40 sample
    /// interrupts and 10 guest timer ticks to let the stock meters settle.
    ///
    /// ```no_run
    /// # fn probe(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.receiver_samples(128, 0)?;
    /// assert_eq!(radio.telemetry().receiver_samples, [128, 0]);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires DSP service without scans or current or scheduled carriers.
    /// Interrupt or DMA failure can occur after advancing the guest.
    pub fn receiver_samples(&mut self, a: u8, b: u8) -> Result<()> {
        ensure!(self.dsp != crate::DspMode::Timeout, "DSP service required");
        let cpu = &mut self.cpu;
        ensure!(
            !crate::reception::active(cpu)? && cpu.get_data().devices.signal_schedule.is_empty(),
            "stop scans and clear signals before setting raw samples"
        );
        crate::devices::settle(cpu)?;
        cpu.get_data_mut().devices.peer.receiver_samples = Some([a, b]);
        sample_window(cpu)
    }

    /// Read the raw battery input (VBAT on ADC channel 1) most recently
    /// received by the guest. The value is uncalibrated.
    ///
    /// # Errors
    ///
    /// Returns errors reading the guest ADC array.
    pub fn battery_sample(&self) -> Result<u8> {
        Ok(num(&self.cpu, ADC + 4, 4)?.try_into()?)
    }

    /// Read the last raw meter samples (SMA and SMB on channels 8 and 9)
    /// delivered to the guest. These can lag behind [carrier
    /// levels](Self::signal_levels) when the receiver is retuning.
    ///
    /// # Errors
    ///
    /// Returns errors reading the guest ADC array.
    pub fn meter_samples(&self) -> Result<[u8; 2]> {
        Ok([
            num(&self.cpu, ADC + 32, 4)?.try_into()?,
            num(&self.cpu, ADC + 36, 4)?.try_into()?,
        ])
    }

    /// Read the ARM's most recent receive-tone requests in DSP shared
    /// memory, in band A and B order. Each pair contains the mode and
    /// its table index. V1.03 uses mode 1 for CTCSS and 2 for DCS.
    /// Ignore the second byte in mode 0. For detection, see
    /// [the tone gates](Self::tone_matches).
    ///
    /// # Errors
    ///
    /// Returns errors reading the shared records.
    pub fn dsp_tone_requests(&self) -> Result<[(u8, u8); 2]> {
        tone_requests(&self.cpu)
    }

    /// Change the VBAT sample without changing the charge thermistor
    /// or DC input. Run the same sampling window as [receiver
    /// samples](Self::receiver_samples) and check the guest's channel 1.
    /// Sampling continues on subsequent ticks. For a reproducible menu
    /// 922 reading, set this before enabling signals. The guest filters
    /// later changes. Raw 120 shows full on a fresh V1.03 guest while
    /// 170 can cause a Charge Error panel.
    ///
    /// ```no_run
    /// # fn demo(radio:&mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.set_battery_sample(120)?;
    /// assert_eq!(radio.battery_sample()?, 120);
    /// let [a,b] = radio.dsp_tone_requests()?;
    /// println!("Raw tone requests {a:?} and {b:?}");
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires DSP service. A failure can follow partially completed DMA.
    pub fn set_battery_sample(&mut self, raw: u8) -> Result<()> {
        let [_, thermistor, dc] = self.cpu.get_data().devices.peer.power.unwrap_or_default();
        self.set_power_inputs(raw, thermistor, dc)
    }

    /// Read the last VBAT, `CHG_TH` and VDCIN samples received by the
    /// guest in that order. Values are uncalibrated ADC counts. See
    /// [`Self::set_power_inputs`].
    ///
    /// # Errors
    ///
    /// Returns errors reading the guest ADC array.
    pub fn power_samples(&self) -> Result<[u8; 3]> {
        Ok([
            self.battery_sample()?,
            num(&self.cpu, ADC + 16, 4)?.try_into()?,
            num(&self.cpu, ADC + 40, 4)?.try_into()?,
        ])
    }

    /// Drive three channels on the modeled IC2029 ADC together. The
    /// service schematic assigns VBAT to channel 1, `CHG_TH` to 4 and
    /// VDCIN to 10. The firmware handles filtering and warnings.
    ///
    /// A [power cycle](Self::power_cycle) reapplies the samples.
    /// [Reload](Self::reload) starts with the default inputs.
    ///
    /// ```no_run
    /// # fn sample(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.set_power_inputs(120, 90, 35)?;
    /// assert_eq!(radio.power_samples()?, [120, 90, 35]);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires DSP service. An error may follow partially completed DMA.
    pub fn set_power_inputs(&mut self, battery: u8, thermistor: u8, dc: u8) -> Result<()> {
        let inputs = [battery, thermistor, dc];
        ensure!(self.dsp != crate::DspMode::Timeout, "DSP service required");
        crate::devices::settle(&mut self.cpu)?;
        let peer = &mut self.cpu.get_data_mut().devices.peer;
        peer.power = Some(inputs);
        // Starting continuous ADC sampling must not turn the zeroed
        // startup buffer into two strong carriers. Preserve explicit
        // receiver inputs, including a requested pair of zeros.
        let _ = peer.receiver_samples.get_or_insert([127; 2]);
        sample_window(&mut self.cpu)?;
        ensure!(
            self.power_samples()? == inputs,
            "power samples did not reach guest"
        );
        Ok(())
    }
}

pub(crate) fn tone_requests(cpu: &Cpu<'_>) -> Result<[(u8, u8); 2]> {
    // 0xC00D5B14 calls 0xC006B692 and 0xC00BE52E to publish this
    // configuration before the zero-length group 4/5 command 0x10.
    let read = |addr| -> Result<(u8, u8)> {
        // The DSP reads separate indices at +1 and +2. The CTCSS
        // byte may retain a nonzero value while DCS is active.
        let mode = num(cpu, addr, 1)?.try_into()?;
        let index = if mode == 2 { addr + 2 } else { addr + 1 };
        Ok((mode, num(cpu, index, 1)?.try_into()?))
    };
    Ok([read(0x8000_0c04)?, read(0x8000_1004)?])
}

/// In states 4 and 6 the V1.03 group-0 table at 0xC0144DEC selects
/// 0xC00A2B41. Groups 4 and 5 carry the separate tone indications.
pub(crate) fn status_packet(cpu: &mut Cpu<'_>, group: u8, status: u8) -> Result<()> {
    report(cpu, group, 0x90, &[status])
}

/// All DSP runtime reports share a single sequence, including status and
/// receive notifications. Allow only the fixed payloads modeled here.
pub(crate) fn report(cpu: &mut Cpu<'_>, group: u8, command: u8, payload: &[u8]) -> Result<()> {
    ensure!(
        cpu.get_data().dsp.is_none(),
        "cannot inject a message from a running DSP"
    );
    ensure!(
        matches!(
            (group, command, payload),
            (0 | 4 | 5, 0x90, [_])
                | (3, 0x91, [_, _, _, _])
                | (4 | 5, 0xa0, [0])
                | (4 | 5, 0xa4, [0 | 3])
                | (4 | 5, 0xa2, [])
        ),
        "unsupported DSP report"
    );
    let count = cpu.get_data().devices.peer.replies;
    let next = count.checked_add(1).context("DSP reply count overflow")?;
    let sequence = count.to_le_bytes()[0];
    ensure!(
        matches!(num(cpu, STATE, 2)?, 4 | 6)
            && num(cpu, RX, 1)? & 0x80 == 0
            && num(cpu, CONTROL + 1, 1)? == u32::from(sequence),
        "DSP receiver is not ready"
    );
    // The DSP routine writes group, command and length. Publication,
    // sequence, event payload and IRQ timing remain peer inputs.
    let [group, command, length] = crate::dsp::runtime_header(cpu, group, command, payload.len())?;
    let mut packet = [0; 20];
    packet[..4].copy_from_slice(&[0x80 | group, command, sequence, length]);
    packet
        .get_mut(4..4 + payload.len())
        .context("invalid DSP payload length")?
        .copy_from_slice(payload);
    cpu.mem_write(RX, &packet)?;
    deliver(cpu, 30)?;
    packet[0] = group;
    ensure!(
        cpu.mem_read_as_vec(RX, 20)? == packet
            && num(cpu, CONTROL + 1, 1)? == u32::from(sequence.wrapping_add(1))
            && num(cpu, CONTROL + 3, 1)? == u32::from(sequence),
        "DSP report was not consumed"
    );
    let peer = &mut cpu.get_data_mut().devices.peer;
    peer.replies = next;
    Ok(())
}

fn sample_window(cpu: &mut Cpu<'_>) -> Result<()> {
    // 255 leaves the microphone idle throughout the sample window.
    for step in 0..40 {
        crate::mic::cycle(cpu, 255, step)?;
    }
    crate::mic::drain(cpu, 255)
}

/// Count only channel 14 acknowledgements. UART channels share IRQ 11.
pub(crate) fn monitor_dma(cpu: &mut Cpu<'_>) -> Result<UcHookId> {
    hook(
        cpu,
        HookType::MEM_WRITE,
        CLEAR,
        CLEAR,
        |cpu, _, _, width, value| {
            ensure!(width == 4, "invalid DMA clear width");
            let pending = num(cpu, PENDING, 4)?;
            let mask = u32::try_from(value)?;
            if pending & mask & CHANNEL != 0 {
                word(cpu, PENDING, pending & !mask)?;
                let count = &mut cpu.get_data_mut().devices.mic.transfers;
                *count = count.checked_add(1).context("DMA clear count overflow")?;
            }
            Ok(())
        },
    )
}

fn observe(cpu: &mut Cpu<'_>, event_result: u8) -> Result<Vec<UcHookId>> {
    let mut hooks = vec![monitor_dma(cpu)?];
    hooks.push(watch(cpu, 0xc004_72fe, |cpu| {
        if cpu.reg_read(Arm::R0)? == 0x56 {
            ensure!(
                current(cpu)? == 15 && cpu.reg_read(Arm::LR)? == 0xc00d_58b9,
                "DSP timeout cancelled by unexpected caller"
            );
            let peer = &mut cpu.get_data_mut().devices.peer;
            ensure!(!peer.cancelled, "repeated DSP timeout cancellation");
            peer.cancelled = true;
        }
        Ok(())
    })?);
    for (site, group) in [(0xc00d_6c76, 0), (0xc00d_6cac, 1)] {
        hooks.push(watch(cpu, site, move |cpu| {
            let n = cpu.get_data().devices.peer.samples;
            ensure!(
                current(cpu)? == 15
                    && cpu.reg_read(Arm::R0)? == 1
                    && n / 8 == group
                    && num(cpu, RESULT + 1, 1)? == n % 8,
                "unexpected sample {n}"
            );
            cpu.get_data_mut().devices.peer.samples = n + 1;
            Ok(())
        })?);
    }
    hooks.push(watch(cpu, 0xc00d_5644, move |cpu| {
        if cpu.reg_read(Arm::R0)? == 9 {
            let result = u8::try_from(cpu.reg_read(Arm::R1)?)?;
            ensure!(
                current(cpu)? == 15
                    && result == event_result
                    && cpu.reg_read(Arm::LR)? == 0xc00d_6cff,
                "unexpected ARM event 9 result"
            );
            let peer = &mut cpu.get_data_mut().devices.peer;
            ensure!(
                peer.samples == 16 && peer.event_result.is_none(),
                "unexpected ARM event 9 timing"
            );
            peer.event_result = Some(result);
        }
        Ok(())
    })?);
    Ok(hooks)
}

/// Service a programmed 16-bit receive transfer. During UI operation single
/// words get a zero reply irrespective of the command. Startup checks its
/// precise command sequence. Channel 2 carries the microphone sample.
pub(crate) fn complete(cpu: &mut Cpu<'_>, expected: Option<&[u8]>, sample: u8) -> Result<()> {
    let count = num(cpu, REQUEST, 2)?;
    ensure!(
        num(cpu, BUS, 1)? == 2
            && matches!(count, 1 | 5 | 17)
            && num(cpu, REQUEST + 2, 2)? == if count == 1 { 0x20f } else { 0x10f },
        "unexpected DMA request"
    );
    let length = 2 * count as usize;
    if let Some(expected) = expected {
        ensure!(
            cpu.mem_read_as_vec(REQUEST + 8, length)? == expected,
            "unexpected DMA payload"
        );
    } else {
        ensure!(count == 1, "expected a single-word transfer");
    }
    let size = (count << 16) | 2;
    for (offset, value) in [
        (4, 0x01c4_1040),
        (8, size),
        (12, u32::try_from(BUFFER)?),
        (36, u32::try_from(REQUEST + 8)?),
        (40, size),
        (44, 0x01c4_1038),
    ] {
        ensure!(
            num(cpu, PARAM + offset, 4)? == value,
            "DMA descriptor mismatch at +{offset}"
        );
    }
    let mut data = vec![0; length];
    if count == 17 {
        let (words, _) = data.as_chunks_mut::<2>();
        let ([a, b], [power_a, power_b]) = crate::reception::samples(cpu)?;
        let [battery, thermistor, dc] = cpu.get_data().devices.peer.power.unwrap_or_default();
        for (channel, pair) in (0_u16..16).zip(words.iter_mut().skip(1)) {
            let value = match channel {
                1 => battery,
                2 => sample,
                4 => thermistor,
                6 => a,
                7 => b,
                8 => power_a,
                9 => power_b,
                10 => dc,
                _ => 0,
            };
            *pair = ((channel << 12) | (u16::from(value) << 4)).to_le_bytes();
        }
    }
    let prior = cpu.get_data().devices.mic.transfers;
    ensure!(num(cpu, PENDING, 4)? == 0, "DMA already pending");
    cpu.mem_write(BUFFER, &data)?;
    word(cpu, PENDING, CHANNEL)?;
    deliver(cpu, 11)?;
    ensure!(
        num(cpu, PENDING, 4)? == 0 && cpu.get_data().devices.mic.transfers == prior + 1,
        "DMA completion missing"
    );
    Ok(())
}

/// Present one ready message, then allow the two groups of samples to finish.
pub(crate) fn exchange(cpu: &mut Cpu<'_>) -> Result<()> {
    let hooks = notify(cpu, STARTUP_PACKET, 0x80, 0)?;
    finish_exchange(cpu, hooks)
}

fn prepare(cpu: &mut Cpu<'_>, expected: u8) -> Result<Vec<UcHookId>> {
    let hooks = observe(cpu, expected)?;
    ensure!(
        num(cpu, CONTROL, 4)? == 0xffff_0000
            && num(cpu, STATE, 2)? == 1
            && num(cpu, RESULT, 1)? == 127,
        "ARM receiver is not waiting"
    );
    ensure!(
        cpu.mem_read_as_vec(RX, 20)? == [0; 20]
            && cpu.mem_read_as_vec(TX, 20)? == [0; 20]
            && cpu.mem_read_as_vec(INFO, 16)? == [0; 16],
        "mailbox is not empty"
    );
    complete(cpu, Some(&SETUP), 255)?;
    for code in [8, 4, 12, 2, 10, 6, 14, 1] {
        complete(cpu, Some(&[0, code]), 255)?;
    }
    complete(cpu, Some(&SETUP), 255)?;
    ensure!(
        num(cpu, BUS, 1)? == 1,
        "startup transfer queue did not drain"
    );
    Ok(hooks)
}

// The guest reads the AMBE status separately from the mailbox. Check its
// decision both after IRQ 30 and in the later event 9 callback on task 15.
fn notify(cpu: &mut Cpu<'_>, packet: [u8; 20], ambe: u8, expected: u8) -> Result<Vec<UcHookId>> {
    let hooks = prepare(cpu, expected)?;
    cpu.mem_write(INFO + 12, &[ambe])?;
    cpu.mem_write(RX, &packet)?;
    receive(cpu, packet, expected)?;
    Ok(hooks)
}

fn receive(cpu: &mut Cpu<'_>, mut packet: [u8; 20], expected: u8) -> Result<()> {
    deliver(cpu, 30)?;
    packet[0] &= 0x7f;
    let mut info = [0; 16];
    cpu.mem_read(0xc23e_581c, &mut info)?;
    ensure!(
        cpu.mem_read_as_vec(RX, 20)? == packet
            && num(cpu, CONTROL, 4)? == 0x00ff_0100
            && num(cpu, STATE, 2)? == 2
            && num(cpu, RESULT, 1)? == u32::from(expected)
            && cpu.mem_read_as_vec(INFO, 16)? == info
            && cpu.get_data().devices.peer.cancelled,
        "DSP startup response was not consumed"
    );
    // Save the consumed values before the DSP reuses the mailbox.
    let peer = &mut cpu.get_data_mut().devices.peer;
    peer.startup = Some([packet[4], info[12], info[13]]);
    peer.replies = 1;
    Ok(())
}

const STARTUP_COMMANDS: [u16; 6] = [0x8107, 0x8200, 0x8107, 0x8116, 0x8109, 0x8109];

fn finish_exchange(cpu: &mut Cpu<'_>, hooks: Vec<UcHookId>) -> Result<()> {
    sample_startup(cpu, hooks)?;
    drain(cpu, &STARTUP_COMMANDS)
}

// The last sample wakes task 15 and publishes the first command.
// The diagnostic and modeled peer differ only in how it gets cleared.
fn sample_startup(cpu: &mut Cpu<'_>, hooks: Vec<UcHookId>) -> Result<()> {
    for index in 1..=16 {
        deliver(cpu, 76)?;
        complete(cpu, Some(SAMPLE_REQUEST.as_flattened()), 255)?;
        ensure!(
            num(cpu, BUS, 1)? == 1
                && num(cpu, 0xc23e_41ec, 4)? == 255
                && cpu.get_data().devices.peer.samples == index,
            "sample {index} missing"
        );
    }
    let devices = &mut cpu.get_data_mut().devices;
    let peer = &mut devices.peer;
    peer.transfers = devices.mic.transfers;
    ensure!(
        peer.transfers == 26 && peer.event_result.is_some(),
        "ARM did not complete DSP startup"
    );
    for id in hooks {
        cpu.remove_hook(id)?;
    }
    Ok(())
}

fn drain(cpu: &mut Cpu<'_>, expected: &[u16]) -> Result<()> {
    drain_with(cpu, expected, |cpu, packet| {
        cpu.mem_write(TX, &[packet[0] & 0x7f])?;
        Ok(())
    })
}

/// Acknowledge the published packet only after checking the complete mailbox,
/// sequence number and outstanding guest queue length.
fn drain_with(
    cpu: &mut Cpu<'_>,
    expected: &[u16],
    mut clear: impl FnMut(&mut Cpu<'_>, [u8; 20]) -> Result<()>,
) -> Result<()> {
    for (position, prefix) in expected.iter().enumerate() {
        let mut packet = [0u8; 20];
        packet[..2].copy_from_slice(&prefix.to_be_bytes());
        packet[2] = cpu.get_data().devices.peer.sent.to_le_bytes()[0];
        // The receiver's 0x8012 command carries a single zero byte.
        packet[3] = u8::from(*prefix == 0x8012 && packet[2] == 19);
        let actual = cpu.mem_read_as_vec(TX, 20)?;
        let busy = num(cpu, BUSY, 1)?;
        let queued = num(cpu, QUEUE, 2)?;
        ensure!(
            actual == packet && busy == 1 && queued as usize == expected.len() - position - 1,
            "unexpected DSP transmission at {position}: expected {packet:02x?}, actual {actual:02x?}, busy {busy}, queued {queued}"
        );
        clear(cpu, packet)?;
        deliver(cpu, 29)?;
        cpu.get_data_mut().devices.peer.sent += 1;
    }
    ensure!(
        num(cpu, BUSY, 1)? == 0 && num(cpu, QUEUE, 2)? == 0 && num(cpu, TX, 1)? & 0x80 == 0,
        "DSP transmit queue did not drain"
    );
    Ok(())
}

const MENU_102_SETTING: u64 = 0xc0c0_1002;
const TICK_8: [u16; 2] = [0x8320, 0x8011];
const TICK_8_IF_DETECT: [u16; 1] = [0x8320];

// Menu 102 selects the USB output source. AF sends the second tick 8
// command; IF and Detect do not. Reject any other saved value.
pub(crate) fn tick_8(cpu: &Cpu<'_>) -> Result<&'static [u16]> {
    match num(cpu, MENU_102_SETTING, 1)? {
        0 => Ok(&TICK_8),
        1 | 2 => Ok(&TICK_8_IF_DETECT),
        setting => anyhow::bail!("invalid menu 102 setting {setting}"),
    }
}

pub(crate) fn after_startup(cpu: &mut Cpu<'_>) -> Result<()> {
    drain(cpu, tick_8(cpu)?)
}

pub(crate) fn finish(cpu: &Cpu<'_>, wfm_on_b: bool) -> Result<()> {
    // The Home batch depends on persisted settings. Keep the initial
    // exchange exact and validate this batch as ordinary ARM traffic.
    // At tick 110, resuming WFM on band B leaves task 15 in state 7
    // while the broadcast receiver's timer runs, even when A is selected.
    let expected_state = if wfm_on_b { 7 } else { 4 };
    let expected_sent = STARTUP_COMMANDS.len() + tick_8(cpu)?.len();
    ensure!(
        cpu.get_data().devices.peer.sent == u32::try_from(expected_sent)?
            && num(cpu, STATE, 2)? == expected_state
            && pending(cpu)?,
        "incomplete DSP exchange"
    );
    Ok(())
}

pub(crate) fn pending(cpu: &Cpu<'_>) -> Result<bool> {
    let published = num(cpu, TX, 1)? & 0x80 != 0;
    ensure!(
        num(cpu, BUSY, 1)? == u32::from(published) && (published || num(cpu, QUEUE, 2)? == 0),
        "inconsistent DSP transmit queue"
    );
    Ok(published)
}

/// Check the 20-byte envelope for one published message. Payloads pass
/// through without interpretation. IRQ 29 can publish another message.
pub(crate) fn acknowledge(cpu: &mut Cpu<'_>) -> Result<()> {
    let (packet, next) = outbound(cpu)?;
    cpu.mem_write(TX, &[packet[0] & 0x7f])?;
    deliver_one(cpu, 29)?;
    cpu.get_data_mut().devices.peer.sent = next;
    Ok(())
}

fn outbound(cpu: &Cpu<'_>) -> Result<([u8; 20], u32)> {
    let count = cpu.get_data().devices.peer.sent;
    let next = count
        .checked_add(1)
        .context("DSP transmit count overflow")?;
    let mut packet = [0u8; 20];
    cpu.mem_read(TX, &mut packet)?;
    let [group, _, sequence, length, ..] = packet;
    // CONTROL counts enqueued packets, including the outstanding one. The
    // firmware assigns sequence numbers before publishing the next packet.
    let queued = num(cpu, QUEUE, 2)?;
    ensure!(
        (0x80..=0x85).contains(&group)
            && sequence == count.to_le_bytes()[0]
            && length <= 16
            && num(cpu, CONTROL, 1)? == (next.wrapping_add(queued) & 0xff),
        "invalid DSP transmit header"
    );
    Ok((packet, next))
}

#[cfg(test)]
mod tests {
    mod dsp;

    use std::collections::BTreeMap;
    use std::env;
    use std::path::PathBuf;

    use anyhow::{Context, Result};

    use crate::images::digest;
    use crate::machine::{create, num, word};
    use crate::nor::{CAPACITY, Nor};
    use crate::{DspMode, Images, Key, Radio, Telemetry, View};
    use unicorn_engine::Prot;

    const HOME: &str = "d6eb1014f27f43d993816603a1783c2d4933ffdce02dd10b94701981878d3f15";

    #[test]
    fn reject_bad_mailboxes_before_clearing_publication() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        for address in [super::TX, super::CONTROL & !4095, super::QUEUE & !4095] {
            cpu.mem_map(address, 4096, Prot::READ | Prot::WRITE)?;
        }
        word(&mut cpu, super::CONTROL, 1)?;
        let good = u32::from_le_bytes([0x80, 0x11, 0, 0]);
        word(&mut cpu, super::TX, good)?;
        assert!(super::pending(&cpu).is_err());
        cpu.mem_write(super::BUSY, &[1])?;
        assert!(super::pending(&cpu)?);
        for packet in [
            [0x86, 0x11, 0, 0],  // unknown group
            [0x80, 0x11, 1, 0],  // skipped sequence
            [0x80, 0x11, 0, 17], // mailbox holds at most 16 payload bytes
        ] {
            cpu.mem_write(super::TX, &packet)?;
            assert!(super::acknowledge(&mut cpu).is_err());
            assert_eq!(num(&cpu, super::TX, 4)?, u32::from_le_bytes(packet));
        }
        word(&mut cpu, super::TX, good)?;
        word(&mut cpu, super::QUEUE, 1)?;
        assert!(super::acknowledge(&mut cpu).is_err());
        assert_eq!(num(&cpu, super::TX, 4)?, good);
        assert_eq!(cpu.get_data().devices.peer.sent, 0);
        Ok(())
    }

    #[test]
    fn tick_8_follows_menu_102_and_rejects_invalid_settings()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        cpu.mem_map(0xc0c0_1000, 4096, Prot::READ | Prot::WRITE)?;
        for (setting, expected) in [
            (0, &[0x8320, 0x8011][..]),
            (1, &[0x8320][..]),
            (2, &[0x8320][..]),
        ] {
            cpu.mem_write(super::MENU_102_SETTING, &[setting])?;
            assert_eq!(super::tick_8(&cpu)?, expected, "setting {setting}");
        }
        for setting in [3, 0xff] {
            cpu.mem_write(super::MENU_102_SETTING, &[setting])?;
            assert!(
                super::tick_8(&cpu).is_err(),
                "accepted menu 102 setting {setting}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn edited_runtime_builder_cannot_publish_a_different_command()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut images = Images::load(&dir, boot.as_deref())?;
        // Change MVK.S2 0x90,B4 to 0x92 without changing the ARM code.
        *images.dsp.get_mut(0x45b2d).context("command operand")? = 0x56;
        let mut radio = Radio::with_dsp(images, DspMode::Reply)?;
        assert!(
            radio
                .dsp_report()?
                .contains("0x80005b20  group=0x00  command=0x92  length=1")
        );
        let snapshot = |r: &Radio| -> Result<_> {
            Ok((
                r.telemetry(),
                r.cpu.mem_read_as_vec(super::RX, 20)?,
                num(&r.cpu, super::CONTROL, 4)?,
                r.cpu.get_data().devices.irq_counts.get(&30).copied(),
            ))
        };
        let before = snapshot(&radio)?;
        let error = radio
            .dsp_status_value(1)
            .err()
            .context("published edited command")?;
        assert!(
            error
                .to_string()
                .contains("incompatible DSP header at 0x80005b20")
        );
        assert_eq!(before, snapshot(&radio)?);
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn runtime_mailbox_and_serial_counts() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Reply)?;
        let startup = Telemetry {
            ticks: 110,
            dsp_sent: 12,
            dsp_replies: 1,
            dsp_timeouts: 0,
            uart_transfers: [25, 1],
            uart_bytes: [74, 10],
            ..Telemetry::default()
        };
        assert_eq!(radio.telemetry(), startup);
        let mut expected = radio.uart_output(0)?.to_vec();
        assert_eq!(
            crate::images::hex(&radio.uart_digest(0)?),
            digest(&expected)
        );
        assert!(radio.uart_digest(2).is_err());
        for n in 1..=8 {
            radio.dsp_status()?;
            assert_eq!(
                radio.telemetry(),
                Telemetry {
                    dsp_replies: n + 1,
                    dsp_last_status: Some(0),
                    uart_transfers: [25 + n * 4, 1],
                    uart_bytes: [74 + u64::from(n) * 20, 10],
                    ..startup
                }
            );
        }
        // Complete the one-byte receive sequence, including wrap to zero.
        // Also exercise the bounded per-port transmit history with the
        // UART0 response observed on a freshly booted V1.03 radio.
        for status in 9..=255 {
            radio.dsp_status_value(status)?;
        }
        radio.dsp_status_value(0)?;
        assert_eq!(radio.telemetry().dsp_replies, 257);
        assert_eq!(radio.telemetry().dsp_last_status, Some(0));
        let uart = radio.uart_output(0)?;
        assert_eq!(uart.len(), 4096);
        expected.extend_from_slice(&b"J01\ra834\rK0020\ra834\r".repeat(256));
        assert!(expected.ends_with(uart));
        assert_eq!(
            crate::images::hex(&radio.uart_digest(0)?),
            digest(&expected)
        );
        assert_eq!(radio.uart_output(1)?, [16, 0, 245, 1, 0, 1, 7, 1, 16, 3]);
        assert_eq!(
            crate::images::hex(&radio.uart_digest(1)?),
            digest(radio.uart_output(1)?)
        );
        radio.set_fm_mode(true)?;
        assert_eq!(radio.telemetry().dsp_sent, 14);
        assert_eq!(radio.cpu.get_data().devices.irq_counts.get(&29), Some(&14));
        assert!(!super::pending(&radio.cpu)?);
        radio.reload()?;
        assert_eq!(radio.telemetry().dsp_replies, 1);
        assert_eq!(radio.telemetry().uart_transfers, [26, 1]);
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn receiver_inputs_drive_independent_meter_rows() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Reply)?;
        radio.receiver_samples(0, 0)?;
        let baseline = crate::display::frame(&radio.cpu)?;
        for (a, b, rows) in [(128, 0, 32..43), (0, 128, 131..142)] {
            let ticks = radio.telemetry().ticks;
            radio.receiver_samples(a, b)?;
            assert_eq!(radio.telemetry().ticks, ticks + 10);
            assert_eq!(radio.telemetry().receiver_samples, [a, b]);
            let frame = crate::display::frame(&radio.cpu)?;
            let mut changed = 0;
            for (offset, (old, new)) in baseline.iter().zip(frame).enumerate() {
                if *old != new {
                    let x = offset / 2 % crate::WIDTH;
                    let y = offset / 2 / crate::WIDTH;
                    assert!(
                        rows.contains(&y) && (4..150).contains(&x),
                        "changed ({x}, {y})"
                    );
                    changed += 1;
                }
            }
            // Nine segments cover 138 pixels per row on the RGB565 LCD.
            assert_eq!(changed, 138 * 11 * 2);
            radio.receiver_samples(0, 0)?;
            assert_eq!(crate::display::frame(&radio.cpu)?, baseline);
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn startup_reply_and_timeout() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let grid = "959fc596783671f0e0d2135ae2c5bca0ae04fffc379c206a185131aa62a8e394";
        let group = "759f22d7d49c19fa835ac2e1b502f0b531796b8195a25ec31854b4b604d18e70";
        let item = "0a08d716f9323f5e72eab3e744d8fc4f8129de38618037e28020561c57c17063";
        for mode in [DspMode::Timeout, DspMode::Reply] {
            let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, mode)?;
            let reply = mode == DspMode::Reply;
            let devices = &radio.cpu.get_data().devices;
            let expected = if reply {
                // 26 sample transfers and 26 UART completions share IRQ 11.
                BTreeMap::from([(11, 52), (29, 12), (30, 1), (74, 110), (76, 16)])
            } else {
                BTreeMap::from([(74, 110), (75, 601)])
            };
            assert_eq!(devices.irq_counts, expected);
            assert_eq!(devices.dsp_timeouts, u32::from(!reply));
            let peer = &devices.peer;
            assert_eq!(
                (peer.transfers, peer.samples, peer.sent),
                if reply { (26, 16, 12) } else { (0, 0, 0) }
            );
            assert_eq!(
                digest(&devices.card.disk),
                "cfb4c0f3e4b5900694c1948c3a08760942001518434bffa0160d36337e07b651"
            );
            assert_eq!(radio.frame_digest()?, HOME);
            for (key, view, code, frame) in [
                (Key::Menu, View::Grid, None, grid),
                (Key::Enter, View::Group, Some("10-"), group),
                (Key::Enter, View::Item, Some("100"), item),
                (Key::Left, View::Group, Some("10-"), group),
                (Key::Left, View::Grid, None, grid),
                (Key::Menu, View::Home, None, HOME),
            ] {
                radio.press(key)?;
                let screen = radio.screen()?;
                assert_eq!((screen.state, screen.code.as_deref()), (view, code));
                assert_eq!(radio.frame_digest()?, frame);
            }
            assert_eq!(radio.cpu.get_data().devices.key_irqs, 6);
            assert_eq!(radio.cpu.get_data().nor.bus_writes, 0);
            if !reply {
                let before = radio.telemetry();
                assert!(radio.dsp_status().is_err());
                assert!(radio.receiver_samples(128, 128).is_err());
                assert!(radio.uart_receive(0, b"\r").is_err());
                assert_eq!(radio.uart_output(1)?, []);
                assert_eq!(radio.telemetry(), before);
            }
        }
        Ok(())
    }
}
