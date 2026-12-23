// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Run the ARM and DSP in the same session. Only peripheral events move
//! time forward. An ARM command needs INT9 and one audio completion before
//! IRQ 29. An outgoing DSP publication needs the ARM's own IRQ 30 clear.

mod audio;
#[cfg(test)]
mod playback;
#[cfg(test)]
mod recording;

use super::{CONTROL, RX, TX, bridge, outbound, pending, sample_startup};
use crate::machine::{Cpu, num};
use crate::{Radio, devices, dsp, irq, mic, nor::Activity, serial};
use anyhow::{Context as _, Result, ensure};

const AMBE_PAGE: u64 = 0xc0c4_e300;

#[derive(Clone)]
pub(crate) struct Session {
    link: dsp::Link,
    shared: Vec<u8>,
    blocks: u64,
    output: [u32; 96],
    failed: bool,
    phase: u32,
    adc: devices::AdcClock,
    audio: audio::Audio,
}

impl Radio {
    /// Audio completions since reaching Home, including command frames.
    /// Returns `None` for sessions without an executing DSP.
    #[must_use]
    pub fn dsp_blocks(&self) -> Option<u64> {
        self.cpu.get_data().dsp.as_ref().map(|s| s.blocks)
    }

    /// Exchange one serial audio block on the running DSP. Input rows have
    /// six words, with band A in column 0 and band B in column 3. The
    /// returned 24 rows have four words each. See [`dsp::serial_pcm`].
    /// The DMA transfer drains the previous contents of a bank before
    /// processing the new input. Every twenty input blocks advance one tick.
    ///
    /// # Errors
    ///
    /// Requires firmware mode. A failed block requires a restart or rewind.
    pub fn dsp_input(&mut self, input: &[u32; 144]) -> Result<[u32; 96]> {
        ensure!(
            self.cpu.get_data().dsp.is_some(),
            "DSP input requires firmware mode"
        );
        timed_frame(&mut self.cpu, Some(input), true)?;
        self.dsp_output()
            .copied()
            .context("missing DSP audio output")
    }

    /// Last serial TX bank drained by the live DSP after reaching Home.
    /// Each of the 24 rows contains four words. No audio device is opened.
    #[must_use]
    pub fn dsp_output(&self) -> Option<&[u32; 96]> {
        let session = self.cpu.get_data().dsp.as_ref()?;
        (session.blocks > 0 && !session.failed).then_some(&session.output)
    }

    #[cfg(test)]
    pub(crate) fn dsp_memory(&self, address: u32, width: usize) -> Result<u64> {
        let session = self
            .cpu
            .get_data()
            .dsp
            .as_ref()
            .context("missing DSP session")?;
        session.link.load(address, width)
    }
}

// The stock DSP sees an erased AMBE footer. The ARM records its status
// on page E3. Replacing an existing page also retires the previous slot.
fn ambe_commit(
    cpu: &Cpu<'_>,
    before: Activity,
    mut page: Vec<u8>,
    replacing: bool,
) -> Result<Activity> {
    let nor = &cpu.get_data().nor;
    if nor.activity() != before {
        let byte = page.get_mut(0xee).context("short AMBE page")?;
        ensure!(*byte == 0xff, "unexpected prior AMBE status {}", *byte);
        *byte = 1;
        let committed = if replacing {
            nor.replaced_page(before)
        } else {
            nor.created_page(before)
        };
        ensure!(
            committed
                && !nor.is_pending()
                && cpu.mem_read_as_vec(AMBE_PAGE, 256)? == page
                && nor.committed_page(0x84, 0xe3, &page),
            "unexpected DSP startup settings commit"
        );
    }
    Ok(nor.activity())
}

pub(crate) fn start(cpu: &mut Cpu<'_>, before: Activity) -> Result<Activity> {
    let page = cpu.mem_read_as_vec(AMBE_PAGE, 256)?;
    let existing = cpu.get_data().nor.active_page(0x84, 0xe3)?;
    ensure!(
        existing.is_none_or(|saved| saved == page.as_slice()),
        "AMBE settings mirror differs from committed page"
    );
    let replacing = existing.is_some();
    let bridge::Startup { link, hooks, .. } = bridge::startup_exchange(cpu, |_| Ok(()))?;
    let checkpoint = ambe_commit(cpu, before, page, replacing)?;
    sample_startup(cpu, hooks)?;
    cpu.get_data_mut().dsp = Some(Box::new(Session {
        link,
        shared: vec![0; 0x2_0000],
        blocks: 0,
        output: [0; 96],
        failed: false,
        phase: 0,
        adc: devices::AdcClock::default(),
        audio: audio::Audio::default(),
    }));
    // Keep UART completions held until all startup batches have run.
    drain(cpu, &super::STARTUP_COMMANDS)?;
    devices::finish_startup_with(cpu, false, true, |cpu| drain(cpu, super::tick_8(cpu)?))?;
    serial::activate(cpu)?;
    // Continuous ADC sampling after the first tune needs the no-carrier
    // noise floor. Startup zeros on channels 6 and 7 would open squelch.
    let _samples = cpu
        .get_data_mut()
        .devices
        .peer
        .receiver_samples
        .get_or_insert([127; 2]);
    let session = cpu.get_data_mut().dsp.as_mut().context("lost DSP")?;
    session.blocks = 0;
    Ok(checkpoint)
}

