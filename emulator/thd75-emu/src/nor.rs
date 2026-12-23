// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! In-memory NOR command handling for the six V1.03 settings sectors.
//!
//! Model observed halfword and buffered programming and sector erases. The
//! boot program remains readable after its executable mapping is removed.

use anyhow::{Context, Result, bail, ensure};

use crate::machine::{Cpu, fail};

const BASE: u64 = 0x6000_0000;
pub(crate) const SECTOR_BYTES: usize = 0x2_0000;
const SECTOR: u64 = SECTOR_BYTES as u64;
const SETTINGS: u64 = 0xA_0000;
pub(crate) const CAPACITY: usize = 6 * SECTOR_BYTES;
const END: u64 = SETTINGS + CAPACITY as u64;
const PAGE: usize = 256;

#[derive(Clone, Default)]
enum Phase {
    #[default]
    Idle,
    Unlock(u64),
    Command(u64),
    Erase,
    EraseUnlock,
    EraseConfirm,
    Word(u64),
    Count(u64),
    Buffer {
        start: u64,
        bytes: Vec<u8>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Activity {
    writes: usize,
    programs: usize,
    erases: usize,
}

#[derive(Clone)]
pub(crate) struct Nor {
    program: Vec<u8>,
    /// Committed settings bytes. An incomplete page lives only in `phase`.
    pub(crate) data: Vec<u8>,
    /// At least one committed byte changed since the last checkpoint.
    pub(crate) dirty: bool,
    /// Halfword strobes, including the unlock, count and confirm commands.
    pub(crate) bus_writes: usize,
    /// Completed programs, each either a single halfword or one full page.
    pub(crate) transactions: usize,
    erases: usize,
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
            dirty: false,
            bus_writes: 0,
            transactions: 0,
            erases: 0,
            phase: Phase::Idle,
        })
    }

    pub(crate) const fn is_pending(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    pub(crate) const fn activity(&self) -> Activity {
        Activity {
            writes: self.bus_writes,
            programs: self.transactions,
            erases: self.erases,
        }
    }

    /// An ordinary V1.03 setting replacement commits a 256-byte page and
    /// three directory words. At the end of a sector the guest also copies
    /// each live page with one directory word, programs three header words
    /// and erases the old sector. Keep both paths exact.
    pub(crate) const fn replaced_page(&self, before: Activity) -> bool {
        let programs = self.transactions - before.programs;
        let writes = self.bus_writes - before.writes;
        match self.erases - before.erases {
            0 => programs == 4 && writes == 145,
            1 if programs >= 7 => {
                let pages = (programs - 7) / 2;
                pages <= SECTOR_BYTES / PAGE - 4
                    && programs == 7 + pages * 2
                    && writes == 145 + 3 * 4 + 6 + pages * (133 + 4)
            }
            _ => false,
        }
    }

    // Three program operations create a new directory entry and its page.
    pub(crate) const fn created_page(&self, before: Activity) -> bool {
        self.transactions == before.programs + 3
            && self.bus_writes == before.writes + 141
            && self.erases == before.erases
    }

    /// Look up logical page 6 in the active settings sector. The first
    /// four pages hold the sector header and one directory word per page.
    pub(crate) fn committed_selection(&self, expected: &[u8]) -> bool {
        self.committed_page(0x80, 6, expected)
    }

    pub(crate) fn committed_page(&self, bank: u8, number: u8, expected: &[u8]) -> bool {
        matches!(self.active_page(bank, number), Ok(Some(page)) if page == expected)
    }

    // The directory tag identifies a live page even when every byte
    // in the ARM mirror is still erased.
    pub(crate) fn active_page(&self, bank: u8, number: u8) -> Result<Option<&[u8; PAGE]>> {
        let mut active = self
            .data
            .as_chunks::<SECTOR_BYTES>()
            .0
            .iter()
            .filter(|sector| sector.starts_with(&[bank, 0x3f]))
            .flat_map(|sector| {
                sector
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(sector.as_chunks::<PAGE>().0)
                    .skip(4)
            })
            .filter(|(tag, _)| *tag == &[0x3f, number]);
        let first = active.next().map(|(_, page)| page);
        ensure!(
            active.next().is_none(),
            "duplicate live settings page {bank:#x}/{number:#x}"
        );
        Ok(first)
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

    /// Programming can only clear bits. Reject the entire word or page if
    /// any bit would require a separate sector erase.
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
        self.dirty |= target != data;
        target.copy_from_slice(data);
        Ok(())
    }

    fn erase(&mut self, sector: u64) -> Result<()> {
        let start = sector
            .checked_sub(SETTINGS)
            .context("erase outside settings NOR")?;
        let target = self
            .data
            .get_mut(usize::try_from(start)?..)
            .and_then(|tail| tail.get_mut(..SECTOR_BYTES))
            .context("erase past settings NOR")?;
        self.erases = self.erases.checked_add(1).context("NOR erase count")?;
        self.dirty |= target.iter().any(|&byte| byte != 0xff);
        target.fill(0xff);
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
            Phase::Command(0) if (offset, word) == (0xAAA, 0x80) => Phase::Erase,
            Phase::Erase if (offset, word) == (0xAAA, 0xAA) => Phase::EraseUnlock,
            Phase::EraseUnlock if (offset, word) == (0x554, 0x55) => Phase::EraseConfirm,
            Phase::EraseConfirm if (offset, word) == (sector, 0x30) => {
                self.erase(sector)?;
                Phase::Idle
            }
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

    fn prepare_erase(nor: &mut Nor) -> Result<()> {
        unlock(nor, 0)?;
        nor.write(0xAAA, 2, 0x80)?;
        unlock(nor, 0)
    }

    #[test]
    fn selection_commit_requires_a_unique_active_directory_entry()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut nor = Nor::new(&[], vec![0xff; CAPACITY])?;
        assert_eq!(nor.active_page(0x80, 6)?, None);
        let expected = [0x45; PAGE];
        let sector = nor.data.get_mut(SECTOR_BYTES..).context("second sector")?;
        sector
            .get_mut(..2)
            .context("header")?
            .copy_from_slice(&[0x80, 0x3f]);
        sector
            .get_mut(8..10)
            .context("directory")?
            .copy_from_slice(&[0x3f, 6]);
        sector
            .get_mut(4 * PAGE..5 * PAGE)
            .context("page")?
            .copy_from_slice(&expected);
        assert!(nor.committed_selection(&expected), "valid selection page");
        assert!(!nor.committed_selection(&[0; PAGE]), "unequal page");
        let tag = SECTOR_BYTES + 10;
        nor.data
            .get_mut(tag..tag + 2)
            .context("duplicate")?
            .copy_from_slice(&[0x3f, 6]);
        assert!(!nor.committed_selection(&expected), "duplicate page");
        assert!(
            nor.active_page(0x80, 6).is_err(),
            "duplicate treated as absent"
        );
        *nor.data.get_mut(tag).context("inactive")? = 0x1f;
        assert!(nor.committed_selection(&expected), "retired page");
        *nor.data.get_mut(SECTOR_BYTES).context("sector")? = 0x81;
        assert!(!nor.committed_selection(&expected), "wrong logical sector");
        Ok(())
    }

    #[test]
    fn erase_commits_only_the_selected_settings_sector() -> Result<(), Box<dyn std::error::Error>> {
        let mut nor = Nor::new(&[], vec![0; CAPACITY])?;
        let sector = SETTINGS + SECTOR;
        prepare_erase(&mut nor)?;
        assert!(nor.is_pending());
        assert!(!nor.dirty);
        assert!(nor.read(sector, 2).is_err());
        nor.write(sector, 2, 0x30)?;
        assert!(!nor.is_pending());
        assert!(nor.dirty);
        assert_eq!(nor.read(sector - 2, 2)?, 0);
        assert_eq!(nor.read(sector, 2)?, 0xffff);
        assert_eq!(nor.read(sector + SECTOR - 2, 2)?, 0xffff);
        assert_eq!(nor.read(sector + SECTOR, 2)?, 0);
        assert_eq!((nor.bus_writes, nor.transactions, nor.erases), (6, 0, 1));
        Ok(())
    }

    #[test]
    fn malformed_erase_cannot_change_data_or_boot_program() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut nor = Nor::new(&vec![0x5a; SECTOR_BYTES], vec![0; CAPACITY])?;
        for (offset, value) in [(0, 0x30), (SETTINGS + 2, 0x30), (0xAAA, 0x10)] {
            prepare_erase(&mut nor)?;
            assert!(nor.write(offset, 2, value).is_err());
            assert_eq!(nor.read(0, 2)?, 0x5a5a);
            assert!(nor.data.iter().all(|&b| b == 0));
            assert_eq!(nor.erases, 0);
            assert!(!nor.dirty);
        }
        Ok(())
    }

    #[test]
    fn rom_and_settings_have_distinct_read_windows() -> Result<(), Box<dyn std::error::Error>> {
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
    fn word_programming_is_sector_local_and_can_only_clear_bits()
    -> Result<(), Box<dyn std::error::Error>> {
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
    fn page_commits_only_after_a_complete_ordered_transfer()
    -> Result<(), Box<dyn std::error::Error>> {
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
    fn malformed_transfers_leave_data_unchanged() -> Result<(), Box<dyn std::error::Error>> {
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
    fn forbidden_transition_in_last_word_rejects_the_entire_page()
    -> Result<(), Box<dyn std::error::Error>> {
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
