// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Verify the stock V1.03 machine profile before an optional local overlay.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{fmt, fs::File, io::Read, path::Path};

mod catalog;
mod overlay;
mod project;
pub use catalog::CatalogPatch;
pub use project::{Logo, Project};
mod updater;

const FIRMWARE: &str = "FIRMWARE_0x00200000.bin";
const ART: &str = "IMAGE_DATA_0x00600000.bin";
const FONT: &str = "FONT_DATA_0x01500000.bin";
const DATA: &str = "DATA_0160_0x01600000.bin";
const DSP: &str = "DATA_00E0_0x00E00000.bin";
const MARKER: &str = "FINAL_ZZZ_0x00200040.bin";
const CHECK: &str = "CHECKBYTES_0x00200062.bin";
const MARKER_HASH: &str = "b33f2e3222234d35c980bcce848e8d3e6186c8ae527c1798dfdcfa50d32ff0a6";
const CHECK_HASH: &str = "9389be4b37a33f97dd53c2357fb626209ff0d655c8ea90c936766abb5af7687e";

pub(crate) fn digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .map(|digit| {
            char::from(if digit < 10 {
                b'0' + digit
            } else {
                b'a' + digit - 10
            })
        })
        .collect()
}

fn read_exact_file(path: &Path, size: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(size);
    // Read one extra byte to distinguish an oversized file from an exact match.
    let count = File::open(path)
        .with_context(|| format!("open {}", path.display()))?
        .take(size as u64 + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        count == size,
        "{} must be exactly {size} bytes",
        path.display()
    );
    Ok(buf)
}

fn load(path: &Path, size: usize, hash: &str) -> Result<Vec<u8>> {
    let buf = read_exact_file(path, size)?;
    ensure!(
        digest(&buf) == hash,
        "unexpected SHA-256 for {}. Use unmodified stock files",
        path.display()
    );
    Ok(buf)
}

/// Validated, caller-supplied V1.03 sections. No updater or boot code is bundled.
pub struct Images {
    pub(crate) firmware: Vec<u8>,
    pub(crate) art: Vec<u8>,
    pub(crate) font: Vec<u8>,
    pub(crate) data: Vec<u8>,
    pub(crate) dsp: Vec<u8>,
    pub(crate) boot: Option<Boot>,
    patched: bool,
    boot_input: u8,
}

pub(crate) struct Boot {
    pub(crate) program: Vec<u8>,
    pub(crate) installed: Vec<u8>,
}

impl fmt::Debug for Images {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Images")
            .field("has_boot_program", &self.boot.is_some())
            .field("patched", &self.patched)
            .field("boot_input", &self.boot_input)
            .finish_non_exhaustive()
    }
}

impl Images {
    /// Whether one or more sections differ from the stock V1.03 files.
    #[must_use]
    pub const fn is_patched(&self) -> bool {
        self.patched
    }

    /// Four modeled GPIO bits sampled by the Boot Program. Zero is the
    /// default on both startup routes. See [`Self::with_boot_input`].
    #[must_use]
    pub const fn boot_input(&self) -> u8 {
        self.boot_input
    }

    /// Choose a synthetic startup input for a fresh virtual radio. The stock
    /// firmware selects a model-dependent menu set and factory settings.
    /// Input values have no verified correspondence with physical models.
    /// Use a separate profile directory for each nondefault value.
    ///
    /// # Errors
    ///
    /// Rejects values outside the four-bit GPIO field.
    pub fn with_boot_input(mut self, value: u8) -> Result<Self> {
        ensure!(value <= 15, "expected a four-bit boot input");
        self.boot_input = value;
        Ok(self)
    }

    /// Identify a virtual radio by firmware content and modeled boot input.
    ///
    /// This SHA-256 covers the fixed-size `FIRMWARE`, `IMAGE_DATA`, `FONT_DATA`,
    /// `DATA_0160` and `DATA_00E0` sections in that order. The boot route,
    /// storage location and simulated DSP mode do not change the identity.
    /// Nonzero boot inputs append one byte. Existing default profiles retain
    /// their original fingerprints.
    #[must_use]
    pub fn fingerprint(&self) -> [u8; 32] {
        let mut hash = self.section_hash();
        if self.boot_input != 0 {
            hash.update([self.boot_input]);
        }
        hash.finalize().into()
    }

