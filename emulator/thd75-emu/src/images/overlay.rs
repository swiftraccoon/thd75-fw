// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Apply optional, fixed-size section replacements to a verified stock base.

use super::{
    ART, CHECK, CHECK_HASH, DATA, DSP, FIRMWARE, FONT, Images, MARKER, MARKER_HASH, load,
    read_exact_file,
};
use anyhow::{Context, Result, bail, ensure};
use std::{fs, path::Path};

impl Images {
    /// Test a local V1.03 patch with the same machine profile as [`Self::load`].
    ///
    /// Verify a stock updater or extraction and optional Boot Program first.
    /// The edits directory can contain a full extraction or only changed
    /// sections. Use the exact names from `thd75-extract`. Changes to the
    /// application version string are allowed. Reset vectors, boot metadata,
    /// section lengths and the modeled copy layout must stay intact.
    ///
    /// Supply trusted code only. Runtime checks still enforce the modeled
    /// guest behavior. Successful execution does not qualify an installation.
    /// The input files are read only.
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use thd75_emu::{Images, Radio};
    ///
    /// # fn main() -> anyhow::Result<()> {
    /// let images = Images::load_patched(Path::new("stock"), None, Path::new("edited"))?;
    /// assert!(images.is_patched());
    /// let radio = Radio::start(images)?;
    /// let _home = radio.screen()?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns stock validation and file errors. Rejects unknown `.bin`
    /// names, malformed sections, changed boot fields and overlays that
    /// leave every section identical to stock.
    pub fn load_patched(
        stock_directory: &Path,
        boot_program: Option<&Path>,
        patched_directory: &Path,
    ) -> Result<Self> {
        let mut images = Self::load(stock_directory, boot_program).context("stock V1.03 base")?;
        images.overlay(patched_directory)?;
        Ok(images)
    }

    fn overlay(&mut self, directory: &Path) -> Result<()> {
        let entries = fs::read_dir(directory)
            .with_context(|| format!("open patched sections {}", directory.display()))?;
        for entry in entries {
            let path = entry?.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("bin"))
            {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("invalid section name")?;
            ensure!(path.is_file(), "expected a regular file for {name}");
            let section = match name {
                FIRMWARE => &mut self.firmware,
                ART => &mut self.art,
                FONT => &mut self.font,
                DATA => &mut self.data,
                DSP => &mut self.dsp,
                MARKER => {
                    drop(load(&path, 32, MARKER_HASH)?);
                    continue;
                }
                CHECK => {
                    drop(load(&path, 2, CHECK_HASH)?);
                    continue;
                }
                _ => bail!("unknown patched section {name}"),
            };
            let bytes = read_exact_file(&path, section.len())?;
            if *section == bytes {
                continue;
            }
            if name == FIRMWARE {
                check_header(section, &bytes)?;
            }
            *section = bytes;
            self.patched = true;
        }
        ensure!(
            self.patched,
            "no modified V1.03 section in {}",
            directory.display()
        );
        self.sync_boot()
    }

    pub(super) fn sync_boot(&mut self) -> Result<()> {
        if let Some(boot) = &mut self.boot {
            // Stage 0 reads from a separate NOR image containing
            // the stock finalization overlays and erased copy tail.
            // Copy from the end of the finalization block onward.
            boot.installed
                .get_mut(0x80..self.firmware.len())
                .context("short NOR copy")?
                .copy_from_slice(self.firmware.get(0x80..).context("short application")?);
        }
        Ok(())
    }
}

