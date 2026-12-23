// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Reuse the repository's display manifests for in-memory previews. Pin
//! the resulting sections independently of the manifests and Python tools.

use super::{Images, digest};
use crate::{DspMode, Radio};
use anyhow::{Context, Result, bail, ensure};
use std::{path::Path, str::FromStr};
use toml_edit::{DocumentMut, Item};

/// Display-related patches available without an edited section directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogPatch {
    /// Replace White in menu 906 with the orange-on-black theme.
    Orange,
    /// Extend the front PF decoders. Does not change key assignments.
    ScreenCapture,
}

impl CatalogPatch {
    /// All supported in-memory previews.
    pub const ALL: [Self; 2] = [Self::Orange, Self::ScreenCapture];

    /// Name shared with the patch manifest and the command line.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Orange => "orange-on-black",
            Self::ScreenCapture => "pf-screen-capture",
        }
    }

    const fn manifest(self) -> &'static str {
        match self {
            Self::Orange => include_str!("../../../../src/thd75_fw/patches/orange-on-black.toml"),
            Self::ScreenCapture => {
                include_str!("../../../../src/thd75_fw/patches/pf-screen-capture.toml")
            }
        }
    }

    /// Load a verified stock V1.03 image and apply the selected patch in memory.
    /// For a side-by-side run see [`Radio::compare`].
    ///
    /// # Errors
    ///
    /// Propagates stock validation errors. Rejects mismatched source bytes,
    /// section sizes or resulting section hashes.
    pub fn load(self, stock: &Path, boot: Option<&Path>) -> Result<Images> {
        let mut images = Images::load(stock, boot)?;
        self.apply(&mut images)?;
        images.sync_boot()?;
        Ok(images)
    }

    // Projects apply the orange theme first. The only supported pair
    // has its own independently calculated, complete section hashes.
    pub(super) fn apply(self, images: &mut Images) -> Result<()> {
        let doc = self.manifest().parse::<DocumentMut>()?;
        ensure!(
            doc.get("name").and_then(Item::as_str) == Some(self.name()),
            "wrong preview manifest"
        );
        for change in doc
            .get("changes")
            .and_then(Item::as_array_of_tables)
            .context("missing changes")?
        {
            let section = match change.get("section").and_then(Item::as_str) {
                None | Some("FIRMWARE") => &mut images.firmware,
                Some("IMAGE_DATA") => &mut images.art,
                Some(other) => bail!("unsupported section {other}"),
            };
            let start = usize::try_from(
                change
                    .get("offset")
                    .and_then(Item::as_integer)
                    .context("missing offset")?,
            )?;
            replace(
                section,
                start,
                &bytes(change.get("expect"))?,
                &bytes(change.get("value"))?,
            )?;
        }
        // These hashes are of the complete sections after the reference
        // transformation, including the original boot header.
        let (firmware, art) = match self {
            Self::ScreenCapture if images.patched => (
                "aa22f390adc4b686fba582bee891eb5b6d774f886555412752af8d22d0c6534a",
                "3abd57734b74851c2fe0bd15f2ef6c99a3190ef056b5e3762194d0621aeece1b",
            ),
            Self::Orange => (
                "162ad5e5573855cefacf4c9b6b59bb2c5e1c67ace8a2db1bb5ea43be028d8bf4",
                "3abd57734b74851c2fe0bd15f2ef6c99a3190ef056b5e3762194d0621aeece1b",
            ),
            Self::ScreenCapture => (
                "933b9ce98d012d81ed5907dcce0bd40c45a1ca856dcf175561a926fe3327919e",
                "5de5cfe541d59c1611cc25a95c04ead6b61328775c2cdf82667647b6f04bfcd7",
            ),
        };
        ensure!(
            digest(&images.firmware) == firmware && digest(&images.art) == art,
            "unexpected preview digest for {}",
            self.name()
        );
        images.patched = true;
        Ok(())
    }

    /// Open a virtual radio with this preview. Profile identity includes
    /// the patched bytes, just as for an edited section directory.
    /// See [`Radio::compare`] for a temporary preview.
    ///
    /// # Errors
    ///
    /// Returns image, guest initialization and profile compatibility errors.
    pub fn open(
        self,
        stock: &Path,
        boot: Option<&Path>,
        dsp: DspMode,
        profile: Option<&Path>,
        input: u8,
    ) -> Result<Radio> {
        let images = self.load(stock, boot)?.with_boot_input(input)?;
        if let Some(path) = profile {
            Radio::open_profile(images, dsp, path)
        } else {
            Radio::with_dsp(images, dsp)
        }
    }
}

impl FromStr for CatalogPatch {
    type Err = anyhow::Error;

    fn from_str(name: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.name() == name)
            .context("expected orange-on-black or pf-screen-capture")
    }
}

pub(super) fn bytes(item: Option<&Item>) -> Result<Vec<u8>> {
    let value = item.context("missing byte field")?;
    if let Some(b) = value.as_integer() {
        return Ok(vec![u8::try_from(b)?]);
    }
    value
        .as_str()
        .context("missing byte sequence")?
        .split_ascii_whitespace()
        .map(|s| Ok(u8::from_str_radix(s, 16)?))
        .collect()
}

pub(super) fn replace(data: &mut [u8], start: usize, old: &[u8], new: &[u8]) -> Result<()> {
    ensure!(
        !old.is_empty() && old.len() == new.len(),
        "invalid preview length"
    );
    let slice = data
        .get_mut(start..)
        .and_then(|s| s.get_mut(..old.len()))
        .context("preview outside section")?;
    ensure!(slice == old, "incorrect source at {start:#x}");
    slice.copy_from_slice(new);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_writes() -> Result<(), Box<dyn std::error::Error>> {
        let mut buf = [1, 2];
        for (start, old, new) in [
            (2, &[1][..], &[2][..]),
            (0, &[0], &[2]),
            (0, &[1], &[2, 3]),
            (usize::MAX, &[1], &[0]),
        ] {
            assert!(
                replace(&mut buf, start, old, new).is_err(),
                "accepted invalid change at {start}"
            );
            assert_eq!(buf, [1, 2]);
        }
        replace(&mut buf, 1, &[2], &[3])?;
        assert_eq!(buf, [1, 3]);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn verify_both_routes() -> Result<(), Box<dyn std::error::Error>> {
        let source = std::env::var("THD75_SECTIONS")?;
        let boot = std::env::var_os("THD75_BOOT").map(std::path::PathBuf::from);
        for patch in CatalogPatch::ALL {
            let images = patch.load(Path::new(&source), boot.as_deref())?;
            assert!(images.is_patched(), "missing patch flag");
            if let Some(b) = &images.boot {
                assert_eq!(
                    b.installed.get(0x80..images.firmware.len()),
                    images.firmware.get(0x80..)
                );
            }
        }
        Ok(())
    }
}