fn drain(cpu: &mut Cpu<'_>, expected: &[u16]) -> Result<()> {
    for &prefix in expected {
        ensure!(
            pending(cpu)? && num(cpu, TX, 2)? == u32::from(prefix.swap_bytes()),
            "incorrect DSP startup command"
        );
        command(cpu)?;
    }
    ensure!(!pending(cpu)?, "extra DSP startup command");
    Ok(())
}

pub(crate) fn command(cpu: &mut Cpu<'_>) -> Result<()> {
    let (packet, next) = outbound(cpu)?;
    frame(cpu, Some((packet, next)), None)
        .with_context(|| format!("DSP command {:02x?}", &packet[..4]))
}

// While the serial clock runs, allow one INT9 command per INT8
// completion. IRQ 29 or a timer can publish a follow-up. Leave it in
// the ARM mailbox for the next block so adjacent samples stay together.
// UART DMA keeps running throughout.
fn timed_frame(cpu: &mut Cpu<'_>, input: Option<&[u32; 144]>, sample: bool) -> Result<()> {
    serial::defer_dsp(cpu, |cpu| {
        let mut adc = cpu
            .get_data()
            .dsp
            .as_ref()
            .context("missing DSP session")?
            .adc;
        if sample && adc.advance(cpu)? {
            mic::drain(cpu, 255)?;
            devices::compare(cpu)?;
            mic::drain(cpu, 255)?;
        }
        let request = pending(cpu)?.then(|| outbound(cpu)).transpose()?;
        frame(cpu, request, input)?;
        let session = cpu
            .get_data_mut()
            .dsp
            .as_mut()
            .context("missing DSP session")?;
        session.adc = adc;
        session.phase = (session.phase + 1) % dsp::Block::BLOCKS_PER_TICK;
        let tick = session.phase == 0;
        irq::service(cpu)?;
        if tick {
            irq::timer(cpu)?;
        }
        Ok(())
    })
}

pub(crate) fn advance(cpu: &mut Cpu<'_>, sample: bool) -> Result<()> {
    for _ in 0..dsp::Block::BLOCKS_PER_TICK {
        timed_frame(cpu, None, sample)?;
    }
    Ok(())
}

fn frame(
    cpu: &mut Cpu<'_>,
    request: Option<([u8; 20], u32)>,
    input: Option<&[u32; 144]>,
) -> Result<()> {
    // Deliver only single IRQs while the paired CPU is borrowed. The
    // outer service loop handles newly queued commands after restoration.
    let mut session = cpu
        .get_data_mut()
        .dsp
        .take()
        .context("missing DSP session")?;
    let result = session.step(cpu, request, input).with_context(|| {
        format!(
            "live DSP block +{} at ARM tick {}",
            session.blocks + 1,
            cpu.get_data().devices.ticks
        )
    });
    session.failed = result.is_err();
    cpu.get_data_mut().dsp = Some(session);
    result
}

