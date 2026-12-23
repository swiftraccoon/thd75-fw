// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Check the DSP's first shared-memory setup calls on the private image.
//! These checks observe guest stores without supplying any ARM responses.

use super::{Cpu, Memory};
use anyhow::{Context as _, Result, ensure};

const FLAGS: [u32; 3] = [0x8000_0000, 0x8000_0080, 0x1182_9c60];
const ROWS: u32 = 0x8000_9800;
const POINTER: u32 = 0x8000_69c0;
const SOURCE: u32 = 0x8000_0100;
const DESTINATION: u32 = 0x1182_9ce0;

fn check_setup(memory: &Memory, start: usize, before: [u8; 3]) -> Result<()> {
    let stores = memory
        .changes
        .get(start..)
        .context("missing DSP setup trace")?;
    for (address, byte) in FLAGS.into_iter().zip(before) {
        let expected = byte & 0x7f;
        ensure!(
            stores
                .iter()
                .filter(|(addr, _)| *addr == address)
                .copied()
                .eq([(address, expected)])
                && memory.load(address, 1)? == u64::from(expected),
            "DSP mailbox flag store mismatch at {address:#010x}"
        );
    }
    ensure!(
        memory.load(0x8000_97d4, 4)? == 0 && memory.load(0x8000_97d8, 4)? == 1,
        "unexpected DSP mailbox setup state"
    );
    let mut bytes = [0; 160];
    for row in bytes.as_chunks_mut::<20>().0 {
        row[..4].copy_from_slice(&POINTER.to_le_bytes());
    }
    ensure!(
        stores
            .iter()
            .copied()
            .filter(|(a, _)| (ROWS..ROWS + 160).contains(a))
            .eq((ROWS..).zip(bytes)),
        "unexpected DSP mailbox row stores"
    );
    for (address, byte) in (ROWS..).zip(bytes) {
        ensure!(
            memory.load(address, 1)? == u64::from(byte),
            "DSP mailbox row mismatch at {address:#010x}"
        );
    }
    Ok(())
}

// Both 12-byte copies issue the trailing word first. The guest then
// rewrites the first halfword of the second copy with just the selected bits.
fn expected_stores(memory: &Memory) -> Result<Vec<(u32, u8)>> {
    let mut expected = Vec::with_capacity(42);
    for (offset, width) in [
        (8, 4),
        (0, 8),
        (40, 4),
        (32, 8),
        (32, 2),
        (44, 4),
        (52, 8),
        (68, 4),
    ] {
        let mut value = memory.load(SOURCE + offset, width)?;
        if width == 2 {
            value &= 0x38c0;
        }
        expected.extend(
            (DESTINATION + offset..)
                .zip(value.to_le_bytes())
                .take(width),
        );
    }
    Ok(expected)
}

fn check_copy(memory: &Memory, start: usize, expected: &[(u32, u8)]) -> Result<()> {
    ensure!(
        expected.len() == 42 && memory.changes.get(start..) == Some(expected),
        "DSP mailbox copy stores disagree with shared memory"
    );
    Ok(())
}

impl Cpu {
    pub(super) fn prepare_mailboxes(&mut self) -> Result<[u8; 3]> {
        ensure!(self.pc == 0x8000_2000, "unexpected DSP mailbox entry");
        let mut flags = [0; 3];
        for (byte, address) in flags.iter_mut().zip(FLAGS) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        self.until(0x8000_30c0)?;
        let start = self.memory.changes.len();
        self.until(0x8000_2058)?;
        check_setup(&self.memory, start, flags)?;
        self.until(0x8000_34a0)?;
        let expected = expected_stores(&self.memory)?;
        let start = self.memory.changes.len();
        self.until(0x8000_2060)?;
        check_copy(&self.memory, start, &expected)?;
        Ok(flags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Memory {
        Memory {
            bytes: vec![0; 0x6_0000],
            changes: Vec::new(),
        }
    }

    fn setup(flags: [u8; 3]) -> Result<Memory> {
        let mut memory = memory();
        memory.store(0x8000_97d8, 4, 1)?;
        for row in (ROWS..ROWS + 160).step_by(20) {
            memory.store(row, 4, u64::from(POINTER))?;
            memory.store(row + 4, 8, 0)?;
            memory.store(row + 12, 8, 0)?;
        }
        for (address, value) in FLAGS.into_iter().zip(flags) {
            memory.store(address, 1, u64::from(value))?;
        }
        Ok(memory)
    }

    #[test]
    fn setup_clears_only_the_high_bit_and_requires_zero_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut data = setup([0x25, 0x6f, 0x4d])?;
        let flags = [0xa5, 0x6f, 0xcd];
        check_setup(&data, 4, flags)?;
        assert!(
            check_setup(&data, 4, [0xa5, 0x6f, 0xcc]).is_err(),
            "changed low bit"
        );
        data.store(0x8000_97d4, 4, 1)?;
        assert!(check_setup(&data, 4, flags).is_err(), "wrong setup state");
        let mut data = setup([0; 3])?;
        check_setup(&data, 4, [0; 3])?;
        for address in FLAGS.into_iter().chain([ROWS, ROWS + 159]) {
            let start = data
                .changes
                .iter()
                .position(|&(a, _)| a == address)
                .context("store")?;
            let old = data.changes.remove(start);
            assert!(
                check_setup(&data, 4, [0; 3]).is_err(),
                "missing {address:#x}"
            );
            data.changes.insert(start, old);
        }
        data.store(FLAGS[0], 1, 0)?;
        assert!(check_setup(&data, 4, [0; 3]).is_err(), "duplicate flag");
        Ok(())
    }

    #[test]
    fn sparse_copy_checks_each_address_value_and_the_masked_rewrite()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut data = memory();
        for i in 0..72 {
            data.store(SOURCE + i, 1, 0x80 + u64::from(i))?;
        }
        let expected = expected_stores(&data)?;
        let start = data.changes.len();
        for (addr, width, value) in [
            (0x1182_9ce8, 4, 0x8b8a_8988),
            (0x1182_9ce0, 8, 0x8786_8584_8382_8180),
            (0x1182_9d08, 4, 0xabaa_a9a8),
            (0x1182_9d00, 8, 0xa7a6_a5a4_a3a2_a1a0),
            (0x1182_9d00, 2, 0x2080),
            (0x1182_9d0c, 4, 0xafae_adac),
            (0x1182_9d14, 8, 0xbbba_b9b8_b7b6_b5b4),
            (0x1182_9d24, 4, 0xc7c6_c5c4),
        ] {
            data.store(addr, width, value)?;
        }
        check_copy(&data, start, &expected)?;
        for pos in start..data.changes.len() {
            let old = data.changes.remove(pos);
            data.changes.insert(pos, (old.0 + 1, old.1));
            assert!(
                check_copy(&data, start, &expected).is_err(),
                "wrong address {pos}"
            );
            *data.changes.get_mut(pos).context("copy")? = (old.0, old.1 ^ 1);
            assert!(
                check_copy(&data, start, &expected).is_err(),
                "wrong byte {pos}"
            );
            *data.changes.get_mut(pos).context("copy")? = old;
        }
        data.store(DESTINATION, 1, 0x80)?;
        assert!(check_copy(&data, start, &expected).is_err(), "extra store");
        Ok(())
    }
}
