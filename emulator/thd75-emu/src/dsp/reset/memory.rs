// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Private byte-addressed copies of the three ARM transfers. No MMIO
//! or live ARM memory is reachable from this interpreter.

use super::COPIES;
use anyhow::{Context as _, Result, ensure};

#[derive(Clone)]
pub(super) struct Memory {
    pub(super) bytes: Vec<u8>,
    pub(super) changes: Vec<(u32, u8)>,
}

// The DSP's task 1 installs its callback table here with a single
// aligned STW. Only the worker's callback also needs scratch storage.
pub(super) const DDR_TABLE_PTR: u32 = 0xc203_5058;

// The D-STAR worker copies 18 doublewords into each of its two channel
// scratch buffers. These are the only writes in the 0xf60 and 0x1f48
// gaps; the surrounding 4-byte and 2-byte fields remain separate.
const WORKER_CHANNEL_OFFSET: u32 = 0x0f60;
const WORKER_CHANNEL_STRIDE: u32 = 0x0fe8;
const WORKER_CHANNEL_BYTES: u32 = 0x90;
const WORKER_CHANNEL_COUNT: u32 = 2;

// The AMBE resource copy writes its 160 KiB payload to the start of
// DDR before the worker runs. No other normal DDR write is allowed.
pub(super) const RESOURCE_DEST: u32 = 0xc200_0000;
pub(super) const RESOURCE_BYTES: u32 = 0x2_8000;
// The guest sets bit 7 after authenticating the resource footer.
pub(super) const RESOURCE_STATUS: u32 = 0x8000_0118;

// The APRS receive task copies an AX.25 frame into this 4 KiB ring in
// ARM DDR. The ARM reads it after a group 3 command 0x91 notification.
pub(crate) const APRS_RING: u32 = 0xc3d4_1000;
pub(crate) const APRS_RING_BYTES: u32 = 0x1000;
// Keep a private copy after the three ARM transfer segments so the live
// peer can read it without aliasing the shared bank.
pub(super) const APRS_RING_OFFSET: usize = 0x10_0000;
pub(super) const APRS_RING_END: usize = 0x10_1000;

// The DSP recording control routine copies eight signed halfwords per
// audio frame into two alternating 0x7d00-byte buffers in ARM DDR. Keep
// a private copy after the APRS ring so the live peer can sync only
// dirty bytes without aliasing the shared bank.
pub(crate) const RECORDING_DDR: u32 = 0xc3d2_0000;
pub(crate) const RECORDING_BUFFER_BYTES: u32 = 0x7d00;
pub(crate) const RECORDING_BYTES: u32 = 0xfa00;
pub(super) const RECORDING_OFFSET: usize = 0x10_1000;
pub(super) const RECORDING_END: usize = 0x11_0a00;

// Menu 300 playback fills two 0x7d00-byte buffers at 0xc3d1_0000.
// The ARM zeroes the whole 0xfa00-byte region and writes the WAV data
// in 4-byte words. Its first read writes the data chunk header and
// first payload chunk to 0xc3d1_7d00, and its next read overwrites
// that buffer with the following chunk. The ARM then fills 0xc3d1_0000
// at the first buffer boundary and alternates buffers. The DSP
// descriptor starts at 0xc3d1_0000, so the first second reads zero-filled
// DDR and later seconds read the ARM-written buffers. The PCM output for
// that first second includes a small start transient rather than being
// entirely silent. The DSP playback loop reads eight signed halfwords per
// frame from the descriptor pointer, advancing 16 bytes each time.
pub(crate) const PLAYBACK: u32 = 0xc3d1_0000;
// Bytes per playback buffer.
pub(crate) const PLAYBACK_BUFFER_BYTES: u32 = 0x7d00;
pub(crate) const PLAYBACK_BYTES: u32 = 2 * PLAYBACK_BUFFER_BYTES;
pub(super) const PLAYBACK_OFFSET: usize = RECORDING_END;
pub(super) const PLAYBACK_END: usize = PLAYBACK_OFFSET + 0xfa00;

