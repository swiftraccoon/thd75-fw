// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! In-memory NOR command handling for the six V1.03 settings sectors.
//!
//! Model only the observed halfword and buffered programming sequences. The
//! boot program remains readable after its executable mapping is removed.

use anyhow::{Context, Result, bail, ensure};

use crate::machine::{Cpu, fail};

const BASE: u64 = 0x6000_0000;
const SECTOR_BYTES: usize = 0x2_0000;
const SECTOR: u64 = SECTOR_BYTES as u64;
const SETTINGS: u64 = 0xA_0000;
pub(crate) const CAPACITY: usize = 6 * SECTOR_BYTES;
const END: u64 = SETTINGS + CAPACITY as u64;
const PAGE: usize = 256;

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Unlock(u64),
    Command(u64),
    Word(u64),
    Count(u64),
    Buffer {
        start: u64,
        bytes: Vec<u8>,
    },
}

pub(crate) struct Nor {
    program: Vec<u8>,
    /// Committed settings bytes. An incomplete page lives only in `phase`.
    pub(crate) data: Vec<u8>,
    /// Halfword strobes, including the unlock, count and confirm commands.
    pub(crate) bus_writes: usize,
    /// Completed programs, each either a single halfword or one full page.
    pub(crate) transactions: usize,
    phase: Phase,
}

impl Nor {
    pub(crate) fn new(program: &[u8], settings: Vec<u8>) -> Result<Self> {
        ensure!(settings.len() == CAPACITY, "expected six settings sectors");
        ensure!(
            program.is_empty() || program.len() == SECTOR_BYTES,
            "expected one boot sector or application-only mode"
        );
        Ok(Self {
            program: program.to_vec(),
            data: settings,
            bus_writes: 0,
            transactions: 0,
            phase: Phase::Idle,
        })
    }