impl Session {
    fn step(
        &mut self,
        cpu: &mut Cpu<'_>,
        request: Option<([u8; 20], u32)>,
        input: Option<&[u32; 144]>,
    ) -> Result<()> {
        ensure!(!self.failed, "restart after a DSP execution error");
        let mut local = [0; 144];
        self.audio.input(cpu, &mut local)?;
        let input = input.unwrap_or(&local);
        cpu.mem_read(TX, &mut self.shared)?;
        if let Some((address, length)) = self.link.playback_read()? {
            let mut bytes = [0; dsp::Link::PLAYBACK_FRAME_BYTES];
            let frame = bytes
                .get_mut(..length)
                .context("short DSP playback frame")?;
            cpu.mem_read(u64::from(address), frame)?;
            self.link.sync_playback(address, frame)?;
        }
        let replies = cpu.get_data().devices.peer.replies;
        self.output = self
            .link
            .live_frame(&self.shared, input, request.is_some(), replies)?;
        self.link.track_recording()?;
        let shared = self.link.shared()?;
        cpu.mem_write(TX, shared)?;
        if let Some((mut packet, next)) = request {
            packet[0] &= 0x7f;
            ensure!(
                shared.starts_with(&packet),
                "DSP did not clear the ARM command"
            );
            irq::deliver_one(cpu, 29)?;
            cpu.get_data_mut().devices.peer.sent = next;
        }
        let header = num(cpu, RX, 4)?;
        if header & 0x80 != 0 {
            let sequence = replies.to_le_bytes()[0];
            let packet: &[u8; 20] = shared
                .get(0x80..0x94)
                .context("short DSP status")?
                .try_into()?;
            ensure!(
                valid_message(packet, sequence) && num(cpu, CONTROL + 1, 1)? == u32::from(sequence),
                "unexpected live DSP message {packet:02x?}"
            );
            if let Some((offset, length)) = aprs_ring_range(packet) {
                let ring = dsp::aprs_ring(&self.link)?;
                sync_aprs_ring(cpu, ring, offset, length)?;
            }
            if let Some(buffer) = recording_buffer(packet) {
                let (address, bytes) = self.link.take_recording_dirty(buffer)?;
                if !bytes.is_empty() {
                    cpu.mem_write(u64::from(address), bytes)?;
                }
            }
            irq::deliver_one(cpu, 30)?;
            let cleared = num(cpu, RX, 4)?;
            ensure!(
                cleared == header & !0x80
                    && num(cpu, CONTROL + 1, 1)? == u32::from(sequence.wrapping_add(1))
                    && num(cpu, CONTROL + 3, 1)? == u32::from(sequence),
                "ARM did not acknowledge the DSP message"
            );
            self.link.acknowledge(cleared)?;
            cpu.get_data_mut().devices.peer.replies = replies
                .checked_add(1)
                .context("DSP receive count overflow")?;
        }
        self.audio.capture(&self.output);
        self.blocks += 1;
        Ok(())
    }
}

// Group 1 command 0x94 reports the next recording buffer selector in
// the second payload byte. The ARM reads the other buffer.
fn recording_buffer(packet: &[u8; 20]) -> Option<usize> {
    let &[0x81, 0x94, _, 2, 0 | 2, next, ..] = packet else {
        return None;
    };
    if next > 1 {
        return None;
    }
    Some(1 - usize::from(next))
}

// Group 3 command 0x91 carries the ring offset and frame length in its
// four payload bytes. The ring itself lives in ARM DDR.
const fn aprs_ring_range(packet: &[u8; 20]) -> Option<(u16, u16)> {
    let &[
        0x83,
        0x91,
        _,
        4,
        offset_lo,
        offset_hi,
        length_lo,
        length_hi,
        ..,
    ] = packet
    else {
        return None;
    };
    Some((
        u16::from_le_bytes([offset_lo, offset_hi]),
        u16::from_le_bytes([length_lo, length_hi]),
    ))
}

// Split the notified range at the end of the ring so a wrapped frame
// writes both ends without touching unrelated bytes.
fn ring_slices(ring: &[u8], offset: u16, length: u16) -> Result<[&[u8]; 2]> {
    let ring_bytes = usize::try_from(dsp::APRS_RING_BYTES)?;
    ensure!(ring.len() == ring_bytes, "short DSP APRS ring");
    let offset = usize::from(offset);
    let length = usize::from(length);
    ensure!(
        offset < ring_bytes && length > 0 && length <= ring_bytes,
        "invalid DSP APRS ring range"
    );
    let first = length.min(ring_bytes - offset);
    let head = ring
        .get(offset..offset + first)
        .context("short DSP APRS ring")?;
    let tail = length - first;
    let rest = ring.get(..tail).context("short DSP APRS ring")?;
    Ok([head, rest])
}

fn sync_aprs_ring(cpu: &mut Cpu<'_>, ring: &[u8], offset: u16, length: u16) -> Result<()> {
    let [head, tail] = ring_slices(ring, offset, length)?;
    let base = u64::from(dsp::APRS_RING);
    let address = base
        .checked_add(u64::from(offset))
        .context("DSP APRS ring address overflow")?;
    cpu.mem_write(address, head)?;
    if !tail.is_empty() {
        cpu.mem_write(base, tail)?;
    }
    Ok(())
}