fn check_header(stock: &[u8], candidate: &[u8]) -> Result<()> {
    for range in [0..0xa0, 0xc0..0x200] {
        ensure!(
            stock.get(range.clone()).context("short stock header")?
                == candidate.get(range).context("short patched header")?,
            "patched FIRMWARE must preserve the V1.03 header except the version at 0xA0..0xC0"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::{Boot, hex};
    use crate::{Key, Radio};
    use std::{
        env,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "thd75-sections-{}-{nonce}-{index}",
                std::process::id()
            ));
            #[cfg(unix)]
            let mut builder = fs::DirBuilder::new();
            #[cfg(not(unix))]
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let _ = builder.mode(0o700);
            }
            builder.create(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    // Small fake sections exercise replacement without running guest instructions.
    fn synthetic() -> Images {
        Images {
            firmware: vec![1; 0x201],
            art: vec![2; 5],
            font: vec![3; 6],
            data: vec![4; 7],
            dsp: vec![5; 8],
            boot: None,
            patched: false,
            boot_input: 0,
        }
    }

    #[test]
    fn boot_input_separates_profiles() -> Result<(), Box<dyn std::error::Error>> {
        let images = synthetic();
        assert_eq!(images.boot_input(), 0);
        assert_eq!(
            images.fingerprint(),
            synthetic().with_boot_input(0)?.fingerprint()
        );
        let alternate = synthetic().with_boot_input(15)?;
        assert_eq!(
            images.fingerprint(),
            <[u8; 32]>::from(sha2::Digest::finalize(alternate.section_hash())),
            "startup input changed the firmware content hash"
        );
        assert_eq!(alternate.boot_input(), 15);
        assert_ne!(images.fingerprint(), alternate.fingerprint());
        assert_ne!(
            alternate.fingerprint(),
            synthetic().with_boot_input(13)?.fingerprint()
        );
        assert!(
            synthetic().with_boot_input(16).is_err(),
            "accepted an invalid input"
        );
        Ok(())
    }

    #[test]
    fn rejects_empty_identical_unknown_and_malformed_sections()
    -> Result<(), Box<dyn std::error::Error>> {
        let edits = Directory::new()?;
        let mut images = synthetic();
        assert!(images.overlay(&edits.0).is_err());
        fs::write(edits.0.join(ART), &images.art)?;
        assert!(images.overlay(&edits.0).is_err());
        for (name, data) in [
            ("UNKNOWN.bin", &[0][..]),
            (CHECK, &[0; 2]),
            (MARKER, &[0; 32]),
            (FONT, &[0; 5]),
            (FONT, &[0; 7]),
        ] {
            let path = edits.0.join(name);
            fs::write(&path, data)?;
            assert!(images.overlay(&edits.0).is_err(), "accepted invalid {name}");
            fs::remove_file(path)?;
        }
        assert!(!images.is_patched());
        Ok(())
    }

    #[test]
    fn version_field_is_the_only_editable_part_of_the_header()
    -> Result<(), Box<dyn std::error::Error>> {
        let stock = synthetic().firmware;
        for offset in [
            0, 0x40, 0x62, 0x9f, 0xa0, 0xbf, 0xc0, 0xc8, 0xd0, 0x1ff, 0x200,
        ] {
            let mut edited = stock.clone();
            *edited.get_mut(offset).context("missing test byte")? = 9;
            assert_eq!(
                check_header(&stock, &edited).is_ok(),
                (0xa0..0xc0).contains(&offset) || offset >= 0x200,
                "unexpected validation result at {offset:#x}"
            );
        }
        Ok(())
    }

    #[test]
    fn patched_sections_update_both_boot_paths_and_profile_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        let edits = Directory::new()?;
        let mut images = synthetic();
        let mut installed = images.firmware.clone();
        installed.get_mut(0x40..0x60).context("marker")?.fill(7);
        installed.resize(0x202, 0xff);
        images.boot = Some(Boot {
            program: vec![6],
            installed,
        });
        assert_eq!(images.fingerprint(), synthetic().fingerprint());
        let mut firmware = images.firmware.clone();
        *firmware.get_mut(0xa6).context("version")? = 8;
        *firmware.last_mut().context("application")? = 9;
        fs::write(edits.0.join(FIRMWARE), &firmware)?;
        images.overlay(&edits.0)?;
        assert!(images.is_patched());
        assert_eq!(images.firmware, firmware);
        assert_ne!(images.fingerprint(), synthetic().fingerprint());
        let boot = images.boot.context("boot program")?;
        assert_eq!(boot.program, [6]);
        firmware.get_mut(0x40..0x60).context("marker")?.fill(7);
        firmware.push(0xff);
        assert_eq!(boot.installed, firmware);

        fs::remove_file(edits.0.join(FIRMWARE))?;
        for name in [ART, FONT, DATA, DSP] {
            let mut patched = synthetic();
            let len = match name {
                ART => patched.art.len(),
                FONT => patched.font.len(),
                DATA => patched.data.len(),
                _ => patched.dsp.len(),
            };
            let path = edits.0.join(name);
            fs::write(&path, vec![9; len])?;
            patched.overlay(&edits.0)?;
            assert!(patched.is_patched());
            assert_ne!(patched.fingerprint(), synthetic().fingerprint());
            fs::remove_file(path)?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn patched_label_reaches_the_guest_lcd() -> Result<(), Box<dyn std::error::Error>> {
        let stock = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let edits = Directory::new()?;
        let base = Images::load(&stock, boot.as_deref())?;
        assert!(!base.is_patched());
        assert_eq!(
            hex(&base.fingerprint()),
            "7eb51e9eaafc58a04a24cd4047c03eceaacc4e5e394b1eddb76ceb51e60f2ce2"
        );
        // Change only the beginning of menu 101's English label. Both paths
        // must render the modified text without changing menu navigation.
        let mut firmware = base.firmware;
        firmware
            .get_mut(0xb7c..0xb80)
            .context("menu 101 label")?
            .copy_from_slice(b"Test");
        fs::write(edits.0.join(FIRMWARE), firmware)?;
        assert!(Images::load(&edits.0, None).is_err());
        let patched = Images::load_patched(&stock, boot.as_deref(), &edits.0)?;
        assert!(patched.is_patched());
        let mut radio = Radio::start(patched)?;
        for key in [Key::Menu, Key::Enter, Key::Enter, Key::Down] {
            radio.press(key)?;
        }
        assert_eq!(radio.screen()?.code.as_deref(), Some("101"));
        assert_eq!(
            radio.frame_digest()?,
            "896868e602f189b29a5f49aa1f354e6c667fb58416ae379f927aadeb15609d34"
        );
        Ok(())
    }
}
