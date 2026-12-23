// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Continue the very same idle task after each ARM mailbox read. Only the
//! shared bank crosses the boundary. L2, stacks and devices stay DSP-local.

mod command;
mod continuous;
mod live;
mod receive;
mod status;
pub(in crate::dsp::reset::engine) use command::Signal;

use super::{
    ARM_MAILBOX, Cpu, Post, Trigger,
    stream::{BLOCKS, Stage},
    word,
};
use crate::dsp::Reply;
use crate::dsp::reset::memory::{
    APRS_RING_END, APRS_RING_OFFSET, PLAYBACK, PLAYBACK_BYTES, PLAYBACK_OFFSET,
    RECORDING_BUFFER_BYTES, RECORDING_BYTES, RECORDING_DDR, RECORDING_OFFSET,
};
use anyhow::{Context as _, Result, ensure};

// The menu 300 playback SPLOOP loads its source pointer from this L2
// descriptor and writes the advanced pointer back after each copy.
const PLAYBACK_DESCRIPTOR: u32 = 0x1183_392c;
// The validated group 1 command 0x15 handler sets this playback flag.
const PLAYBACK_FLAG: u32 = 0x1183_3760;

#[derive(Clone)]
pub(crate) struct Link {
    cpu: Cpu,
    post: Post,
    startup: Trigger,
    recording_dirty: [(u32, u32); 2],
    playback_pointer: Option<u32>,
}

impl Link {
    pub(crate) const PLAYBACK_FRAME_BYTES: usize = 16;

    pub(in crate::dsp::reset::engine) fn new(mut cpu: Cpu, post: Post, startup: Trigger) -> Self {
        cpu.memory.ensure_recording();
        cpu.memory.ensure_playback();
        Self {
            cpu,
            post,
            startup,
            recording_dirty: [(0, 0); 2],
            playback_pointer: None,
        }
    }

    pub(crate) const fn first(&self) -> Reply {
        Reply {
            packet: self.startup.publication.packet,
            info: self.startup.info,
            completions: self.startup.deferred.countdown.len(),
        }
    }

    pub(crate) fn shared(&self) -> Result<&[u8]> {
        self.cpu
            .memory
            .bytes
            .get(0x4_0000..0x6_0000)
            .context("short DSP shared bank")
    }

    pub(crate) fn aprs_ring(&self) -> Result<&[u8]> {
        self.cpu
            .memory
            .bytes
            .get(APRS_RING_OFFSET..APRS_RING_END)
            .context("short DSP APRS ring")
    }

    // Mark the recording bytes written during the last DSP block. The
    // guest fills one 0x7d00-byte buffer before notifying the ARM.
    pub(crate) fn track_recording(&mut self) -> Result<()> {
        for &(address, _) in &self.cpu.memory.changes {
            let Some(relative) = address.checked_sub(RECORDING_DDR) else {
                continue;
            };
            if relative >= RECORDING_BYTES {
                continue;
            }
            let buffer = usize::try_from(relative / RECORDING_BUFFER_BYTES)?;
            let offset = relative % RECORDING_BUFFER_BYTES;
            let slot = self
                .recording_dirty
                .get_mut(buffer)
                .context("invalid DSP recording buffer")?;
            if slot.0 == slot.1 {
                *slot = (offset, offset + 1);
            } else {
                slot.0 = slot.0.min(offset);
                slot.1 = slot.1.max(offset + 1);
            }
        }
        Ok(())
    }

    // Return only the dirty span of one recording buffer and clear it.
    pub(crate) fn take_recording_dirty(&mut self, buffer: usize) -> Result<(u32, &[u8])> {
        let slot = self
            .recording_dirty
            .get_mut(buffer)
            .context("invalid DSP recording buffer")?;
        let (start, end) = *slot;
        *slot = (0, 0);
        let buffer_u32 = u32::try_from(buffer)?;
        let base = RECORDING_DDR
            .checked_add(
                buffer_u32
                    .checked_mul(RECORDING_BUFFER_BYTES)
                    .context("DSP recording buffer overflow")?,
            )
            .context("DSP recording address overflow")?;
        let offset = RECORDING_OFFSET
            .checked_add(
                buffer
                    .checked_mul(usize::try_from(RECORDING_BUFFER_BYTES)?)
                    .context("DSP recording offset overflow")?,
            )
            .context("DSP recording offset overflow")?;
        let start = usize::try_from(start)?;
        let end = usize::try_from(end)?;
        let bytes = self
            .cpu
            .memory
            .bytes
            .get(offset + start..offset + end)
            .context("short DSP recording buffer")?;
        let address = base
            .checked_add(u32::try_from(start)?)
            .context("DSP recording address overflow")?;
        Ok((address, bytes))
    }

    // The playback SPLOOP reads eight signed halfwords from the
    // descriptor pointer and advances it by 16 bytes. The guest clears
    // the playback flag one buffer before the descriptor stops
    // advancing, so keep syncing while either the flag is set or the
    // descriptor pointer advances. Return the exact range to sync from
    // ARM DDR before the next DSP frame.
    pub(crate) fn playback_read(&mut self) -> Result<Option<(u32, usize)>> {
        let flag = self.cpu.memory.load(PLAYBACK_FLAG, 1)? != 0;
        let pointer = u32::try_from(self.cpu.memory.load(PLAYBACK_DESCRIPTOR, 4)?)?;
        let end = pointer.checked_add(u32::try_from(Self::PLAYBACK_FRAME_BYTES)?);
        let valid = pointer.is_multiple_of(2)
            && pointer >= PLAYBACK
            && end.is_some_and(|end| end <= PLAYBACK + PLAYBACK_BYTES);
        if !valid {
            self.playback_pointer = None;
            return Ok(None);
        }
        let advanced = self
            .playback_pointer
            .is_some_and(|previous| previous != pointer);
        if !flag && !advanced {
            return Ok(None);
        }
        self.playback_pointer = Some(pointer);
        Ok(Some((pointer, Self::PLAYBACK_FRAME_BYTES)))
    }

