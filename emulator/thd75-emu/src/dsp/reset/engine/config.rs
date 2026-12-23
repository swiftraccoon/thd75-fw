// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Reconstruct the ordered configuration writes from the private DSP
//! image at 0x80002060. No ARM-side inputs or responses are synthesized.

use super::{Cpu, Memory};
use anyhow::{Context as _, Result, ensure};
use std::ops::Range;

// Each phase starts from its own pre-execution snapshot. Reads following
// partial writes must see the new low bytes and the untouched high bytes.
struct Expected<'a> {
    input: &'a Memory,
    stores: Vec<(u32, u8)>,
}

impl Expected<'_> {
    const fn new(input: &Memory) -> Expected<'_> {
        Expected {
            input,
            stores: Vec::new(),
        }
    }

    fn write(&mut self, address: u32, bytes: impl IntoIterator<Item = u8>) {
        self.stores.extend((address..).zip(bytes));
    }

    fn copy(&mut self, from: u32, to: u32, offsets: Range<u32>) -> Result<()> {
        for offset in offsets {
            let source = from + offset;
            let byte = if let Some(&(_, byte)) = self.stores.iter().rev().find(|s| s.0 == source) {
                byte
            } else {
                u8::try_from(self.input.load(source, 1)?)?
            };
            self.stores.push((to + offset, byte));
        }
        Ok(())
    }

    fn import(&mut self) -> Result<()> {
        // The compact STNDW at 0x80002be0 uses an unscaled byte offset
        // of eight (TI SPRUFE8B C-9). The next 16 bytes are a gap.
        for range in [
            0..16,
            32..92,
            100..104,
            92..100,
            104..128,
            328..332,
            300..304,
        ] {
            self.copy(0x8000_0400, 0x1182_9d2c, range)?;
        }
        for (from, to) in [(0x8000_0600, 0x1182_9f24), (0x8000_0a00, 0x1182_a0bc)] {
            for range in [0..16, 24..32, 16..24] {
                self.copy(from, to, range)?;
            }
            if from == 0x8000_0a00 {
                self.copy(from, to, 32..36)?;
                self.copy(from, to, 40..48)?;
            }
            self.copy(from, to, 48..56)?;
        }
        for (from, to, length) in [
            (0x8000_0c00, 0x1182_a0f8, 12),
            (0x8000_0d30, 0x1182_a228, 8),
            (0x8000_1000, 0x1182_a270, 12),
            (0x8000_1130, 0x1182_a3a0, 8),
        ] {
            self.copy(from, to, 0..length)?;
        }
        Ok(())
    }

    fn respond(&mut self) -> Result<()> {
        let local = 0x1182_9d10;
        for offset in [0, 12, 14, 15] {
            self.write(local + offset, [0]);
        }
        self.write(local + 24, [0; 4]);
        for range in [0..4, 12..20, 24..28] {
            self.copy(local, 0x8000_0130, range)?;
        }
        self.write(0x1182_9d3c, [0xff; 16]);
        self.write(0x1182_9e78, [0]);
        self.copy(0x1182_9d3c, 0x8000_0410, 0..16)?;
        self.copy(0x1182_9e78, 0x8000_054c, 0..4)?;
        self.write(0x1182_a078, [0; 2]);
        self.copy(0x1182_a078, 0x8000_0754, 0..4)?;
        self.write(0x1182_a0e0, [0; 4]);
        self.write(0x1182_a0f4, [0]);
        self.copy(0x1182_a0e0, 0x8000_0a24, 0..4)?;
        self.copy(0x1182_a0f4, 0x8000_0a38, 0..4)
    }

    // The twin routines at 0x800029c0 and 0x80002ac0 both save the
    // same registers before publishing a 292-byte record.
    fn publish(&mut self, cpu: &Cpu, local: u32, shared: u32) -> Result<()> {
        let sp = cpu.regs.read(true, 15)?;
        ensure!(
            (0x1180_0010..0x1184_0000).contains(&sp),
            "invalid DSP configuration stack"
        );
        for (offset, reg) in [(0, 11), (8, 12), (4, 13), (16, 10)] {
            self.write(sp - offset, cpu.regs.read(true, reg)?.to_le_bytes());
        }
        self.write(local, [0xff, 0]);
        self.write(local + 4, [0; 270]);
        self.write(local + 276, [0; 8]);
        self.write(local + 288, [0; 2]);
        // Three byte loops publish 41 + 20 + 208 bytes. The bulk
        // copy repeats all 269, extending through offset 275.
        for range in [0..273, 4..276, 284..288, 276..284, 288..292] {
            self.copy(local, shared, range)?;
        }
        Ok(())
    }
}

