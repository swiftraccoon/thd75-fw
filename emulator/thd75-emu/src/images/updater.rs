// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Read the exact stock V1.03 Windows updater as data. The verified file
//! fixes the resource span and record order. See docs/FORMAT.md for the
//! independent Python tool's general resource and packed HEX parsers.

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, bail, ensure};

use super::{ART, CHECK, DATA, DSP, FIRMWARE, FONT, MARKER, load};

const UPDATER_HASH: &str = "a76f0c80525c942c983bd62494109e15270380a6b5964d6c2a6b4726331f60ad";
const RESOURCE: std::ops::Range<usize> = 128_006..43_267_621;
const ORDER: [&str; 7] = [FIRMWARE, ART, DSP, DATA, FONT, CHECK, MARKER];

fn digit(value: u8) -> Result<u8> {
    match value {
        b'0'..=b'9' => Ok(value - b'0'),
        b'A'..=b'F' => Ok(value - b'A' + 10),
        _ => bail!("invalid V1.03 record digit"),
    }
}

// Each line skips one marker. Pair parity restarts on every line, but
// metadata and all seven sections share a single rolling byte counter.
fn decode(pairs: &[u8], key: &mut u8, record: &mut Vec<u8>) -> Result<()> {
    record.clear();
    let (pairs, tail) = pairs.as_chunks::<2>();
    ensure!(tail.is_empty(), "incomplete byte in updater");
    for (i, &[hi, lo]) in pairs.iter().enumerate() {
        let encoded = digit(hi)? << 4 | digit(lo)?;
        let mask = if i.is_multiple_of(2) { 0xff } else { 0 };
        record.push((encoded ^ mask).wrapping_sub(*key));
        *key = key.wrapping_add(39);
    }
    Ok(())
}

fn append(section: &mut Vec<u8>, record: &[u8]) -> Result<bool> {
    match record {
        [0, 0, 0, 1, 0xff] => return Ok(true),
        // The two stock overlays use 7A for the initial base record.
        // Both the updater and every resulting section are hash-checked.
        [2, 0, 0, 4, hi, lo, _] => ensure!(
            usize::from(u16::from_be_bytes([*hi, *lo])) << 16 == section.len(),
            "unexpected V1.03 segment"
        ),
        [size, hi, lo, 0, bytes @ .., _] => {
            ensure!(
                usize::from(*size) == bytes.len()
                    && usize::from(u16::from_be_bytes([*hi, *lo])) == section.len() & 0xffff,
                "unexpected V1.03 data address or size"
            );
            section.extend_from_slice(bytes);
        }
        _ => bail!("unexpected V1.03 updater record"),
    }
    Ok(false)
}

pub(super) fn sections(path: &Path) -> Result<BTreeMap<&'static str, Vec<u8>>> {
    let file = load(path, 43_324_928, UPDATER_HASH)
        .context("expected the stock TH-D75_V103_e.exe or an extracted sections folder")?;
    let resource = file.get(RESOURCE).context("missing V1.03 resource")?;
    let mut sections = BTreeMap::new();
    let mut section = Vec::new();
    let mut record = Vec::with_capacity(32);
    let mut key = 39;
    for line in resource.split(|b| *b == b'\n') {
        let Some((&marker, pairs)) = line.strip_suffix(b"\r").unwrap_or(line).split_first() else {
            continue;
        };
        decode(pairs, &mut key, &mut record)?;
        if marker != b'$' && append(&mut section, &record)? {
            let &name = ORDER.get(sections.len()).context("unexpected section")?;
            drop(sections.insert(name, std::mem::take(&mut section)));
        }
    }
    ensure!(
        sections.len() == ORDER.len() && section.is_empty(),
        "incomplete V1.03 updater"
    );
    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Images;
    use std::path::PathBuf;

    #[test]
    fn rolling_key_and_contiguous_records() -> Result<(), Box<dyn std::error::Error>> {
        let mut key = 39;
        let mut record = Vec::new();
        decode(b"930D67E4E627BE", &mut key, &mut record)?;
        assert_eq!(record.get(2..).context("short metadata")?, b"#HV=0");
        decode(b"A4B324EAFA", &mut key, &mut record)?;
        assert_eq!(record, b"#TU=1");
        assert!(decode(b"F", &mut key, &mut record).is_err());
        let mut section = vec![];
        assert!(!append(&mut section, &[2, 0, 0, 4, 0, 0, 0xfa])?);
        assert!(!append(&mut section, &[1, 0, 0, 0, 42, 0xd5])?);
        assert!(append(&mut section, &[1, 0, 0, 0, 42, 0xd5]).is_err());
        assert!(append(&mut section, &[0, 0, 0, 1, 0xff])?);
        assert_eq!(section, [42]);
        Ok(())
    }

    #[test]
    #[ignore = "requires the V1.03 updater and extracted sections"]
    fn matches_extraction() -> Result<(), Box<dyn std::error::Error>> {
        let Some(exe) = std::env::var_os("THD75_UPDATER") else {
            eprintln!(
                "Skipping updater comparison. Set THD75_UPDATER to the stock V1.03 executable."
            );
            return Ok(());
        };
        let dir = PathBuf::from(std::env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
        let boot = std::env::var_os("THD75_BOOT").map(PathBuf::from);
        let packed = Images::load(Path::new(&exe), boot.as_deref())?;
        let extracted = Images::load(&dir, boot.as_deref())?;
        assert_eq!(packed.fingerprint(), extracted.fingerprint());
        assert_eq!(
            packed.boot.map(|s| s.installed),
            extracted.boot.map(|s| s.installed)
        );
        Ok(())
    }
}