    // Copy only the bytes the DSP is about to read from ARM DDR into
    // the private playback copy. The ARM writes 4-byte words; the DSP
    // reads 2-byte halfwords from the same range.
    pub(crate) fn sync_playback(&mut self, address: u32, bytes: &[u8]) -> Result<()> {
        let relative = address
            .checked_sub(PLAYBACK)
            .context("DSP playback address outside DDR")?;
        let end = relative
            .checked_add(u32::try_from(bytes.len())?)
            .context("DSP playback range overflow")?;
        ensure!(end <= PLAYBACK_BYTES, "DSP playback range outside DDR");
        let offset = PLAYBACK_OFFSET + usize::try_from(relative)?;
        self.cpu
            .memory
            .bytes
            .get_mut(offset..offset + bytes.len())
            .context("short DSP playback buffer")?
            .copy_from_slice(bytes);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn load(&self, address: u32, width: usize) -> Result<u64> {
        self.cpu.memory.load(address, width)
    }

    pub(crate) fn levels(&mut self, levels: [u32; 2]) -> Result<()> {
        for (address, level) in [0x8000_0d30, 0x8000_1130].into_iter().zip(levels) {
            self.cpu.memory.store(address, 4, u64::from(level))?;
        }
        Ok(())
    }

    // Task 15 returns the entire header word, with only bit 7 changed.
    // Do not release a new message on a stale or repeated acknowledgment.
    pub(crate) fn acknowledge(&mut self, header: u32) -> Result<()> {
        self.cpu.check_idle()?;
        let current = word(&self.cpu.memory, ARM_MAILBOX)?;
        ensure!(
            current & 0x80 != 0 && header == current & !0x80 && self.cpu.signals == Some(2),
            "incorrect ARM acknowledgment of DSP header {current:#010x}"
        );
        self.cpu.memory.store(ARM_MAILBOX, 4, u64::from(header))
    }

    pub(crate) fn frames(&self) -> Result<usize> {
        Ok(self.cpu.dma.as_ref().context("missing DMA state")?.frames)
    }

    fn home_source(&self) -> Result<u64> {
        let cpu = &self.cpu;
        let source = cpu.memory.load(0x8000_0421, 1)?;
        ensure!(
            cpu.memory.load(0x1182_9d4d, 1)? == source
                && cpu.memory.load(0x1183_35b5, 1)? == source
                && word(&cpu.memory, 0x1183_eb6c)? == 0
                && word(&cpu.memory, 0x8000_0148)? == 15,
            "incomplete DSP state at Home"
        );
        Ok(source)
    }

    // Keep the ARM at Home. The DSP continues with its actual filter
    // histories and DMA descriptors, without any selector override.
    pub(crate) fn after_home(mut self) -> Result<String> {
        let source = self.home_source()?;
        let cpu = &mut self.cpu;
        let stream = cpu.tagged_frames(&self.startup, self.post.ring, Stage::Home, None)?;
        ensure!(
            word(&cpu.memory, 0x1183_eb6c)? == 0 && word(&cpu.memory, 0x8000_0148)? == 15 + BLOCKS,
            "DSP did not remain responsive after Home"
        );
        Ok(format!(
            "ARM paused at Home, DSP source {source}, {BLOCKS} more tagged frames\n\
             Post-Home TX  {}",
            stream.transmit_summary()
        ))
    }

    pub(crate) fn next(&mut self) -> Result<[u8; 20]> {
        let cpu = &mut self.cpu;
        let read = word(&cpu.memory, 0x1183_eb68)?;
        let expected = match read {
            1 => self.startup.deferred.builders[0],
            2 => self.startup.notification[1],
            _ => anyhow::bail!("no pending DSP startup row"),
        };
        ensure!(
            word(&cpu.memory, ARM_MAILBOX)? & 0x80 == 0
                && word(&cpu.memory, self.post.ring + 20 * read)? == expected
                && word(&cpu.memory, 0x1183_eb6c)? == 3 - read
                && word(&cpu.memory, 0x1183_eb70)? == 0,
            "DSP startup row unavailable"
        );
        let next_count = word(&cpu.memory, 0x1182_9d28)?.wrapping_add(1);
        let groups = cpu.progress.packets;
        let changes = cpu.memory.changes.len();
        let prior = cpu.regs;
        let frame = cpu.transfer_frame(&[0; 144])?;
        let _rx = cpu.begin_frame(&self.startup, frame.rx_link)?;
        cpu.until(0x8000_4640)?;
        cpu.deferred_post(&self.post, 1)?;
        cpu.until(0x1181_4c1c)?;
        cpu.refill(frame.source)?;
        cpu.resume_service(&self.post, &prior)?;
        let publication = cpu.publish_row(&self.post, groups, changes, read, 2 - read)?;
        cpu.block_receiver(&self.post, &prior)?;
        cpu.resume_idle()?;
        ensure!(
            word(&cpu.memory, 0x1183_eb6c)? == 2 - read
                && word(&cpu.memory, 0x1182_9d28)? == next_count
                && word(&cpu.memory, 0x8000_0148)? == next_count,
            "DSP failed to service the pending startup row"
        );
        Ok(publication.packet)
    }
}

#[cfg(test)]
mod tests;
