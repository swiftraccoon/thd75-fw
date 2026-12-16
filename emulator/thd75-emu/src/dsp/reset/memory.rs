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
// aligned STW. The rest of the DDR image remains read-only.
pub(super) const DDR_TABLE_PTR: u32 = 0xc203_5058;

fn offset(address: u32, width: usize, writable: bool) -> Result<usize> {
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
        let off = offset(address, width, true)?;
        let bytes = value.to_le_bytes();
        let payload = bytes.get(..width).context("wide DSP store")?;
        ensure!(
            self.changes.len() + width <= 0x10_0000,
            "DSP store budget exhausted"
        );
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
    fn only_a_whole_word_can_install_the_ddr_table() -> Result<()> {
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
    fn regions_and_unaligned_data_are_independent() -> Result<()> {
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
}