fn offset(address: u32, width: usize, writable: bool) -> Result<usize> {
    if let Some(relative) = address.checked_sub(RECORDING_DDR)
        && relative
            .checked_add(u32::try_from(width)?)
            .is_some_and(|end| end <= RECORDING_BYTES)
    {
        return Ok(RECORDING_OFFSET + usize::try_from(relative)?);
    }
    if let Some(relative) = address.checked_sub(APRS_RING)
        && relative
            .checked_add(u32::try_from(width)?)
            .is_some_and(|end| end <= APRS_RING_BYTES)
    {
        return Ok(APRS_RING_OFFSET + usize::try_from(relative)?);
    }
    if let Some(relative) = address.checked_sub(PLAYBACK)
        && relative
            .checked_add(u32::try_from(width)?)
            .is_some_and(|end| end <= PLAYBACK_BYTES)
    {
        return Ok(PLAYBACK_OFFSET + usize::try_from(relative)?);
    }
    let include_ddr = !writable || (address == DDR_TABLE_PTR && width == 4);
    COPIES
        .iter()
        .take(if include_ddr { 3 } else { 2 })
        .find_map(|&(base, file, size)| {
            let relative = usize::try_from(u64::from(address).checked_sub(base)?).ok()?;
            (relative.checked_add(width)? <= size).then_some(usize::try_from(file).ok()? + relative)
        })
        .with_context(|| {
            format!(
                "unmapped DSP {} of {width} bytes at {address:#010x}",
                if writable { "write" } else { "read" }
            )
        })
}

impl Memory {
    pub(super) fn load(&self, address: u32, width: usize) -> Result<u64> {
        let off = offset(address, width, false)?;
        let mut value = [0; 8];
        value
            .get_mut(..width)
            .context("wide DSP load")?
            .copy_from_slice(self.bytes.get(off..off + width).context("short DSP data")?);
        Ok(u64::from_le_bytes(value))
    }

    pub(super) fn store(&mut self, address: u32, width: usize, value: u64) -> Result<()> {
        let end = address
            .checked_add(u32::try_from(width)?)
            .context("DSP store overflow")?;
        ensure!(
            end <= RECORDING_DDR || address >= RECORDING_DDR + RECORDING_BYTES,
            "ordinary DSP store to recording DDR at {address:#010x}"
        );
        ensure!(
            end <= PLAYBACK || address >= PLAYBACK + PLAYBACK_BYTES,
            "ordinary DSP store to playback DDR at {address:#010x}"
        );
        let off = offset(address, width, true)?;
        self.put(off, address, width, value)
    }

    // The guest's recording SPLOOP writes one signed halfword per
    // iteration. Keep the destination inside one of the two buffers.
    pub(super) fn store_recording_halfword(&mut self, address: u32, value: u64) -> Result<()> {
        ensure!(
            address.is_multiple_of(2),
            "unaligned DSP recording store at {address:#010x}"
        );
        let relative = address
            .checked_sub(RECORDING_DDR)
            .context("DSP recording store outside DDR")?;
        ensure!(
            relative
                .checked_add(2)
                .is_some_and(|end| end <= RECORDING_BYTES)
                && relative % RECORDING_BUFFER_BYTES + 2 <= RECORDING_BUFFER_BYTES,
            "DSP recording store outside buffer at {address:#010x}"
        );
        self.ensure_recording();
        let off = RECORDING_OFFSET + usize::try_from(relative)?;
        self.put(off, address, 2, value)
    }

    pub(super) fn ensure_recording(&mut self) {
        if self.bytes.len() < RECORDING_END {
            self.bytes.resize(RECORDING_END, 0);
        }
    }

    pub(super) fn ensure_playback(&mut self) {
        if self.bytes.len() < PLAYBACK_END {
            self.bytes.resize(PLAYBACK_END, 0);
        }
    }