    pub(crate) const fn is_pending(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    fn read(&self, offset: u64, width: usize) -> Result<u64> {
        ensure!(matches!(width, 1 | 2 | 4 | 8), "invalid NOR read width");
        let (source, start) = if offset >= SETTINGS {
            ensure!(!self.is_pending(), "read during settings programming");
            (self.data.as_slice(), offset - SETTINGS)
        } else if self.program.is_empty() && (0x40..0x48).contains(&offset) {
            // Application-only startup reads the version from the boot header.
            (b"V1.01.00".as_slice(), offset - 0x40)
        } else {
            (self.program.as_slice(), offset)
        };
        let bytes = source
            .get(usize::try_from(start)?..)
            .and_then(|tail| tail.get(..width))
            .with_context(|| format!("unmapped NOR read at offset {offset:#x}"))?;
        let mut word = [0_u8; 8];
        word.get_mut(..width)
            .context("invalid NOR read width")?
            .copy_from_slice(bytes);
        Ok(u64::from_le_bytes(word))
    }

    /// Check every bit before committing a word or page. This model only
    /// clears bits and rejects operations that would require a sector erase.
    fn program(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        let start = offset
            .checked_sub(SETTINGS)
            .context("outside settings NOR")?;
        let target = self
            .data
            .get_mut(usize::try_from(start)?..)
            .and_then(|tail| tail.get_mut(..data.len()))
            .context("write past settings NOR")?;
        ensure!(
            target.iter().zip(data).all(|(old, new)| old & new == *new),
            "NOR programming would set a cleared bit at offset {offset:#x}"
        );
        self.transactions = self
            .transactions
            .checked_add(1)
            .context("NOR transaction count")?;
        target.copy_from_slice(data);
        Ok(())
    }

    fn write(&mut self, offset: u64, width: usize, value: u64) -> Result<()> {
        ensure!(
            width == 2 && offset & 1 == 0 && offset < END,
            "invalid NOR write"
        );
        let word = u16::try_from(value)?;
        self.bus_writes = self
            .bus_writes
            .checked_add(1)
            .context("NOR bus write count")?;
        let sector = offset & !(SECTOR - 1);
        self.phase = match std::mem::take(&mut self.phase) {
            Phase::Idle if (offset - sector, word) == (0xAAA, 0xAA) => Phase::Unlock(sector),
            Phase::Unlock(base) if (offset, word) == (base + 0x554, 0x55) => Phase::Command(base),
            Phase::Command(base) if (offset, word) == (base + 0xAAA, 0xA0) => Phase::Word(base),
            Phase::Word(base) if sector == base => {
                self.program(offset, &word.to_le_bytes())?;
                Phase::Idle
            }
            // Buffered writes unlock at the boot sector and address the count
            // within the destination's 4 KiB window.
            Phase::Command(0)
                if word == 0x25 && offset >= SETTINGS && offset.is_multiple_of(PAGE as u64) =>
            {
                Phase::Count(offset)
            }
            Phase::Count(start) if (offset, word) == ((start & !0xFFF) + 0x554, 127) => {
                Phase::Buffer {
                    start,
                    bytes: Vec::with_capacity(PAGE),
                }
            }
            Phase::Buffer { start, mut bytes } if bytes.len() < PAGE => {
                ensure!(
                    offset == start + bytes.len() as u64,
                    "nonsequential NOR page"
                );
                bytes.extend_from_slice(&word.to_le_bytes());
                Phase::Buffer { start, bytes }
            }
            Phase::Buffer { start, bytes } if (offset, word) == (start, 0x29) => {
                self.program(start, &bytes)?;
                Phase::Idle
            }
            _ => bail!("unexpected NOR command at offset {offset:#x} with value {word:#x}"),
        };
        Ok(())
    }
}

/// Serve guest bus transactions through the current CPU's own NOR state.
pub(crate) fn attach(cpu: &mut Cpu<'_>) -> Result<()> {
    cpu.mmio_map(
        BASE,
        END,
        Some(
            |cpu: &mut Cpu<'_>, offset, width| match cpu.get_data().nor.read(offset, width) {
                Ok(value) => value,
                Err(error) => {
                    fail(cpu, error);
                    0
                }
            },
        ),
        Some(|cpu: &mut Cpu<'_>, offset, width, value| {
            if let Err(error) = cpu.get_data_mut().nor.write(offset, width, value) {
                fail(cpu, error);
            }
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unlock(nor: &mut Nor, sector: u64) -> Result<()> {
        nor.write(sector + 0xAAA, 2, 0xAA)?;
        nor.write(sector + 0x554, 2, 0x55)
    }

    #[test]
    fn rom_and_settings_have_distinct_read_windows() -> Result<()> {
        let nor = Nor::new(&vec![0x5A; SECTOR_BYTES], vec![0xFF; CAPACITY])?;
        assert_eq!(nor.read(0x40, 2)?, 0x5A5A);
        assert!(nor.read(SECTOR - 1, 2).is_err());
        assert_eq!(nor.read(END - 1, 1)?, 0xFF);
        assert!(nor.read(END - 1, 2).is_err());
        let app = Nor::new(&[], vec![0; CAPACITY])?;
        assert_eq!(app.read(0x40, 8)?.to_le_bytes(), *b"V1.01.00");
        assert!(app.read(0x48, 1).is_err());
        assert!(Nor::new(&[], vec![0; 10]).is_err());
        Ok(())
    }

    #[test]
    fn word_programming_is_sector_local_and_can_only_clear_bits() -> Result<()> {
        let mut nor = Nor::new(&[], vec![0xFF; CAPACITY])?;
        let base = SETTINGS + 4 * SECTOR;
        unlock(&mut nor, base)?;
        nor.write(base + 0xAAA, 2, 0xA0)?;
        nor.write(base + 2, 2, 0x1234)?;
        assert_eq!(nor.read(base, 4)?, 0x1234_FFFF);
        assert_eq!((nor.bus_writes, nor.transactions), (4, 1));
        unlock(&mut nor, base)?;
        nor.write(base + 0xAAA, 2, 0xA0)?;
        assert!(nor.write(base + 2, 2, 0xFFFF).is_err());
        assert_eq!(nor.read(base + 2, 2)?, 0x1234);
        unlock(&mut nor, base)?;
        nor.write(base + 0xAAA, 2, 0xA0)?;
        assert!(nor.write(SETTINGS, 2, 0).is_err());
        assert_eq!(nor.transactions, 1);
        Ok(())
    }

    #[test]
    fn page_commits_only_after_a_complete_ordered_transfer() -> Result<()> {
        let mut nor = Nor::new(&[], vec![0xFF; CAPACITY])?;
        let start = END - PAGE as u64;
        unlock(&mut nor, 0)?;
        nor.write(start, 2, 0x25)?;
        nor.write((start & !0xFFF) + 0x554, 2, 127)?;
        for i in 0..128 {
            nor.write(start + 2 * i, 2, i)?;
        }
        assert!(nor.is_pending());
        assert!(nor.read(start, 2).is_err());
        assert!(nor.data.iter().all(|&b| b == 0xFF));
        nor.write(start, 2, 0x29)?;
        assert!(!nor.is_pending());
        assert_eq!(nor.read(start, 4)?, 0x0001_0000);
        assert_eq!(nor.read(END - 2, 2)?, 127);
        assert_eq!((nor.bus_writes, nor.transactions), (133, 1));
        Ok(())
    }

    #[test]
    fn malformed_transfers_leave_data_unchanged() -> Result<()> {
        let mut nor = Nor::new(&[], vec![0xFF; CAPACITY])?;
        assert!(nor.write(0xAAA, 1, 0xAA).is_err());
        assert!(nor.write(0xAAB, 2, 0xAA).is_err());
        unlock(&mut nor, 0)?;
        nor.write(SETTINGS, 2, 0x25)?;
        nor.write(SETTINGS + 0x554, 2, 127)?;
        assert!(nor.write(SETTINGS + 2, 2, 1).is_err());
        assert_eq!(nor.transactions, 0);
        assert!(nor.data.iter().all(|&b| b == 0xFF));
        Ok(())
    }

    #[test]
    fn forbidden_transition_in_last_word_rejects_the_entire_page() -> Result<()> {
        let mut nor = Nor::new(&[], vec![0xff; CAPACITY])?;
        let last = SETTINGS + PAGE as u64 - 2;
        nor.program(last, &[0, 0])?;
        let mut page = [0; PAGE];
        *page.last_mut().context("last byte in NOR page")? = 1;
        assert!(nor.program(SETTINGS, &page).is_err());
        assert_eq!(nor.transactions, 1);
        assert_eq!(nor.read(SETTINGS, 2)?, 0xffff);
        assert_eq!(nor.read(last, 2)?, 0);
        Ok(())
    }
}
