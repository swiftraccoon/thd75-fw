// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Add a single file to a detached copy, updating both FATs. Reuse
//! deleted records or append to a directory, growing its chain as needed.

use super::{
    CLUSTER, FIRST, Folder, LIMIT, ROOT, SECOND, SECTOR, UNITS, Volume, alias_text, checksum,
    offset,
};
use anyhow::{Context, Result, bail, ensure};

fn short_part(name: &str) -> String {
    name.bytes()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        .map(|b| char::from(b.to_ascii_uppercase()))
        .collect()
}

fn alias(folder: &Folder, name: &str) -> Result<[u8; 11]> {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let base = short_part(stem);
    let suffix = short_part(ext);
    let mut out = [b' '; 11];
    for (field, b) in out[8..].iter_mut().zip(suffix.bytes()) {
        *field = b;
    }
    // V1.03's import browser expects a long name. Always include it,
    // even when the supplied name would also fit an 8.3 entry.
    for i in 1..=999_999 {
        let tail = format!("~{i}");
        out[..8].fill(b' ');
        let prefix = if base.is_empty() { "FILE" } else { &base };
        let visible = prefix.bytes().take(8 - tail.len()).chain(tail.bytes());
        for (field, b) in out[..8].iter_mut().zip(visible) {
            *field = b;
        }
        let key = alias_text(&out)?;
        if !name.eq_ignore_ascii_case(&key) && !folder.names.contains(&key) {
            return Ok(out);
        }
    }
    bail!("no unique SD alias available")
}

fn records(
    name: &str,
    alias: &[u8; 11],
    first: u16,
    size: usize,
    stamp: [u8; 4],
) -> Result<Vec<[u8; 32]>> {
    let units: Vec<_> = name.encode_utf16().collect();
    let count = units.len().div_ceil(13);
    let mut rows = Vec::with_capacity(count + 1);
    for (n, part) in units.chunks(13).enumerate().rev() {
        let mut row = [0; 32];
        row[0] = u8::try_from(n + 1)? | if n + 1 == count { 0x40 } else { 0 };
        row[11] = 15;
        row[13] = checksum(alias);
        let padded = part
            .iter()
            .copied()
            .chain([0])
            .chain(std::iter::repeat(u16::MAX));
        for (pos, value) in UNITS.into_iter().zip(padded) {
            row.get_mut(pos..pos + 2)
                .context("invalid name offset")?
                .copy_from_slice(&value.to_le_bytes());
        }
        rows.push(row);
    }
    let mut row = [0; 32];
    row[..11].copy_from_slice(alias);
    row[11] = 32;
    row[14..18].copy_from_slice(&stamp);
    row[18..20].copy_from_slice(&stamp[2..4]);
    row[22..26].copy_from_slice(&stamp);
    row[26..28].copy_from_slice(&first.to_le_bytes());
    row[28..32].copy_from_slice(&u32::try_from(size)?.to_le_bytes());
    rows.push(row);
    Ok(rows)
}

fn link(disk: &mut [u8], cluster: u16, next: u16) -> Result<()> {
    for base in [FIRST, SECOND] {
        let i = base + usize::from(cluster) * 2;
        disk.get_mut(i..i + 2)
            .context("invalid SD allocation")?
            .copy_from_slice(&next.to_le_bytes());
    }
    Ok(())
}

fn allocate(disk: &mut [u8], clusters: &[u16], bytes: &[u8]) -> Result<()> {
    let mut content = bytes.chunks(CLUSTER);
    let mut ids = clusters.iter().copied().peekable();
    while let Some(id) = ids.next() {
        link(disk, id, ids.peek().copied().unwrap_or(u16::MAX))?;
        let pos = offset(id)?;
        let cluster = disk
            .get_mut(pos..pos + CLUSTER)
            .context("invalid SD cluster")?;
        cluster.fill(0);
        if let Some(piece) = content.next() {
            cluster
                .get_mut(..piece.len())
                .context("invalid file chunk")?
                .copy_from_slice(piece);
        }
    }
    Ok(())
}

impl Volume<'_> {
    pub(in crate::card) fn insert(
        &self,
        path: &str,
        bytes: &[u8],
        stamp: [u8; 4],
    ) -> Result<Vec<u8>> {
        let (folder, name) = self.parent(path)?;
        ensure!(
            name.is_ascii() && !name.starts_with('.'),
            "use a printable ASCII file name without a leading dot"
        );
        ensure!(
            !folder.names.contains(&name.to_ascii_uppercase()),
            "file or alias already exists on the card"
        );
        let alias = alias(folder, name)?;
        let slots = name.len().div_ceil(13) + 1;
        let start = folder
            .deleted
            .iter()
            .find(|run| run.len() >= slots)
            .map_or(folder.end, |run| run.start);
        let root = folder.clusters.is_empty();
        let extra = if root {
            ensure!(start + slots <= 512, "SD root directory full");
            0
        } else {
            ((start + slots) * 32)
                .div_ceil(CLUSTER)
                .saturating_sub(folder.clusters.len())
        };
        let count = bytes.len().div_ceil(CLUSTER) + extra;
        let free = self
            .fat
            .iter()
            .enumerate()
            .take(LIMIT)
            .skip(2)
            .filter(|(_, v)| **v == [0; 2])
            .take(count)
            .map(|(index, _)| u16::try_from(index))
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(free.len() == count, "insufficient space on virtual SD card");
        let (more, data) = free.split_at(extra);
        let mut rows = records(
            name,
            &alias,
            data.first().copied().unwrap_or(0),
            bytes.len(),
            stamp,
        )?;
        let mut disk = self.disk.to_vec();
        let mut directory = folder.clusters.clone();
        if let Some(&first) = more.first() {
            link(
                &mut disk,
                *directory.last().context("missing parent chain")?,
                first,
            )?;
            allocate(&mut disk, more, &[])?;
            directory.extend_from_slice(more);
        }
        allocate(&mut disk, data, bytes)?;
        // If the old end marker moved, keep stale records after it
        // invisible. A directory that exactly fills its chain needs no
        // extra cluster just for an end marker.
        let capacity = if root {
            512
        } else {
            directory.len() * CLUSTER / 32
        };
        if start == folder.end && start + rows.len() < capacity {
            rows.push([0; 32]);
        }
        for (index, row) in rows.iter().enumerate() {
            let byte = (start + index) * 32;
            let pos = if root {
                ROOT * SECTOR + byte
            } else {
                offset(
                    *directory
                        .get(byte / CLUSTER)
                        .context("folder extent missing")?,
                )? + byte % CLUSTER
            };
            disk.get_mut(pos..pos + 32)
                .context("directory entry outside card")?
                .copy_from_slice(row);
        }
        ensure!(
            Volume::open(&disk)?.read(path)? == bytes,
            "SD readback mismatch"
        );
        Ok(disk)
    }
}