    // The authenticated AMBE copy loop writes its payload one byte at a
    // time. Keep the destination inside the copied payload, not the
    // whole DDR window or the resource footer.
    pub(super) fn store_resource_byte(
        &mut self,
        address: u32,
        width: usize,
        value: u64,
    ) -> Result<()> {
        ensure!(
            width == 1 && (RESOURCE_DEST..RESOURCE_DEST + RESOURCE_BYTES).contains(&address),
            "invalid DSP resource store at {address:#010x}/{width}"
        );
        let off = offset(address, width, false)?;
        self.put(off, address, width, value)
    }

    // Only the V1.03 worker may initialize these three arrays and their
    // associated fields. Other DDR, including the callback table, stays
    // read-only while this path is active.
    pub(super) fn store_ddr_scratch(
        &mut self,
        address: u32,
        width: usize,
        value: u64,
    ) -> Result<()> {
        let slot = address
            .checked_sub(0xc203_0000)
            .context("invalid DSP DDR address")?;
        let allowed = match width {
            2 => matches!(slot, 0 | 2 | 12 | 0xff4 | 0x27a4 | 0x5050),
            4 => matches!(slot, 8 | 0xff0 | 0x1fd8),
            8 => {
                slot.is_multiple_of(8)
                    && (matches!(slot, 0x10..0xf60 | 0xff8..0x1f48 | 0x1fe0..0x4fc0)
                        || (0..WORKER_CHANNEL_COUNT).any(|channel| {
                            let base = WORKER_CHANNEL_OFFSET + channel * WORKER_CHANNEL_STRIDE;
                            (base..base + WORKER_CHANNEL_BYTES).contains(&slot)
                        }))
            }
            _ => false,
        };
        ensure!(
            allowed,
            "invalid DSP DDR scratch store at {address:#010x}/{width}"
        );
        let off = offset(address, width, false)?;
        self.put(off, address, width, value)
    }

    // The audio initializer only clears these external workspaces.
    // Keep a write trace without inventing the contents of unread DDR.
    // Any later read outside the three copied segments still fails.
    pub(super) fn store_audio_zero(&mut self, address: u32) -> Result<()> {
        ensure!(
            address.is_multiple_of(8)
                && matches!(address, 0xc3d2_0000..0xc3d2_fa00 | 0xc3d3_0000..0xc3d3_bb80),
            "invalid DSP audio clear at {address:#010x}"
        );
        self.check_store(8)?;
        self.changes.extend((address..address + 8).map(|a| (a, 0)));
        Ok(())
    }

    fn check_store(&self, width: usize) -> Result<()> {
        ensure!(
            // Replaying the impulse after carrier recovery records
            // about 1.26 million byte writes including startup.
            self.changes.len() + width <= 0x14_0000,
            "DSP store budget exhausted"
        );
        Ok(())
    }