fn check(actual: &[(u32, u8)], expected: &[(u32, u8)]) -> Result<()> {
    ensure!(
        actual == expected,
        "DSP configuration stores disagree ({} vs {} bytes, first mismatch {:?})",
        actual.len(),
        expected.len(),
        actual.iter().zip(expected).position(|(a, b)| a != b)
    );
    Ok(())
}

impl Cpu {
    pub(super) fn configuration(&mut self) -> Result<usize> {
        ensure!(self.pc == 0x8000_2060, "unexpected DSP configuration entry");
        let mut total = 0;
        for end in [0x8000_2214, 0x8000_29c0, 0x8000_22d4, 0x8000_22d8] {
            let mut expected = Expected::new(&self.memory);
            match end {
                0x8000_2214 => expected.import()?,
                0x8000_29c0 => expected.respond()?,
                0x8000_22d4 => expected.publish(self, 0x1182_a104, 0x8000_0c0c)?,
                _ => expected.publish(self, 0x1182_a27c, 0x8000_100c)?,
            }
            let stores = expected.stores;
            let start = self.memory.changes.len();
            self.until(end)?;
            let actual = self
                .memory
                .changes
                .get(start..)
                .context("missing DSP configuration stores")?;
            check(actual, &stores)?;
            total += actual.len();
        }
        // Count repeated configuration stores, excluding the two stack frames.
        Ok(total - 2 * 16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;

    #[test]
    fn compact_stndw_uses_eight_bytes_of_displacement() -> Result<(), Box<dyn std::error::Error>> {
        // Isolate the store at 0x80002be0. The destination is four
        // bytes off doubleword alignment and its neighbours must survive.
        let mut cpu = Cpu::start(&vec![0; 0x4_2c00], &Trace::default())?;
        cpu.pc = 0x8000_2be0;
        cpu.memory.store(cpu.pc, 2, 0x0874)?;
        cpu.memory.store(cpu.pc + 28, 4, 0xe024_0000)?;
        let base = 0x1182_9d2c;
        cpu.regs.write(false, 4, base)?;
        cpu.regs.write(false, 6, 0x4433_2211)?;
        cpu.regs.write(false, 7, 0x8877_6655)?;
        cpu.memory.store(base, 8, u64::MAX)?;
        cpu.memory.store(base + 16, 8, u64::MAX)?;
        cpu.memory.changes.clear();
        cpu.issue()?;
        assert_eq!(cpu.pc, 0x8000_2be2);
        assert_eq!(cpu.memory.changes.len(), 8);
        assert_eq!(cpu.memory.load(base, 8)?, u64::MAX);
        assert_eq!(cpu.memory.load(base + 8, 8)?, 0x8877_6655_4433_2211);
        assert_eq!(cpu.memory.load(base + 16, 8)?, u64::MAX);
        Ok(())
    }

    #[test]
    fn imports_use_sparse_offsets_and_out_of_order_words() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut data = Memory {
            bytes: vec![0; 0x6_0000],
            changes: Vec::new(),
        };
        for offset in 0..0x1140 {
            data.store(0x8000_0000 + offset, 1, u64::from(offset % 251 + 1))?;
        }
        let mut expected = Expected::new(&data);
        expected.import()?;
        let mut trace = Vec::new();
        for (source, dest, len) in [
            (0x0400, 0x9d2c, 16),
            (0x0420, 0x9d4c, 60),
            (0x0464, 0x9d90, 4),
            (0x045c, 0x9d88, 8),
            (0x0468, 0x9d94, 24),
            (0x0548, 0x9e74, 4),
            (0x052c, 0x9e58, 4),
            (0x0600, 0x9f24, 16),
            (0x0618, 0x9f3c, 8),
            (0x0610, 0x9f34, 8),
            (0x0630, 0x9f54, 8),
            (0x0a00, 0xa0bc, 16),
            (0x0a18, 0xa0d4, 8),
            (0x0a10, 0xa0cc, 8),
            (0x0a20, 0xa0dc, 4),
            (0x0a28, 0xa0e4, 16),
            (0x0c00, 0xa0f8, 12),
            (0x0d30, 0xa228, 8),
            (0x1000, 0xa270, 12),
            (0x1130, 0xa3a0, 8),
        ] {
            for offset in 0..len {
                trace.push((
                    0x1182_0000 + dest + offset,
                    u8::try_from((source + offset) % 251 + 1)?,
                ));
            }
        }
        check(&trace, &expected.stores)?;
        trace.swap(8, 16);
        assert!(check(&trace, &expected.stores).is_err(), "reordered stores");
        Ok(())
    }

    #[test]
    fn responses_preserve_bytes_around_the_partial_stores() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut data = Memory {
            bytes: vec![0xad; 0x6_0000],
            changes: Vec::new(),
        };
        data.store(0x1182_9d1c, 8, 0x8765_4321_1234_5678)?;
        let mut expected = Expected::new(&data);
        expected.respond()?;
        let bytes = |address, count| {
            expected
                .stores
                .iter()
                .filter_map(|&(a, b)| (address..address + count).contains(&a).then_some(b))
                .collect::<Vec<_>>()
        };
        assert_eq!(expected.stores.len(), 80);
        assert_eq!(bytes(0x8000_0130, 4), [0, 0xad, 0xad, 0xad]);
        assert_eq!(
            bytes(0x8000_013c, 8),
            [0, 0x56, 0, 0, 0x21, 0x43, 0x65, 0x87]
        );
        assert_eq!(bytes(0x8000_0410, 16), [0xff; 16]);
        assert_eq!(bytes(0x8000_0754, 4), [0, 0, 0xad, 0xad]);
        assert_eq!(bytes(0x8000_0a38, 4), [0, 0xad, 0xad, 0xad]);
        Ok(())
    }

