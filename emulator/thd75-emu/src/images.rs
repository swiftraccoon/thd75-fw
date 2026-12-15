// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Read only the exact stock images used by this machine profile.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{fmt, fs::File, io::Read, path::Path};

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

fn load(path: &Path, size: usize, hash: &str) -> Result<Vec<u8>> {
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
}

pub(crate) struct Boot {
    pub(crate) program: Vec<u8>,
    pub(crate) installed: Vec<u8>,
}

impl fmt::Debug for Images {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Images")
            .field("has_boot_program", &self.boot.is_some())
            .finish_non_exhaustive()
    }
}

impl Images {
    pub(crate) fn vectors(&self) -> Result<&[u8]> {
        self.firmware
            .get(..64)
            .context("missing application vectors")
    }

    /// Load extracted sections. Supply a separate V1.01.00 Boot Program to also
    /// execute stage 0. Without it, start at the application's reset vector.
    /// Both paths require `FIRMWARE`, `IMAGE_DATA`, `FONT_DATA`, `DATA_0160`
    /// and `DATA_00E0`. Stage 0 also requires `FINAL_ZZZ` and `CHECKBYTES`.
    ///
    /// # Errors
    ///
    /// Fails on a missing or unreadable file, a length or SHA-256 mismatch,
    /// or a reconstructed application that differs from the V1.03 profile.
    pub fn load(directory: &Path, boot_program: Option<&Path>) -> Result<Self> {
        let read = |name: &str, size, hash: &str| load(&directory.join(name), size, hash);
        let firmware = read(
            "FIRMWARE_0x00200000.bin",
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
                .copy_from_slice(&read(
                    "FINAL_ZZZ_0x00200040.bin",
                    32,
                    "b33f2e3222234d35c980bcce848e8d3e6186c8ae527c1798dfdcfa50d32ff0a6",
                )?);
            installed
                .get_mut(0x62..0x64)
                .context("missing checkword slot")?
                .copy_from_slice(&read(
                    "CHECKBYTES_0x00200062.bin",
                    2,
                    "9389be4b37a33f97dd53c2357fb626209ff0d655c8ea90c936766abb5af7687e",
                )?);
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
            art: read(
                "IMAGE_DATA_0x00600000.bin",
                0x60000,
                "5de5cfe541d59c1611cc25a95c04ead6b61328775c2cdf82667647b6f04bfcd7",
            )?,
            font: read(
                "FONT_DATA_0x01500000.bin",
                0xc0000,
                "9c77c21333b8f69b4aa934734faaa56728bf0c6df4e226806e3cbeabd770e072",
            )?,
            data: read(
                "DATA_0160_0x01600000.bin",
                0xa0_0000,
                "861082d1cfd24ac048b1c576d7421da06c8c6df55feaa48959d7fa7bc05928a9",
            )?,
            dsp: read(
                "DATA_00E0_0x00E00000.bin",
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
    fn digest_uses_lowercase_and_leading_zeroes() {
        assert_eq!(hex(&[0, 1, 10, 15, 16, 255]), "00010a0f10ff");
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn refuses_short_long_and_wrong_images() -> Result<()> {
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
