// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The emulator owns the layout of one FAT16 partition. Build a checked
//! directory index without mounting a volume or trusting guest file names
//! as host paths. Use the same index for capture, restore and SD browsing.

use super::{CAPACITY, CLUSTER, DATA, FAT_SECTORS, ROOT, SECTOR, START, SdEntry};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

mod insert;

const FIRST: usize = (START + 1) * SECTOR;
const SECOND: usize = FIRST + FAT_SECTORS * SECTOR;
const LIMIT: usize = 2 + (CAPACITY - DATA * SECTOR) / CLUSTER;
const UNITS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

fn offset(cluster: u16) -> Result<usize> {
    let index = usize::from(cluster);
    ensure!((2..LIMIT).contains(&index), "invalid FAT cluster {cluster}");
    Ok(DATA * SECTOR + (index - 2) * CLUSTER)
}

fn checksum(alias: &[u8; 11]) -> u8 {
    alias
        .iter()
        .fold(0_u8, |sum, b| sum.rotate_right(1).wrapping_add(*b))
}

fn alias_text(bytes: &[u8; 11]) -> Result<String> {
    let base = std::str::from_utf8(&bytes[..8])?.trim_end_matches(' ');
    let extension = std::str::from_utf8(&bytes[8..])?.trim_end_matches(' ');
    ensure!(
        !base.is_empty() && bytes.is_ascii(),
        "invalid SD short name"
    );
    if extension.is_empty() {
        Ok(base.to_owned())
    } else {
        Ok(format!("{base}.{extension}"))
    }
}

fn valid_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.encode_utf16().count() <= 255
            && !name.starts_with(' ')
            && !name.ends_with([' ', '.'])
            && !name.contains(['"', '*', '/', ':', '<', '>', '?', '\\', '|', '\u{ffff}'])
            && !name.chars().any(char::is_control),
        "invalid FAT name"
    );
    Ok(())
}

// A VFAT long name precedes its short entry, highest ordinal first.
// Exact multiples of 13 UTF-16 units have no padding or terminator.
fn long_name(parts: &[[u8; 32]], alias: &[u8; 11]) -> Result<String> {
    let mut units = Vec::with_capacity(parts.len() * 13);
    for (index, part) in parts.iter().rev().enumerate() {
        let last = index + 1 == parts.len();
        let ordinal = u8::try_from(index + 1)? | if last { 0x40 } else { 0 };
        ensure!(
            part[0] == ordinal
                && part[12] == 0
                && part[13] == checksum(alias)
                && part[26..28] == [0; 2],
            "invalid SD long name"
        );
        for i in UNITS {
            let pair = part.get(i..i + 2).context("invalid name offset")?;
            units.push(u16::from_le_bytes(pair.try_into()?));
        }
    }
    if let Some(len) = units.iter().position(|&v| v == 0) {
        let rest = units.get(len..).context("missing name padding")?;
        ensure!(
            rest.len() <= 13 && rest.iter().skip(1).all(|&v| v == 0xffff),
            "invalid name padding"
        );
        units.truncate(len);
    }
    Ok(String::from_utf16(&units)?)
}

// A single allocation set for the entire tree catches cycles within
// one chain and cross-links between unrelated files or directories.
struct Index<'a> {
    disk: &'a [u8],
    fat: &'a [[u8; 2]],
    used: BTreeSet<u16>,
}

impl<'a> Index<'a> {
    fn new(disk: &'a [u8]) -> Result<Self> {
        ensure!(disk.len() == CAPACITY, "unexpected SD card length");
        let bpb = disk
            .get(START * SECTOR..FIRST)
            .context("missing SD boot sector")?;
        ensure!(
            disk.get(510..512) == Some(&[0x55, 0xaa])
                && disk.get(450) == Some(&6)
                && disk.get(454..462) == Some(&[0, 8, 0, 0, 0, 0, 1, 0])
                && bpb.get(11..24) == Some(&[0, 2, 4, 1, 0, 2, 0, 2, 0, 0, 0xf8, 64, 0])
                && bpb.get(28..36) == Some(&[0, 8, 0, 0, 0, 0, 1, 0])
                && bpb.get(510..512) == Some(&[0x55, 0xaa]),
            "unsupported virtual FAT16 geometry"
        );
        let fat = disk.get(FIRST..SECOND).context("missing FAT")?;
        ensure!(
            Some(fat) == disk.get(SECOND..ROOT * SECTOR),
            "FAT copies disagree"
        );
        ensure!(
            fat.starts_with(&[0xf8, 0xff, 0xff, 0xff]),
            "invalid FAT header"
        );
        Ok(Self {
            disk,
            fat: fat.as_chunks::<2>().0,
            used: BTreeSet::new(),
        })
    }