    pub(crate) fn section_hash(&self) -> Sha256 {
        Sha256::new()
            .chain_update(&self.firmware)
            .chain_update(&self.art)
            .chain_update(&self.font)
            .chain_update(&self.data)
            .chain_update(&self.dsp)
    }

    pub(crate) fn vectors(&self) -> Result<&[u8]> {
        self.firmware
            .get(..64)
            .context("missing application vectors")
    }

    /// Use an extracted folder or the original `TH-D75_V103_e.exe`. Read
    /// the verified updater in memory without running it or creating files.
    /// Supply a separate V1.01.00 Boot Program to also
    /// execute stage 0. Without it, start at the application's reset vector.
    /// Both paths require `FIRMWARE`, `IMAGE_DATA`, `FONT_DATA`, `DATA_0160`
    /// and `DATA_00E0`. Stage 0 also requires `FINAL_ZZZ` and `CHECKBYTES`.
    ///
    /// # Errors
    ///
    /// Fails on a missing or unreadable file, a length or SHA-256 mismatch,
    /// or a reconstructed application that differs from the V1.03 profile.
    pub fn load(source: &Path, boot_program: Option<&Path>) -> Result<Self> {
        let mut packed = source
            .is_file()
            .then(|| updater::sections(source))
            .transpose()?;
        let mut read = |name: &str, size, hash: &str| -> Result<Vec<u8>> {
            if let Some(sections) = &mut packed {
                let data = sections
                    .remove(name)
                    .with_context(|| format!("missing {name}"))?;
                ensure!(
                    data.len() == size && digest(&data) == hash,
                    "invalid updater section {name}"
                );
                Ok(data)
            } else {
                load(&source.join(name), size, hash)
            }
        };
        let firmware = read(
            FIRMWARE,
            0x28_0000,
            "193963ca4b7a38392815686893858eec20292b629fe999f10b93a22a3a8e4001",
        )?;
        let boot = if let Some(path) = boot_program {
            let program = load(
                path,
                0x20000,
                "fbd6dc362abbaf683384b9748321ded49f35f31e57a6898f532e35011478cb54",
            )?;
            // Stage 0 copies a full 3 MiB starting at the application section.
            // Model the unobserved end of that range as erased flash.
            let mut installed = firmware.clone();
            installed.resize(0x30_0000, 0xff);
            installed
                .get_mut(0x40..0x60)
                .context("missing marker slot")?
                .copy_from_slice(&read(MARKER, 32, MARKER_HASH)?);
            installed
                .get_mut(0x62..0x64)
                .context("missing checkword slot")?
                .copy_from_slice(&read(CHECK, 2, CHECK_HASH)?);
            ensure!(
                digest(&installed)
                    == "00b816188b86a600d90deb60376eb64d80b09530681c4c312a5eda7c48c68df8",
                "installed application reconstruction failed"
            );
            Some(Boot { program, installed })
        } else {
            None
        };
        Ok(Self {
            firmware,
            boot,
            patched: false,
            boot_input: 0,
            art: read(
                ART,
                0x60000,
                "5de5cfe541d59c1611cc25a95c04ead6b61328775c2cdf82667647b6f04bfcd7",
            )?,
            font: read(
                FONT,
                0xc0000,
                "9c77c21333b8f69b4aa934734faaa56728bf0c6df4e226806e3cbeabd770e072",
            )?,
            data: read(
                DATA,
                0xa0_0000,
                "861082d1cfd24ac048b1c576d7421da06c8c6df55feaa48959d7fa7bc05928a9",
            )?,
            dsp: read(
                DSP,
                0x10_0000,
                "76bf0b6e68db12c8ffe63a94fc5171c201c596ac875f2df61443b55f6bd01549",
            )?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_uses_lowercase_and_leading_zeroes() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(hex(&[0, 1, 10, 15, 16, 255]), "00010a0f10ff");
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let expected = include_bytes!("../Cargo.toml");
        drop(load(&path, expected.len(), &digest(expected))?);
        Ok(())
    }

    #[test]
    fn refuses_short_long_and_wrong_images() -> Result<(), Box<dyn std::error::Error>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let expected = include_bytes!("../Cargo.toml");
        let hash = digest(expected);
        assert_eq!(load(&path, expected.len(), &hash)?, expected);
        assert!(load(&path, expected.len() - 1, &hash).is_err());
        assert!(load(&path, expected.len() + 1, &hash).is_err());
        assert!(load(&path, expected.len(), "bad").is_err());
        Ok(())
    }
}