    fn put(&mut self, off: usize, address: u32, width: usize, value: u64) -> Result<()> {
        let bytes = value.to_le_bytes();
        let payload = bytes.get(..width).context("wide DSP store")?;
        self.check_store(width)?;
        self.bytes
            .get_mut(off..off + width)
            .context("short DSP memory")?
            .copy_from_slice(payload);
        self.changes
            .extend((address..).zip(payload.iter().copied()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_audio_clears_are_aligned_and_write_only() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut memory = Memory {
            bytes: vec![],
            changes: vec![],
        };
        for (start, end) in [(0xc3d2_0000, 0xc3d2_fa00), (0xc3d3_0000, 0xc3d3_bb80)] {
            for ptr in [start - 8, start + 1, end - 4, end] {
                assert!(memory.store_audio_zero(ptr).is_err());
            }
            for ptr in [start, end - 8] {
                memory.store_audio_zero(ptr)?;
                assert!(memory.load(ptr, 8).is_err());
                assert!(memory.store(ptr, 8, 1).is_err());
            }
        }
        assert_eq!(memory.changes.len(), 32);
        Ok(())
    }

    #[test]
    fn only_a_whole_word_can_install_the_ddr_table() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = Memory {
            bytes: vec![0; 0x10_0000],
            changes: Vec::new(),
        };
        let slot = DDR_TABLE_PTR;
        m.store(slot, 4, 0xc203_9fd0)?;
        for (address, width) in [
            (slot, 1),
            (slot, 2),
            (slot, 8),
            (slot - 4, 8),
            (slot - 1, 4),
            (slot + 1, 4),
            (slot + 4, 4),
            (0xc203_9fd0, 4),
        ] {
            assert!(
                m.store(address, width, 0).is_err(),
                "bad store {address:#x}/{width}"
            );
        }
        assert_eq!(m.load(slot, 4)?, 0xc203_9fd0);
        assert_eq!(m.changes.len(), 4);
        Ok(())
    }

    #[test]
    fn ddr_scratch_requires_the_worker_width_and_range() -> Result<(), Box<dyn std::error::Error>> {
        let mut memory = Memory {
            bytes: vec![0x5a; 0x10_0000],
            changes: Vec::new(),
        };
        let base = 0xc203_0000;
        for (offset, width) in [
            (0, 2),
            (0xff4, 2),
            (0x1fd8, 4),
            (0x10, 8),
            (0xf58, 8),
            (0xf60, 8),
            (0xf68, 8),
            (0xfe8, 8),
            (0xff8, 8),
            (0x1f40, 8),
            (0x1f48, 8),
            (0x1f50, 8),
            (0x1fd0, 8),
            (0x1fe0, 8),
            (0x4fb8, 8),
            (0x5050, 2),
        ] {
            let address = base + offset;
            assert!(
                memory.store(address, width, 0).is_err(),
                "normal write at {address:#x}"
            );
            memory.store_ddr_scratch(address, width, 0)?;
            assert_eq!(memory.load(address, width)?, 0);
        }
        let count = memory.changes.len();
        for (offset, width) in [
            (0, 1),
            (0, 4),
            (0x10, 2),
            (0x14, 8),
            (0xf60, 4),
            (0xf60, 2),
            (0xf5c, 8),
            (0xff0, 8),
            (0x1f48, 4),
            (0x1f48, 2),
            (0x1f44, 8),
            (0x1fd8, 8),
            (0x4fc0, 8),
            (0x5050, 4),
            (0x5058, 4),
            (0x7ea0, 8),
            (0x9fd0, 8),
        ] {
            let address = base + offset;
            assert!(
                memory.store_ddr_scratch(address, width, 0).is_err(),
                "scratch write at {address:#x}/{width}"
            );
        }
        assert_eq!(memory.changes.len(), count);
        assert_eq!(memory.load(DDR_TABLE_PTR, 4)?, 0x5a5a_5a5a);
        Ok(())
    }

    #[test]
    fn regions_and_unaligned_data_are_independent() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = Memory {
            bytes: vec![0; 0x10_0000],
            changes: Vec::new(),
        };
        m.store(0x8000_0003, 8, 0x1234_5678_9abc_def0)?;
        assert_eq!(m.load(0x8000_0005, 4)?, 0x5678_9abc);
        assert_eq!(m.load(0xc200_0000, 4)?, 0);
        for address in [0x1183_fffd, 0x8001_fffe, 0xc200_0000, 0x01c1_4044, u32::MAX] {
            assert!(m.store(address, 4, 7).is_err(), "bad store {address:#x}");
        }
        assert_eq!(m.changes.len(), 8);
        Ok(())
    }