    fn chain(&mut self, mut id: u16) -> Result<Vec<u16>> {
        let mut clusters = vec![];
        loop {
            ensure!(
                (2..LIMIT).contains(&usize::from(id)) && self.used.insert(id),
                "invalid or shared FAT cluster {id}"
            );
            clusters.push(id);
            id = u16::from_le_bytes(*self.fat.get(usize::from(id)).context("short FAT")?);
            if id >= 0xfff8 {
                return Ok(clusters);
            }
        }
    }

    // Only the root directory occupies a fixed sector range. Child
    // directories can have fragmented chains, including across name records.
    fn directory_bytes(&self, id: u16, clusters: &[u16]) -> Result<Vec<u8>> {
        let mut raw = Vec::new();
        if id == 0 {
            raw.extend_from_slice(
                self.disk
                    .get(ROOT * SECTOR..DATA * SECTOR)
                    .context("missing SD root")?,
            );
        } else {
            for &cluster in clusters {
                let pos = offset(cluster)?;
                raw.extend_from_slice(self.disk.get(pos..pos + CLUSTER).context("short folder")?);
            }
        }
        Ok(raw)
    }

    fn folder(&mut self, id: u16, parent: u16, clusters: Vec<u16>) -> Result<Folder> {
        let raw = self.directory_bytes(id, &clusters)?;
        let mut entries = vec![];
        let mut names = BTreeSet::new();
        let mut parts = Vec::new();
        let mut deleted: Vec<Range<usize>> = Vec::new();
        let mut end = 0;
        for entry in raw.as_chunks::<32>().0.iter().take_while(|row| row[0] != 0) {
            end += 1;
            if entry[0] == 0xe5 {
                ensure!(parts.is_empty(), "orphaned SD long name");
                if let Some(run) = deleted.last_mut()
                    && run.end == end - 1
                {
                    run.end = end;
                } else {
                    deleted.push(end - 1..end);
                }
                continue;
            }
            let attr = entry[11];
            if attr == 15 {
                ensure!(parts.len() < 20, "oversized SD long name");
                parts.push(*entry);
                continue;
            }
            let first = u16::from_le_bytes([entry[26], entry[27]]);
            let size = u32::from_le_bytes(entry[28..32].try_into()?);
            let short: [u8; 11] = entry[..11].try_into()?;
            let alias = alias_text(&short)?;
            ensure!(entry[20..22] == [0; 2], "invalid FAT16 high cluster");
            if matches!(alias.as_str(), "." | "..") {
                let expected = if alias == "." { id } else { parent };
                ensure!(
                    id != 0 && first == expected && size == 0 && attr == 16 && parts.is_empty(),
                    "invalid parent link"
                );
                continue;
            }
            let name = if parts.is_empty() {
                alias.clone()
            } else {
                long_name(&parts, &short)?
            };
            parts.clear();
            valid_name(&name)?;
            valid_name(&alias)?;
            ensure!(
                names.insert(alias.to_ascii_uppercase())
                    && (name.eq_ignore_ascii_case(&alias)
                        || names.insert(name.to_ascii_uppercase())),
                "ambiguous SD file name"
            );
            let directory = attr & 16 != 0;
            ensure!(attr & 0xc8 == 0, "unsupported SD attributes");
            let chain = if first == 0 && !directory && size == 0 {
                vec![]
            } else {
                self.chain(first)?
            };
            ensure!(
                if directory {
                    size == 0
                } else {
                    chain.len() == usize::try_from(size)?.div_ceil(CLUSTER)
                },
                "invalid SD file extent"
            );
            entries.push(Entry {
                meta: SdEntry {
                    name,
                    alias,
                    size,
                    directory,
                },
                short,
                chain,
            });
        }
        ensure!(parts.is_empty(), "incomplete SD long name");
        if let Some(run) = deleted.last()
            && run.end == end
        {
            end = run.start;
            let _ = deleted.pop();
        }
        Ok(Folder {
            entries,
            clusters,
            end,
            deleted,
            names,
        })
    }
}