    #[test]
    fn both_publication_passes_are_required_even_when_they_agree()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(&vec![0x5c; 0x6_0000], &Trace::default())?;
        cpu.regs.write(true, 15, 0x1183_0000)?;
        cpu.regs.write(true, 13, 0x1122_3344)?;
        let mut expected = Expected::new(&cpu.memory);
        expected.publish(&cpu, 0x1182_a104, 0x8000_0c0c)?;
        let mut trace = expected.stores.clone();
        assert_eq!(trace.len(), 859);
        assert_eq!(trace.get(8), Some(&(0x1182_fffc, 0x44)));
        let mut shared = trace
            .iter()
            .filter(|(addr, _)| *addr >= 0x8000_0000)
            .copied();
        let mut record = [0; 292];
        record[..4].copy_from_slice(&[0xff, 0, 0x5c, 0x5c]);
        record[274..276].fill(0x5c);
        record[284..288].fill(0x5c);
        record[290..].fill(0x5c);
        for offset in (0..273)
            .chain(4..276)
            .chain(284..288)
            .chain(276..284)
            .chain(288..292)
        {
            let byte = *record.get(offset).context("record offset")?;
            assert_eq!(
                shared.next(),
                Some((0x8000_0c0c + u32::try_from(offset)?, byte))
            );
        }
        assert_eq!(shared.next(), None);
        let old = trace.remove(302);
        assert!(check(&trace, &expected.stores).is_err(), "lost first copy");
        trace.insert(302, (old.0, old.1 ^ 1));
        assert!(check(&trace, &expected.stores).is_err(), "wrong byte");
        Ok(())
    }
}