// The DSP writes the entire sixteen-byte payload even for zero-length
// messages. Reject stale bytes before letting IRQ 30 consume the row.
fn valid_message(packet: &[u8; 20], sequence: u8) -> bool {
    let &[
        group,
        command,
        wire,
        length,
        first,
        second,
        ref padding @ ..,
    ] = packet;
    if let Some((offset, ring_length)) = aprs_ring_range(packet) {
        return wire == sequence
            && u32::from(offset) < dsp::APRS_RING_BYTES
            && ring_length > 0
            && u32::from(ring_length) <= dsp::APRS_RING_BYTES
            && packet
                .get(8..)
                .is_some_and(|rest| rest.iter().all(|&byte| byte == 0));
    }
    if wire != sequence || *padding != [0; 14] {
        return false;
    }
    matches!(
        (group, command, length, first, second),
        (0x80, 0x92, 2, 0 | 1, 0 | 3)
            | (0x80, 0x92, 2, 2, 0)
            | (0x80, 0x90, 1, 0, 0)
            | (0x81, 0x90 | 0x92, 1, 0 | 1, 0)
            | (0x81, 0x94 | 0x95, 2, 1, 0)
            | (0x81, 0x94, 2, 0 | 2, 0 | 1)
            | (0x81, 0x95, 2, 0 | 2 | 3, 0 | 1)
            | (0x84 | 0x85, 0x90, 1, 0..=2, 0)
            | (0x84 | 0x85, 0xa7, 2, 0xb8, 0x0b)
            // Mode-specific posts and DV frame sync carry a zero-length payload.
            | (0x84 | 0x85, 0xad | 0xac, 0, 0, 0)
            // DV flag responses (0xaa) and mode 2 (0xa0) report group 4 or
            // 5 with one flag byte and zero padding.
            | (0x84 | 0x85, 0xaa | 0xa0, 1, 0 | 1, 0)
            // Valid D-STAR header builders report group 4 or 5 command 0xa4
            // with one zero payload byte.
            | (0x84 | 0x85, 0xa4, 1, 0, 0)
            // Damaged D-STAR PFCS status (builders 0x80005d60 and
            // 0x80005da0) reports group 4 or 5 command 0xaf with one byte
            // set to 2.
            | (0x84 | 0x85, 0xaf, 1, 2, 0)
    )
}

#[cfg(test)]
mod tests {
    use super::recording::{start_recording, stop_recording};
    use super::{aprs_ring_range, recording_buffer, ring_slices, valid_message};
    use crate::{DspMode, Images, Radio, dsp};
    use anyhow::{Context as _, Result};
    use std::{env, path::PathBuf};

    // Intentional test-only staging address. The guest copies the
    // 0x7d00-byte recording buffer from RECORDING_DDR (0xc3d2_0000) to
    // this address at 0xc001d2f0 before reading it.
    const RECORDING_STAGING_DDR: u64 = 0xc3c0_0000;