pub(super) struct Entry {
    pub(super) meta: SdEntry,
    pub(super) short: [u8; 11],
    chain: Vec<u16>,
}

impl Entry {
    pub(super) fn bytes(
        &self,
        disk: &[u8],
        mut extents: Option<&mut Vec<usize>>,
    ) -> Result<Vec<u8>> {
        ensure!(!self.meta.directory, "expected an SD file");
        let mut bytes = Vec::with_capacity(self.chain.len() * CLUSTER);
        for &id in &self.chain {
            let pos = offset(id)?;
            if let Some(offsets) = &mut extents {
                offsets.push(pos);
            }
            bytes.extend_from_slice(disk.get(pos..pos + CLUSTER).context("invalid SD cluster")?);
        }
        bytes.truncate(usize::try_from(self.meta.size)?);
        Ok(bytes)
    }
}

struct Folder {
    entries: Vec<Entry>,
    clusters: Vec<u16>,
    end: usize,
    deleted: Vec<Range<usize>>,
    names: BTreeSet<String>,
}

impl Folder {
    fn find(&self, name: &str) -> Result<&Entry> {
        valid_name(name)?;
        self.entries
            .iter()
            .find(|item| {
                item.meta.name.eq_ignore_ascii_case(name)
                    || item.meta.alias.eq_ignore_ascii_case(name)
            })
            .context("SD entry does not exist")
    }
}

pub(super) struct Volume<'a> {
    folders: BTreeMap<u16, Folder>,
    disk: &'a [u8],
    fat: &'a [[u8; 2]],
}

impl<'a> Volume<'a> {
    pub(super) fn open(disk: &'a [u8]) -> Result<Self> {
        let mut index = Index::new(disk)?;
        let mut folders = BTreeMap::new();
        let mut pending = vec![(0, 0, vec![])];
        while let Some((id, parent, chain)) = pending.pop() {
            let folder = index.folder(id, parent, chain)?;
            for entry in &folder.entries {
                if entry.meta.directory {
                    pending.push((
                        *entry.chain.first().context("empty folder")?,
                        id,
                        entry.chain.clone(),
                    ));
                }
            }
            drop(folders.insert(id, folder));
        }
        ensure!(
            index.used.len() == index.fat.iter().skip(2).filter(|v| **v != [0; 2]).count(),
            "unreferenced SD clusters"
        );
        Ok(Self {
            disk,
            folders,
            fat: index.fat,
        })
    }

    fn folder(&self, path: &str) -> Result<&Folder> {
        let path = path
            .strip_prefix('/')
            .context("use an absolute SD path starting with /")?;
        let mut dir = self.folders.get(&0).context("missing SD root")?;
        if !path.is_empty() {
            for name in path.strip_suffix('/').unwrap_or(path).split('/') {
                let entry = dir.find(name)?;
                ensure!(entry.meta.directory, "expected an SD directory");
                dir = self
                    .folders
                    .get(entry.chain.first().context("empty directory")?)
                    .context("directory missing")?;
            }
        }
        Ok(dir)
    }

    pub(super) fn entries(&self, path: &str) -> Result<&[Entry]> {
        Ok(&self.folder(path)?.entries)
    }

    fn parent<'p>(&self, path: &'p str) -> Result<(&Folder, &'p str)> {
        let (folder, name) = path.rsplit_once('/').context("use an absolute SD path")?;
        valid_name(name)?;
        ensure!(!folder.ends_with('/'), "unexpected empty SD directory name");
        Ok((
            self.folder(if folder.is_empty() { "/" } else { folder })?,
            name,
        ))
    }

    pub(super) fn read(&self, path: &str) -> Result<Vec<u8>> {
        let (folder, name) = self.parent(path)?;
        folder.find(name)?.bytes(self.disk, None)
    }
}