    #[test]
    fn resource_copy_writes_only_one_byte_inside_the_payload()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = Memory {
            bytes: vec![0x5a; 0x10_0000],
            changes: Vec::new(),
        };
        let start = RESOURCE_DEST;
        let end = RESOURCE_DEST + RESOURCE_BYTES;
        m.store_resource_byte(start, 1, 0x11)?;
        m.store_resource_byte(end - 1, 1, 0x22)?;
        assert_eq!(m.load(start, 1)?, 0x11);
        assert_eq!(m.load(end - 1, 1)?, 0x22);
        for (address, width) in [
            (start - 1, 1),
            (end, 1),
            (end - 1, 2),
            (start, 2),
            (start, 4),
            (start, 8),
            (DDR_TABLE_PTR, 1),
            (0xc203_0000, 1),
        ] {
            assert!(
                m.store_resource_byte(address, width, 0).is_err(),
                "bad resource store {address:#x}/{width}"
            );
        }
        for (address, width) in [(start, 1), (start, 4), (end - 4, 4), (DDR_TABLE_PTR, 1)] {
            assert!(
                m.store(address, width, 0).is_err(),
                "ordinary DDR store {address:#x}/{width}"
            );
        }
        assert_eq!(m.changes.len(), 2);
        Ok(())
    }

    #[test]
    fn aprs_ring_bounds_adjacent_addresses_and_overflow() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut m = Memory {
            bytes: vec![0; APRS_RING_END],
            changes: Vec::new(),
        };
        let first = APRS_RING;
        let last = APRS_RING + APRS_RING_BYTES - 1;
        m.store(first, 1, 0x11)?;
        m.store(last, 1, 0x22)?;
        assert_eq!(m.load(first, 1)?, 0x11, "first ring byte");
        assert_eq!(m.load(last, 1)?, 0x22, "last ring byte");
        // Multi-byte accesses fit at both ends.
        m.store(first, 8, 0x0102_0304_0506_0708)?;
        m.store(last - 7, 8, 0x1112_1314_1516_1718)?;
        assert_eq!(m.load(first, 8)?, 0x0102_0304_0506_0708, "first doubleword");
        assert_eq!(
            m.load(last - 7, 8)?,
            0x1112_1314_1516_1718,
            "last doubleword"
        );
        // Adjacent addresses, accesses crossing either end and u32
        // overflow are unmapped.
        for (address, width) in [
            (first - 1, 1),
            (last + 1, 1),
            (last, 2),
            (first - 4, 4),
            (first + APRS_RING_BYTES, 1),
            (u32::MAX, 1),
            (u32::MAX - 1, 4),
            (u32::MAX - 3, 8),
        ] {
            assert!(
                m.store(address, width, 0).is_err(),
                "bad ring store {address:#x}/{width}"
            );
            assert!(
                m.load(address, width).is_err(),
                "bad ring load {address:#x}/{width}"
            );
        }
        Ok(())
    }

    #[test]
    fn aprs_ring_starts_zero_and_keeps_wrapped_separate_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = Memory {
            bytes: vec![0; APRS_RING_END],
            changes: Vec::new(),
        };
        let first = APRS_RING;
        let last = APRS_RING + APRS_RING_BYTES - 1;
        assert_eq!(m.load(first, 1)?, 0, "unwritten first byte");
        assert_eq!(m.load(last, 1)?, 0, "unwritten last byte");
        m.store(last, 1, 0xa5)?;
        m.store(first, 1, 0x5a)?;
        assert_eq!(m.load(last, 1)?, 0xa5, "wrapped end byte");
        assert_eq!(m.load(first, 1)?, 0x5a, "wrapped start byte");
        assert_eq!(m.load(first + 1, 1)?, 0, "untouched ring byte");
        // The trace keeps guest addresses, not the private storage tail.
        assert_eq!(
            m.changes,
            vec![(last, 0xa5), (first, 0x5a)],
            "ring store trace"
        );
        Ok(())
    }

    #[test]
    fn aprs_ring_keeps_earlier_frame_bytes_when_later_frames_write_elsewhere()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = Memory {
            bytes: vec![0; APRS_RING_END],
            changes: Vec::new(),
        };
        let first = APRS_RING;
        let second = APRS_RING + 0x800;
        m.store(first, 4, 0x1122_3344)?;
        m.store(second, 4, 0x5566_7788)?;
        assert_eq!(m.load(first, 4)?, 0x1122_3344, "first frame bytes");
        assert_eq!(m.load(second, 4)?, 0x5566_7788, "second frame bytes");
        assert_eq!(m.changes.len(), 8, "both frames recorded");
        Ok(())
    }

    #[test]
    fn recording_region_accepts_only_halfword_stores_within_one_buffer()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = Memory {
            bytes: vec![0; RECORDING_END],
            changes: Vec::new(),
        };
        let first = RECORDING_DDR;
        let second = RECORDING_DDR + RECORDING_BUFFER_BYTES;
        let end = RECORDING_DDR + RECORDING_BYTES;
        m.store_recording_halfword(first, 0x1234)?;
        m.store_recording_halfword(first + RECORDING_BUFFER_BYTES - 2, 0xabcd)?;
        m.store_recording_halfword(second, 0x8000)?;
        m.store_recording_halfword(end - 2, 0xffff)?;
        assert_eq!(m.load(first, 2)?, 0x1234, "first recording halfword");
        assert_eq!(
            m.load(first + RECORDING_BUFFER_BYTES - 2, 2)?,
            0xabcd,
            "buffer 0 tail"
        );
        assert_eq!(m.load(second, 2)?, 0x8000, "buffer 1 head");
        assert_eq!(m.load(end - 2, 2)?, 0xffff, "buffer 1 tail");
        for (address, width) in [
            (first, 1),
            (first, 4),
            (first + 1, 2),
            (first - 2, 2),
            (end, 2),
            (end - 1, 2),
            (u32::MAX - 1, 2),
        ] {
            assert!(
                m.store(address, width, 0).is_err(),
                "ordinary store at {address:#x}/{width}"
            );
        }
        for address in [first - 2, end, first + 1, u32::MAX - 1] {
            assert!(
                m.store_recording_halfword(address, 0).is_err(),
                "bad recording store at {address:#x}"
            );
        }
        assert_eq!(m.changes.len(), 8, "recording store trace");
        Ok(())
    }

    #[test]
    fn playback_region_is_read_only_and_separate_from_recording()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = Memory {
            bytes: vec![0; PLAYBACK_END],
            changes: Vec::new(),
        };
        m.ensure_playback();
        assert_eq!(m.bytes.len(), PLAYBACK_END, "playback storage length");
        // The ARM fills the buffer; the DSP only reads halfwords.
        let first = PLAYBACK;
        let last = PLAYBACK + PLAYBACK_BYTES - 2;
        m.bytes
            .get_mut(PLAYBACK_OFFSET..PLAYBACK_OFFSET + 2)
            .context("short playback head")?
            .copy_from_slice(&0x1234_u16.to_le_bytes());
        m.bytes
            .get_mut(PLAYBACK_END - 2..PLAYBACK_END)
            .context("short playback tail")?
            .copy_from_slice(&0xabcd_u16.to_le_bytes());
        assert_eq!(m.load(first, 2)?, 0x1234, "first playback halfword");
        assert_eq!(m.load(last, 2)?, 0xabcd, "last playback halfword");
        assert_eq!(m.load(first, 4)?, 0x0000_1234, "first playback word");
        // The DSP must not write the playback buffer through ordinary stores.
        for (address, width) in [
            (first, 1),
            (first, 2),
            (first, 4),
            (first, 8),
            (last, 2),
            (last, 4),
            (PLAYBACK + PLAYBACK_BYTES, 1),
        ] {
            assert!(
                m.store(address, width, 0).is_err(),
                "ordinary playback store at {address:#x}/{width}"
            );
        }
        // Adjacent and out-of-range reads are unmapped.
        for (address, width) in [
            (first - 1, 1),
            (first - 2, 2),
            (PLAYBACK + PLAYBACK_BYTES, 1),
            (last, 4),
            (u32::MAX - 1, 2),
        ] {
            assert!(
                m.load(address, width).is_err(),
                "bad playback load at {address:#x}/{width}"
            );
        }
        // Recording and APRS keep their own storage and are not aliased.
        m.store_recording_halfword(RECORDING_DDR, 0x5678)?;
        m.store(APRS_RING, 2, 0x9abc)?;
        assert_eq!(m.load(RECORDING_DDR, 2)?, 0x5678, "recording halfword");
        assert_eq!(m.load(APRS_RING, 2)?, 0x9abc, "APRS halfword");
        assert_eq!(m.load(first, 2)?, 0x1234, "playback halfword preserved");
        assert_eq!(m.load(last, 2)?, 0xabcd, "playback tail preserved");
        assert_eq!(m.changes.len(), 4, "recording and APRS store trace");
        Ok(())
    }
}