    fn check(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn recording_sync_preserves_nonzero_audio_and_silence() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut nonzero = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
        start_recording(&mut nonzero)?;
        nonzero.set_signal(144_000_000, 128)?;
        let mut input = [0; 144];
        input[7 * 6] = 0x2000_0000;
        let _ = nonzero.dsp_input(&input)?;
        for _ in 0..12 {
            let _ = nonzero.dsp_input(&[0; 144])?;
        }
        nonzero.advance(100)?;
        stop_recording(&mut nonzero)?;
        nonzero.advance(1)?;
        let ring = nonzero.cpu.mem_read_as_vec(
            RECORDING_STAGING_DDR,
            usize::try_from(dsp::RECORDING_BUFFER_BYTES)?,
        )?;
        assert!(
            ring.iter().any(|&byte| byte != 0),
            "nonzero recording was silent"
        );
        let mut silent = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, DspMode::Firmware)?;
        start_recording(&mut silent)?;
        silent.set_signal(144_000_000, 128)?;
        silent.advance(100)?;
        stop_recording(&mut silent)?;
        silent.advance(1)?;
        let ring = silent.cpu.mem_read_as_vec(
            RECORDING_STAGING_DDR,
            usize::try_from(dsp::RECORDING_BUFFER_BYTES)?,
        )?;
        assert!(
            ring.iter().all(|&byte| byte == 0),
            "silent recording had nonzero bytes"
        );
        Ok(())
    }

    #[test]
    fn channel_tone_reports_require_one_level_byte() -> Result<(), Box<dyn std::error::Error>> {
        for group in [0x84, 0x85] {
            let mut packet = [0; 20];
            packet[..4].copy_from_slice(&[group, 0x90, 0xff, 1]);
            for level in 0..=3 {
                packet[4] = level;
                assert_eq!(valid_message(&packet, 0xff), level <= 2);
            }
            packet[4] = 2;
            packet[5] = 1;
            assert!(!valid_message(&packet, 0xff));
            packet[5] = 0;
            packet[3] = 2;
            check(!valid_message(&packet, 0xff), "accepted wrong length")?;
        }
        Ok(())
    }

    #[test]
    fn live_packets_require_the_wire_sequence_and_cleared_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        for header in [
            [0x80, 0x92, 255, 2, 1, 3],
            [0x80, 0x92, 255, 2, 2, 0],
            [0x80, 0x90, 255, 1, 0, 0],
            [0x81, 0x90, 255, 1, 1, 0],
            [0x81, 0x90, 255, 1, 0, 0],
            [0x81, 0x92, 255, 1, 1, 0],
            [0x81, 0x92, 255, 1, 0, 0],
            [0x81, 0x94, 255, 2, 1, 0],
            [0x81, 0x94, 255, 2, 2, 0],
            [0x81, 0x94, 255, 2, 2, 1],
            [0x81, 0x94, 255, 2, 0, 0],
            [0x81, 0x94, 255, 2, 0, 1],
            [0x84, 0xa7, 255, 2, 0xb8, 0x0b],
            [0x85, 0xad, 255, 0, 0, 0],
            [0x84, 0xaa, 255, 1, 0, 0],
            [0x84, 0xaa, 255, 1, 1, 0],
            [0x85, 0xaa, 255, 1, 0, 0],
            [0x85, 0xaa, 255, 1, 1, 0],
            [0x84, 0xac, 255, 0, 0, 0],
            [0x85, 0xac, 255, 0, 0, 0],
            [0x84, 0xa0, 255, 1, 0, 0],
            [0x84, 0xa0, 255, 1, 1, 0],
            [0x85, 0xa0, 255, 1, 0, 0],
            [0x85, 0xa0, 255, 1, 1, 0],
            [0x84, 0xa4, 255, 1, 0, 0],
            [0x85, 0xa4, 255, 1, 0, 0],
            [0x84, 0xaf, 255, 1, 2, 0],
            [0x85, 0xaf, 255, 1, 2, 0],
        ] {
            let mut packet = [0; 20];
            packet[..6].copy_from_slice(&header);
            assert!(valid_message(&packet, 255), "packet {header:x?}");
            assert!(!valid_message(&packet, 0), "incorrect sequence {header:x?}");
            if header[0] == 0x81 {
                let mut invalid = packet;
                if header[1] == 0x94 {
                    invalid[4] = 3;
                    assert!(!valid_message(&invalid, 255), "unexpected recording flag");
                    invalid[4] = 0xff;
                    assert!(!valid_message(&invalid, 255), "unexpected recording flag");
                    invalid[4] = packet[4];
                    invalid[5] = 2;
                    assert!(
                        !valid_message(&invalid, 255),
                        "unexpected recording selector"
                    );
                } else {
                    invalid[4] = 2;
                    assert!(!valid_message(&invalid, 255), "unexpected FM level");
                    invalid[4] = packet[4];
                    invalid[5] = 1;
                    assert!(!valid_message(&invalid, 255), "extra FM payload");
                }
            }
            packet[19] = 1;
            assert!(!valid_message(&packet, 255), "stale data {header:x?}");
            packet[19] = 0;
            packet[3] += 1;
            assert!(!valid_message(&packet, 255), "incorrect length {header:x?}");
        }
        for (length, first, second) in [(1, 2, 0), (3, 2, 0), (2, 3, 0), (2, 2, 1), (2, 2, 3)] {
            let mut invalid = [0; 20];
            invalid[..6].copy_from_slice(&[0x80, 0x92, 255, length, first, second]);
            check(
                !valid_message(&invalid, 255),
                "accepted invalid reset packet",
            )?;
        }
        Ok(())
    }

    #[test]
    fn playback_control_requires_active_flag_and_zero_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        for (first, second) in [(1, 0), (3, 0), (3, 1), (2, 0), (2, 1), (0, 0), (0, 1)] {
            let mut packet = [0; 20];
            packet[..6].copy_from_slice(&[0x81, 0x95, 0xff, 2, first, second]);
            assert!(valid_message(&packet, 0xff), "valid playback control");
            assert!(!valid_message(&packet, 0xfe), "wrong sequence");
        }
        let mut packet = [0; 20];
        packet[..6].copy_from_slice(&[0x81, 0x95, 0xff, 2, 1, 0]);
        for (index, value) in [
            (0, 0x80),
            (0, 0x82),
            (0, 0x83),
            (0, 0x84),
            (0, 0x85),
            (1, 0x93),
            (1, 0x96),
            (1, 0x97),
            (2, 0xfe),
            (3, 1),
            (3, 3),
            (4, 0xff),
            (5, 1),
            (5, 2),
            (5, 0xff),
        ] {
            let mut wrong = packet;
            if let Some(byte) = wrong.get_mut(index) {
                *byte = value;
            }
            assert!(
                !valid_message(&wrong, 0xff),
                "accepted playback byte {index}={value:#x}"
            );
        }
        for (first, second) in [(1, 1), (3, 2), (0, 2), (2, 2), (0xff, 0xff)] {
            let mut wrong = packet;
            wrong[4] = first;
            wrong[5] = second;
            check(
                !valid_message(&wrong, 0xff),
                "accepted invalid playback payload",
            )?;
        }
        for index in 6..20 {
            let mut wrong = packet;
            if let Some(byte) = wrong.get_mut(index) {
                *byte = 1;
            }
            assert!(
                !valid_message(&wrong, 0xff),
                "accepted playback payload byte {index}"
            );
        }
        Ok(())
    }

    #[test]
    fn recording_control_requires_active_flag_and_zero_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        for (first, second, buffer) in [
            (1, 0, None),
            (2, 0, Some(1)),
            (2, 1, Some(0)),
            (0, 0, Some(1)),
            (0, 1, Some(0)),
        ] {
            let mut packet = [0; 20];
            packet[..6].copy_from_slice(&[0x81, 0x94, 0xff, 2, first, second]);
            assert!(valid_message(&packet, 0xff), "valid recording control");
            assert!(!valid_message(&packet, 0xfe), "wrong sequence");
            assert_eq!(recording_buffer(&packet), buffer, "recording buffer");
        }
        for (first, second) in [(0, 2), (1, 1), (2, 2), (3, 0), (3, 1)] {
            let mut packet = [0; 20];
            packet[..6].copy_from_slice(&[0x81, 0x94, 0xff, 2, first, second]);
            check(
                !valid_message(&packet, 0xff),
                "accepted invalid recording payload",
            )?;
            assert_eq!(recording_buffer(&packet), None, "invalid recording buffer");
        }
        let mut packet = [0; 20];
        packet[..6].copy_from_slice(&[0x81, 0x94, 0xff, 2, 2, 1]);
        for (index, value) in [
            (0, 0x80),
            (0, 0x82),
            (0, 0x84),
            (0, 0x85),
            (1, 0x90),
            (1, 0x92),
            (1, 0x96),
            (3, 1),
            (3, 3),
        ] {
            let mut wrong = packet;
            if let Some(byte) = wrong.get_mut(index) {
                *byte = value;
            }
            assert!(
                !valid_message(&wrong, 0xff),
                "accepted byte {index}={value:#x}"
            );
        }
        for index in 6..20 {
            let mut wrong = packet;
            if let Some(byte) = wrong.get_mut(index) {
                *byte = 1;
            }
            assert!(
                !valid_message(&wrong, 0xff),
                "accepted payload byte {index}"
            );
        }
        Ok(())
    }

    #[test]
    fn dv_frame_sync_requires_zero_payload() -> Result<(), Box<dyn std::error::Error>> {
        for group in [0x84, 0x85] {
            let mut packet = [0; 20];
            packet[..4].copy_from_slice(&[group, 0xac, 0xff, 0]);
            assert!(valid_message(&packet, 0xff), "group {group:#x}");
            assert!(!valid_message(&packet, 0xfe), "group {group:#x}");
            for (index, value) in [(0, 0x86), (1, 0xab), (3, 1)] {
                let mut wrong = packet;
                if let Some(byte) = wrong.get_mut(index) {
                    *byte = value;
                }
                assert!(
                    !valid_message(&wrong, 0xff),
                    "group {group:#x} accepted byte {index}={value:#x}"
                );
            }
            for index in 4..20 {
                let mut wrong = packet;
                if let Some(byte) = wrong.get_mut(index) {
                    *byte = 1;
                }
                check(
                    !valid_message(&wrong, 0xff),
                    "accepted DV frame sync payload",
                )?;
            }
        }
        Ok(())
    }

    #[test]
    fn dv_mode_two_requires_one_flag_byte() -> Result<(), Box<dyn std::error::Error>> {
        for group in [0x84, 0x85] {
            for flag in [0, 1] {
                let mut packet = [0; 20];
                packet[..6].copy_from_slice(&[group, 0xa0, 0xff, 1, flag, 0]);
                assert!(valid_message(&packet, 0xff), "group {group:#x} flag {flag}");
                assert!(
                    !valid_message(&packet, 0xfe),
                    "group {group:#x} flag {flag}"
                );
                for (index, value) in [
                    (0, 0x86),
                    (1, 0xa1),
                    (1, 0xa2),
                    (1, 0xa5),
                    (3, 0),
                    (3, 2),
                    (4, 2),
                    (5, 1),
                ] {
                    let mut wrong = packet;
                    if let Some(byte) = wrong.get_mut(index) {
                        *byte = value;
                    }
                    assert!(
                        !valid_message(&wrong, 0xff),
                        "group {group:#x} flag {flag} accepted byte {index}={value:#x}"
                    );
                }
                for index in 6..20 {
                    let mut wrong = packet;
                    if let Some(byte) = wrong.get_mut(index) {
                        *byte = 1;
                    }
                    assert!(
                        !valid_message(&wrong, 0xff),
                        "group {group:#x} flag {flag} accepted payload byte {index}"
                    );
                }
            }
        }
        let mut wrong = [0; 20];
        wrong[..6].copy_from_slice(&[0x84, 0xac, 0xff, 1, 0, 0]);
        check(
            !valid_message(&wrong, 0xff),
            "accepted frame sync with length 1",
        )?;
        Ok(())
    }

    #[test]
    fn dv_notification_requires_one_byte_flag() -> Result<(), Box<dyn std::error::Error>> {
        for group in [0x84, 0x85] {
            for flag in [0, 1] {
                let mut packet = [0; 20];
                packet[..6].copy_from_slice(&[group, 0xaa, 0xff, 1, flag, 0]);
                assert!(valid_message(&packet, 0xff), "group {group:#x} flag {flag}");
                for (index, value) in [(3, 0), (3, 2), (4, 2), (5, 1), (19, 1)] {
                    let mut wrong = packet;
                    if let Some(byte) = wrong.get_mut(index) {
                        *byte = value;
                    }
                    assert!(
                        !valid_message(&wrong, 0xff),
                        "group {group:#x} accepted byte {index}={value}"
                    );
                }
                let mut wrong = packet;
                wrong[0] = 0x86;
                check(
                    !valid_message(&wrong, 0xff),
                    "accepted group 6 notification",
                )?;
            }
        }
        Ok(())
    }

    #[test]
    fn dv_header_notification_requires_one_zero_byte() -> Result<(), Box<dyn std::error::Error>> {
        for group in [0x84, 0x85] {
            let mut packet = [0; 20];
            packet[..6].copy_from_slice(&[group, 0xa4, 0xff, 1, 0, 0]);
            assert!(valid_message(&packet, 0xff), "group {group:#x}");
            assert!(!valid_message(&packet, 0xfe), "group {group:#x}");
            for (index, value) in [
                (0, 0x04),
                (0, 0x05),
                (0, 0x80),
                (0, 0x81),
                (0, 0x83),
                (0, 0x86),
                (1, 0xa3),
                (1, 0xa5),
                (1, 0xaf),
                (3, 0),
                (3, 2),
                (4, 1),
                (5, 1),
            ] {
                let mut wrong = packet;
                if let Some(byte) = wrong.get_mut(index) {
                    *byte = value;
                }
                assert!(
                    !valid_message(&wrong, 0xff),
                    "group {group:#x} accepted byte {index}={value:#x}"
                );
            }
            for index in 6..20 {
                let mut wrong = packet;
                if let Some(byte) = wrong.get_mut(index) {
                    *byte = 1;
                }
                check(!valid_message(&wrong, 0xff), "accepted DV header payload")?;
            }
        }
        Ok(())
    }

    #[test]
    fn damaged_pfcs_status_requires_value_two_and_zero_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        for group in [0x84, 0x85] {
            let mut packet = [0; 20];
            packet[..6].copy_from_slice(&[group, 0xaf, 0xff, 1, 2, 0]);
            assert!(valid_message(&packet, 0xff), "group {group:#x}");
            assert!(!valid_message(&packet, 0xfe), "group {group:#x}");
            for (index, value) in [
                (0, 0x04),
                (0, 0x05),
                (0, 0x80),
                (0, 0x81),
                (0, 0x83),
                (0, 0x86),
                (1, 0xae),
                (1, 0xb0),
                (3, 0),
                (3, 2),
                (4, 0),
                (4, 1),
                (4, 3),
                (5, 1),
            ] {
                let mut wrong = packet;
                if let Some(byte) = wrong.get_mut(index) {
                    *byte = value;
                }
                assert!(
                    !valid_message(&wrong, 0xff),
                    "group {group:#x} accepted byte {index}={value:#x}"
                );
            }
            for index in 6..20 {
                let mut wrong = packet;
                if let Some(byte) = wrong.get_mut(index) {
                    *byte = 1;
                }
                check(
                    !valid_message(&wrong, 0xff),
                    "accepted damaged PFCS payload",
                )?;
            }
        }
        Ok(())
    }

    #[test]
    fn aprs_report_requires_offset_length_and_zero_padding()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut packet = [0; 20];
        packet[..8].copy_from_slice(&[0x83, 0x91, 0xff, 4, 0, 0, 0x33, 0]);
        assert!(valid_message(&packet, 0xff), "valid APRS report");
        assert_eq!(aprs_ring_range(&packet), Some((0, 0x33)), "ring range");
        assert!(!valid_message(&packet, 0xfe), "wrong sequence");
        for (index, value) in [
            (0, 0x03),
            (0, 0x80),
            (1, 0x90),
            (1, 0x92),
            (2, 0xfe),
            (3, 3),
            (3, 5),
            (5, 0x10),
            (6, 0),
            (7, 0x10),
            (8, 1),
            (19, 1),
        ] {
            let mut wrong = packet;
            if let Some(byte) = wrong.get_mut(index) {
                *byte = value;
            }
            assert!(
                !valid_message(&wrong, 0xff),
                "accepted byte {index}={value:#x}"
            );
        }
        // The whole ring is valid, including a range that wraps.
        packet[4..8].copy_from_slice(&[0xff, 0x0f, 0x00, 0x10]);
        assert!(valid_message(&packet, 0xff), "wrapped full ring report");
        assert_eq!(
            aprs_ring_range(&packet),
            Some((0x0fff, 0x1000)),
            "wrapped ring range"
        );
        // Offset 0x1000 is outside the ring.
        packet[4..6].copy_from_slice(&[0x00, 0x10]);
        assert!(!valid_message(&packet, 0xff), "offset outside ring");
        // Length 0x1001 is too long.
        packet[4..6].copy_from_slice(&[0, 0]);
        packet[6..8].copy_from_slice(&[0x01, 0x10]);
        check(!valid_message(&packet, 0xff), "length outside ring")?;
        Ok(())
    }

    #[test]
    fn aprs_ring_sync_splits_wrapped_ranges() -> Result<(), Box<dyn std::error::Error>> {
        let mut ring = [0_u8; 0x1000];
        for (index, byte) in ring.iter_mut().enumerate() {
            *byte = u8::try_from(index % 251)?;
        }
        let [head, tail] = ring_slices(&ring, 0, 51)?;
        assert_eq!(head.len(), 51, "head length");
        assert!(tail.is_empty(), "unexpected tail");
        assert_eq!(head, &ring[..51], "head bytes");
        let [head, tail] = ring_slices(&ring, 0xfff, 2)?;
        assert_eq!(head, &ring[0xfff..], "wrapped head");
        assert_eq!(tail, &ring[..1], "wrapped tail");
        let [head, tail] = ring_slices(&ring, 0x800, 0x1000)?;
        assert_eq!(head.len() + tail.len(), 0x1000, "full ring length");
        assert_eq!(head.len(), 0x800, "full ring head");
        assert_eq!(tail.len(), 0x800, "full ring tail");
        for (offset, length) in [(0x1000, 1), (0, 0), (0, 0x1001)] {
            assert!(
                ring_slices(&ring, offset, length).is_err(),
                "accepted range {offset:#x}/{length:#x}"
            );
        }
        Ok(())
    }

    #[test]
    fn aprs_ring_sync_preserves_earlier_frames_and_unrelated_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut ring = [0_u8; 0x1000];
        let mut target = [0xa5_u8; 0x1000];
        ring[0xffe..].copy_from_slice(&[1, 2]);
        let [head, tail] = ring_slices(&ring, 0xffe, 2)?;
        target[0xffe..].copy_from_slice(head);
        assert!(tail.is_empty(), "frame 1 tail");
        ring[..2].copy_from_slice(&[3, 4]);
        let [head, tail] = ring_slices(&ring, 0, 2)?;
        target[..2].copy_from_slice(head);
        assert!(tail.is_empty(), "frame 2 tail");
        assert_eq!(target[..2], [3, 4], "frame 2 bytes");
        assert_eq!(target[0xffe..], [1, 2], "frame 1 bytes lost");
        assert!(
            target[2..0xffe].iter().all(|&byte| byte == 0xa5),
            "unrelated bytes changed"
        );
        Ok(())
    }
}
