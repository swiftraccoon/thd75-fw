// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A synthetic, single-partition FAT16 card. The guest manages its filesystem.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use unicorn_engine::RegisterARM as Arm;

use crate::machine::{Cpu, num, watch};

mod remount;
pub(crate) use remount::remount;

const SECTOR: usize = 512;
const START: usize = 2048;
const COUNT: usize = 65_536;
const FAT_SECTORS: usize = 64;
const ROOT: usize = START + 1 + 2 * FAT_SECTORS;
const DATA: usize = ROOT + 32;
const CLUSTER: usize = 4 * SECTOR;
const IDENTIFY: u64 = 0xc00f_dbbc;
const GEOMETRY: u64 = 0xc00f_e84c;
const READ: u64 = 0xc00f_e524;
const WRITE: u64 = 0xc00f_e654;

#[derive(Default)]
pub(crate) struct Card {
    pub(crate) disk: Vec<u8>,
    pub(crate) identifications: usize,
    pub(crate) confirmation: Option<u32>,
    latch_cleared: bool,
}

/// Format one sector at a time. All offsets into a sector are fixed by
/// the partition and FAT16 formats.
fn sector_mut(disk: &mut [u8], lba: usize) -> Result<&mut [u8; SECTOR]> {
    disk.as_chunks_mut::<SECTOR>()
        .0
        .get_mut(lba)
        .context("sector outside card")
}

fn blank() -> Result<Vec<u8>> {
    let mut disk = vec![0; SECTOR * (START + COUNT)];
    let start = u32::try_from(START)?.to_le_bytes();
    let count = u32::try_from(COUNT)?.to_le_bytes();
    // MBR with one FAT16 partition starting at LBA 2048.
    let mbr = sector_mut(&mut disk, 0)?;
    mbr[446..454].copy_from_slice(&[0, 0x20, 0x21, 0, 6, 0xfe, 0xff, 0xff]);
    mbr[454..458].copy_from_slice(&start);
    mbr[458..462].copy_from_slice(&count);
    mbr[510..512].copy_from_slice(&[0x55, 0xaa]);

    // BIOS parameter block. One reserved sector, two FATs and 512 root entries.
    let bpb = sector_mut(&mut disk, START)?;
    bpb[..11].copy_from_slice(b"\xeb\x3c\x90MSDOS5.0");
    bpb[11..13].copy_from_slice(&u16::try_from(SECTOR)?.to_le_bytes());
    bpb[13] = 4; // sectors per cluster
    bpb[14] = 1;
    bpb[16] = 2;
    bpb[17..19].copy_from_slice(&512u16.to_le_bytes());
    bpb[21] = 0xf8;
    bpb[22..24].copy_from_slice(&u16::try_from(FAT_SECTORS)?.to_le_bytes());
    bpb[24] = 63;
    bpb[26] = 255;
    bpb[28..32].copy_from_slice(&start);
    bpb[32..36].copy_from_slice(&count);
    bpb[36..39].copy_from_slice(&[0x80, 0, 0x29]);
    bpb[39..43].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    bpb[43..62].copy_from_slice(b"NO NAME    FAT16   ");
    bpb[510..512].copy_from_slice(&[0x55, 0xaa]);
    for first in [START + 1, START + 1 + FAT_SECTORS] {
        sector_mut(&mut disk, first)?[..4].copy_from_slice(&[0xf8, 0xff, 0xff, 0xff]);
    }
    Ok(disk)
}

pub(crate) fn install(cpu: &mut Cpu<'_>, disk: Option<Vec<u8>>) -> Result<()> {
    let disk = disk.map_or_else(blank, Ok)?;
    ensure!(
        disk.len() == SECTOR * (START + COUNT),
        "unexpected SD card size"
    );
    cpu.get_data_mut().devices.card.disk = disk;
    remount::observe(cpu)?;
    for address in [IDENTIFY, GEOMETRY, READ, WRITE] {
        let _ = watch(cpu, address, move |cpu| transfer(cpu, address))?;
    }
    Ok(())
}

/// Only the four physical drive routines return directly to the caller.
/// The guest owns the filesystem and performs all directory and FAT updates.
fn transfer(cpu: &mut Cpu<'_>, address: u64) -> Result<()> {
    ensure!(cpu.reg_read(Arm::R0)? == 0, "unexpected SD drive");
    let bytes = match address {
        IDENTIFY => {
            let table = u64::from(num(cpu, 0xc00f_dbb0, 4)?);
            let context = u64::from(num(cpu, table + 24, 4)?);
            ensure!(context == 0xc221_3be0, "unexpected SD drive context");
            cpu.mem_write(context + 12, &[6, 0, 0, 0, 0x11, 0, 0, 0])?;
            let card = &mut cpu.get_data_mut().devices.card;
            card.identifications = card
                .identifications
                .checked_add(1)
                .context("SD identification count")?;
            0
        }
        GEOMETRY => SECTOR,
        _ => sectors(cpu, address)?,
    };
    cpu.reg_write(Arm::R0, bytes as u64)?;
    cpu.reg_write(Arm::PC, cpu.reg_read(Arm::LR)?)?;
    Ok(())
}

/// The guest passes a sector count in R2 and a byte count on the stack.
/// Require agreement before copying between guest DDR and the virtual disk.
fn sectors(cpu: &mut Cpu<'_>, address: u64) -> Result<usize> {
    let start = usize::try_from(cpu.reg_read(Arm::R1)?)?;
    let count = usize::try_from(cpu.reg_read(Arm::R2)?)?;
    let ptr = cpu.reg_read(Arm::R3)?;
    ensure!(
        start < START + COUNT && count > 0 && count <= START + COUNT - start,
        "SD request outside card, LBA {start}, count {count}"
    );
    let len = count * SECTOR;
    ensure!(
        usize::try_from(num(cpu, cpu.reg_read(Arm::SP)?, 4)?)? == len,
        "SD transfer length disagrees with sector count"
    );
    ensure!(
        (0xc028_0000..=0xc400_0000 - len as u64).contains(&ptr),
        "SD buffer outside DDR"
    );
    let range = start * SECTOR..(start + count) * SECTOR;
    if address == READ {
        let bytes = cpu
            .get_data()
            .devices
            .card
            .disk
            .get(range)
            .context("SD read extent")?
            .to_vec();
        cpu.mem_write(ptr, &bytes)?;
    } else {
        ensure!(
            address == WRITE && start >= START,
            "SD write outside partition"
        );
        let bytes = cpu.mem_read_as_vec(ptr, len)?;
        cpu.get_data_mut()
            .devices
            .card
            .disk
            .get_mut(range)
            .context("SD write extent")?
            .copy_from_slice(&bytes);
    }
    Ok(len)
}

/// Only the fixed, synthetic FAT16 geometry is supported. Short directory
/// aliases identify files uniquely even when their long names share a prefix.
impl Card {
    pub(crate) fn captures(&self) -> Result<BTreeMap<[u8; 11], Vec<u8>>> {
        let disk = &self.disk;
        ensure!(
            disk.len() == SECTOR * (START + COUNT),
            "invalid virtual card length"
        );
        let first = (START + 1) * SECTOR;
        let second = first + FAT_SECTORS * SECTOR;
        let fat = disk.get(first..second).context("missing primary FAT")?;
        ensure!(
            Some(fat) == disk.get(second..ROOT * SECTOR),
            "FAT copies disagree"
        );
        // One set across directories and files catches both cycles within
        // a chain and cross-linked files in the guest's allocation tables.
        let mut used = BTreeSet::new();
        let mut chain = |entry: &[u8; 32]| -> Result<Vec<u8>> {
            let mut bytes = Vec::new();
            let mut id = u16::from_le_bytes([entry[26], entry[27]]);
            loop {
                ensure!(
                    id >= 2 && used.insert(id),
                    "invalid or shared FAT cluster {id}"
                );
                let pos = DATA * SECTOR + (usize::from(id) - 2) * CLUSTER;
                bytes.extend_from_slice(
                    disk.get(pos..pos + CLUSTER)
                        .context("cluster outside card")?,
                );
                let i = 2 * usize::from(id);
                let next = fat.get(i..i + 2).context("cluster outside FAT")?;
                id = u16::from_le_bytes(next.try_into()?);
                if id >= 0xfff8 {
                    return Ok(bytes);
                }
            }
        };
        let mut directory = disk
            .get(ROOT * SECTOR..DATA * SECTOR)
            .context("missing root directory")?
            .to_vec();
        for name in [b"KENWOOD    ", b"TH-D75     ", b"CAPTURE    "] {
            let entry = entries(&directory)
                .find(|entry| entry[11] == 16 && &entry[..11] == name)
                .context("missing virtual capture directory")?;
            directory = chain(entry)?;
        }
        let mut files = BTreeMap::new();
        for entry in entries(&directory) {
            ensure!(
                entry[11] == 32 && &entry[8..11] == b"BMP",
                "unexpected capture entry"
            );
            let size = usize::try_from(u32::from_le_bytes(entry[28..32].try_into()?))?;
            let mut bytes = chain(entry)?;
            ensure!(
                bytes.len() - CLUSTER < size && size <= bytes.len(),
                "invalid BMP extent"
            );
            bytes.truncate(size);
            ensure!(
                files.insert(entry[..11].try_into()?, bytes).is_none(),
                "duplicate BMP alias"
            );
        }
        Ok(files)
    }
}

fn entries(directory: &[u8]) -> impl Iterator<Item = &[u8; 32]> {
    directory
        .as_chunks::<32>()
        .0
        .iter()
        .take_while(|entry| entry[0] != 0)
        .filter(|entry| !matches!(entry[0], b'.' | 0xe5) && entry[11] != 15)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::digest;
    use crate::machine::{create, word};
    use crate::nor::{CAPACITY, Nor};
    use unicorn_engine::Prot;

    #[test]
    fn blank_matches_fat16_fixture() -> Result<()> {
        assert_eq!(
            digest(&blank()?),
            "6af25d97da7909dd871b9099cd8a98cff57f3a5c6736e28a56d62eb3ed2de533"
        );
        Ok(())
    }

    #[test]
    fn sector_roundtrip_and_limits() -> Result<()> {
        let mut cpu = create(Nor::new(&[], vec![0xff; CAPACITY])?)?;
        ensure!(install(&mut cpu, Some(vec![0; SECTOR])).is_err());
        install(&mut cpu, None)?;
        let base = 0xc028_0000;
        cpu.mem_map(base, 4096, Prot::READ | Prot::WRITE)?;
        cpu.reg_write(Arm::SP, base + 2048)?;
        word(&mut cpu, base + 2048, u32::try_from(SECTOR)?)?;
        cpu.reg_write(Arm::R1, (START + COUNT - 1) as u64)?;
        cpu.reg_write(Arm::R2, 1)?;
        cpu.reg_write(Arm::R3, base)?;
        word(&mut cpu, base, 0x1234_5678)?;
        assert_eq!(sectors(&mut cpu, WRITE)?, SECTOR);
        word(&mut cpu, base, 0)?;
        assert_eq!(sectors(&mut cpu, READ)?, SECTOR);
        assert_eq!(num(&cpu, base, 4)?, 0x1234_5678);

        // Even with a matching byte count, no transfer may span the
        // physical end of the card or have a zero sector count.
        for count in [0, 2] {
            cpu.reg_write(Arm::R2, count)?;
            word(
                &mut cpu,
                base + 2048,
                u32::try_from(count)? * u32::try_from(SECTOR)?,
            )?;
            assert!(sectors(&mut cpu, READ).is_err());
            assert!(sectors(&mut cpu, WRITE).is_err());
        }
        cpu.reg_write(Arm::R2, 1)?;
        word(&mut cpu, base + 2048, u32::try_from(SECTOR)?)?;
        cpu.reg_write(Arm::R1, (START + COUNT) as u64)?;
        assert!(sectors(&mut cpu, READ).is_err());
        cpu.reg_write(Arm::R1, 0)?;
        assert!(sectors(&mut cpu, WRITE).is_err());
        assert_eq!(sectors(&mut cpu, READ)?, SECTOR);
        assert_eq!(num(&cpu, base + 510, 2)?, 0xaa55);
        cpu.reg_write(Arm::R3, base - 4)?;
        assert!(sectors(&mut cpu, READ).is_err());
        cpu.reg_write(Arm::R3, base)?;
        cpu.reg_write(Arm::R2, 2)?;
        assert!(sectors(&mut cpu, READ).is_err());
        Ok(())
    }

    #[test]
    fn capture_directory_follows_fragmented_chains_and_rejects_cycles() -> Result<()> {
        let mut card = Card {
            disk: blank()?,
            ..Card::default()
        };
        let top = DATA * SECTOR;
        let file = top + 2 * CLUSTER;
        for (offset, name, id) in [
            (ROOT * SECTOR, b"KENWOOD    ", 2),
            (top, b"TH-D75     ", 3),
            (top + CLUSTER, b"CAPTURE    ", 4),
            (file, b"IMAGE~1 BMP", 5),
        ] {
            let entry = card
                .disk
                .get_mut(offset..)
                .and_then(<[u8]>::first_chunk_mut::<32>)
                .context("directory entry")?;
            entry[..11].copy_from_slice(name);
            entry[11] = if offset == file { 32 } else { 16 };
            entry[26] = id;
            if offset == file {
                entry[28..32].copy_from_slice(&(u32::try_from(CLUSTER)? + 1).to_le_bytes());
            }
        }
        *card
            .disk
            .get_mut(top + 5 * CLUSTER)
            .context("test cluster")? = 42;
        let set = |card: &mut Card, id: usize, next: u16| -> Result<()> {
            for sector in [START + 1, START + 1 + FAT_SECTORS] {
                let entries = sector_mut(&mut card.disk, sector)?.as_chunks_mut::<2>().0;
                *entries.get_mut(id).context("test FAT entry")? = next.to_le_bytes();
            }
            Ok(())
        };
        for id in [2, 3, 4, 7] {
            set(&mut card, id, 0xffff)?;
        }
        set(&mut card, 5, 7)?;
        let files = card.captures()?;
        assert_eq!(
            files.get(b"IMAGE~1 BMP").and_then(|bmp| bmp.get(CLUSTER)),
            Some(&42)
        );
        set(&mut card, 7, 5)?;
        assert!(card.captures().is_err());
        set(&mut card, 7, 4)?;
        assert!(card.captures().is_err());
        set(&mut card, 7, 0xffff)?;
        sector_mut(&mut card.disk, START + 1)?[14] = 0;
        assert!(card.captures().is_err());
        Ok(())
    }
}
