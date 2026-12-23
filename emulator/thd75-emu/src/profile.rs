// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A checkpoint contains the guest's two nonvolatile devices. Firmware, CPU
//! registers and live editor buffers are supplied by the next boot.

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

use crate::{DspMode, Images, Radio, card, nor, startup};

// V1 layout: magic and version, firmware fingerprint, content checksum,
// six NOR settings sectors and the SD bytes through the last nonzero byte.
// The file size determines the SD prefix length. The omitted tail is zero.
const MAGIC: &[u8; 8] = b"THD75PF\x01";
const HEADER: usize = MAGIC.len() + 32 + 32;
const SNAPSHOT: &str = "radio.profile";

struct Media {
    settings: Vec<u8>,
    disk: Vec<u8>,
}

pub(crate) struct Store {
    directory: PathBuf,
    firmware: [u8; 32],
    // The snapshot is replaced by rename. Lock a separate stable inode for
    // the entire session, including while generating factory settings.
    _lock: File,
}

fn checksum(firmware: &[u8; 32], settings: &[u8], disk: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(MAGIC)
        .chain_update(firmware)
        .chain_update(settings)
        .chain_update(disk)
        .finalize()
        .into()
}

/// Refuse directories, special files and symlinks, including dangling ones.
fn regular_file(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(info) => {
            ensure!(info.is_file(), "expected regular file {}", path.display());
            Ok(true)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn writable() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    let _ = options.mode(0o600);
    let _ = options.write(true);
    options
}

impl Store {
    fn open(directory: &Path, firmware: [u8; 32]) -> Result<Self> {
        ensure!(!directory.as_os_str().is_empty(), "empty profile path");
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        let _ = builder.mode(0o700);
        builder.recursive(true).create(directory)?;
        let directory = directory.canonicalize()?;
        let path = directory.join("radio.lock");
        let _ = regular_file(&path)?;
        let lock = writable().create(true).truncate(false).open(path)?;
        lock.try_lock()
            .context("cannot lock profile, close any other session using it")?;
        Ok(Self {
            directory,
            firmware,
            _lock: lock,
        })
    }

    fn load(&self) -> Result<Option<Media>> {
        let path = self.directory.join(SNAPSHOT);
        if !regular_file(&path)? {
            return Ok(None);
        }
        let mut file = File::open(path)?;
        let size = usize::try_from(file.metadata()?.len())?;
        let base = HEADER + nor::CAPACITY;
        ensure!(
            (base..=base + card::CAPACITY).contains(&size),
            "invalid profile length {size}"
        );
        let mut magic = [0; MAGIC.len()];
        let mut firmware = [0; 32];
        let mut expected = [0; 32];
        file.read_exact(&mut magic)?;
        ensure!(&magic == MAGIC, "unsupported profile format");
        file.read_exact(&mut firmware)?;
        ensure!(
            firmware == self.firmware,
            "profile belongs to a different firmware image or startup input"
        );
        file.read_exact(&mut expected)?;
        let mut settings = vec![0; nor::CAPACITY];
        file.read_exact(&mut settings)?;
        let mut disk = vec![0; card::CAPACITY];
        let prefix = disk
            .get_mut(..size - base)
            .context("oversized card in profile")?;
        file.read_exact(prefix)?;
        ensure!(file.read(&mut [0])? == 0, "profile grew while reading");
        ensure!(
            checksum(&firmware, &settings, prefix) == expected,
            "profile checksum mismatch"
        );
        Ok(Some(Media { settings, disk }))
    }

    fn commit(&self, settings: &[u8], disk: &[u8]) -> Result<()> {
        ensure!(
            settings.len() == nor::CAPACITY && disk.len() == card::CAPACITY,
            "invalid guest storage size"
        );
        let len = disk.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        let prefix = disk.get(..len).context("invalid SD prefix")?;
        let sum = checksum(&self.firmware, settings, prefix);
        let target = self.directory.join(SNAPSHOT);
        let _ = regular_file(&target)?;
        let temp = self
            .directory
            .join(format!("radio.{}.tmp", std::process::id()));
        let mut file = writable().create_new(true).open(&temp)?;
        let write = || -> Result<()> {
            for block in [MAGIC.as_slice(), &self.firmware, &sum, settings, prefix] {
                file.write_all(block)?;
            }
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &target)?;
            Ok(())
        };
        if let Err(error) = write() {
            drop(fs::remove_file(&temp));
            return Err(error);
        }
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

impl Radio {
    /// Open a virtual radio for the supplied firmware. A missing profile
    /// starts with factory settings and a new card. Reopening restores all
    /// committed settings sectors and the complete virtual card at Home.
    /// Use [`Self::power_cycle`] to commit both VFOs and the active band
    /// before closing. To keep a separate named channel, use
    /// [`Self::store_memory`] and later [`Self::recall_memory`].
    ///
    /// Each profile uses one directory. Keep it private and outside the
    /// checkout. Only one session can hold its lock. Changing the DSP mode
    /// or boot path is allowed. Changing any application section requires
    /// a different profile, as does changing the startup input. Call [`Self::save_profile`] after successful
    /// actions. Dropping a radio releases the lock without saving.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use thd75_emu::{DspMode, Images, Radio};
    ///
    /// # fn main() -> anyhow::Result<()> {
    /// let images = Images::load(Path::new("extracted"), None)?;
    /// let mut radio = Radio::open_profile(images, DspMode::Reply, Path::new("demo"))?;
    /// radio.tune(145_500)?;
    /// radio.store_memory(12)?;
    /// radio.save_profile()?;
    /// radio.reload()?;
    /// radio.recall_memory(12)?;
    /// assert_eq!(radio.frequency_hz()?, 145_500_000);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails on filesystem, locking, integrity, compatibility or guest boot
    /// errors. Never resets a damaged or incompatible snapshot to defaults.
    /// The directory and lock file can remain after a failed open.
    pub fn open_profile(images: Images, dsp: DspMode, directory: &Path) -> Result<Self> {
        let context = || format!("open profile {}", directory.display());
        let profile = Store::open(directory, images.fingerprint()).with_context(context)?;
        let existing = profile.load().with_context(context)?;
        let new = existing.is_none();
        let mut radio = match existing {
            Some(media) => {
                let cpu = startup::cold_start(&images, media.settings, Some(media.disk), dsp)?;
                Self {
                    images,
                    cpu,
                    dsp,
                    profile: None,
                }
            }
            None => Self::with_dsp(images, dsp)?,
        };
        radio.profile = Some(profile);
        radio.cpu.get_data_mut().nor.dirty |= new;
        radio.save_profile()?;
        Ok(radio)
    }

    /// Copy committed settings and all virtual SD files into a new
    /// profile directory. The running guest stays on its original profile
    /// or remains temporary. Changes made after the copy stay independent.
    /// Save tuning first with [`Self::power_cycle`] if needed. Unfinished
    /// edits, signals, snapshots and other volatile state are excluded.
    ///
    /// ```no_run
    /// # fn demo(radio: &thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.copy_profile(std::path::Path::new("experiment"))?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects an existing destination or pending NOR program. A failed
    /// filesystem operation can leave a directory, lock file or a complete
    /// copy if the final directory sync failed.
    pub fn copy_profile(&self, directory: &Path) -> Result<()> {
        let state = self.cpu.get_data();
        ensure!(!state.nor.is_pending(), "pending NOR operation");
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        let _ = builder.mode(0o700);
        let parent = directory
            .parent()
            .context("choose a new profile directory")?;
        builder.recursive(true).create(parent)?;
        // Reserve the final component exclusively. A second instance
        // might also be trying to create this name.
        builder
            .recursive(false)
            .create(directory)
            .with_context(|| {
                format!(
                    "choose a new profile name or folder, could not create {}",
                    directory.display()
                )
            })?;
        let profile = Store::open(directory, self.images.fingerprint())?;
        ensure!(
            !regular_file(&directory.join(SNAPSHOT))?,
            "profile already exists"
        );
        profile.commit(&state.nor.data, &state.devices.card.disk)
    }

    /// Save committed NOR settings and virtual SD contents together. Open
    /// editors and volatile CPU state are excluded. This is a no-op for an
    /// unprofiled session or when the guest has made no storage changes.
    /// See the example in [`Self::open_profile`].
    ///
    /// # Errors
    ///
    /// Rejects a pending NOR transaction. A write failure before rename keeps
    /// the prior snapshot intact. If directory synchronization fails after
    /// rename, the new snapshot is visible but may not survive a power loss.
    /// In either case, the in-memory changes remain available for retry.
    pub fn save_profile(&mut self) -> Result<()> {
        let Some(profile) = &self.profile else {
            return Ok(());
        };
        let state = self.cpu.get_data_mut();
        let card = &mut state.devices.card;
        ensure!(!state.nor.is_pending(), "pending NOR operation");
        if state.nor.dirty || card.dirty {
            profile
                .commit(&state.nor.data, &card.disk)
                .with_context(|| format!("save profile {}", profile.directory.display()))?;
            state.nor.dirty = false;
            card.dirty = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Key, MicKey, View};
    use std::{
        env,
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new() -> Result<Self> {
            let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let serial = NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "thd75-profile-{}-{nonce}-{serial}",
                std::process::id()
            ));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }

        fn open(&self, dsp: DspMode) -> Result<Radio> {
            let dir =
                PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
            let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
            Radio::open(&dir, boot.as_deref(), None, dsp, Some(&self.0))
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn round_trip_reserves_one_writer_and_checks_firmware() -> Result<(), Box<dyn std::error::Error>>
    {
        let sandbox = Sandbox::new()?;
        let path = sandbox.0.join("named");
        let store = Store::open(&path, [2; 32])?;
        assert!(store.load()?.is_none());
        assert!(Store::open(&path, [2; 32]).is_err());
        let settings = vec![0xab; nor::CAPACITY];
        let mut disk = vec![0; card::CAPACITY];
        *disk.get_mut(1024).context("test sector")? = 1;
        store.commit(&settings, &disk)?;
        assert_eq!(
            path.join(SNAPSHOT).metadata()?.len(),
            (HEADER + nor::CAPACITY + 1025) as u64
        );
        drop(store);
        assert!(Store::open(&path, [3; 32])?.load().is_err());
        let store = Store::open(&path, [2; 32])?;
        let loaded = store.load()?.context("saved profile")?;
        assert!(loaded.settings == settings, "settings round trip");
        assert!(loaded.disk == disk, "SD round trip");
        // Overwriting the same path must retain the final card sector too.
        *disk.last_mut().context("end of card")? = 49;
        store.commit(&settings, &disk)?;
        assert!(
            store.load()?.context("updated profile")?.disk == disk,
            "final SD sector"
        );
        Ok(())
    }

    #[test]
    fn invalid_snapshot_is_never_reset_to_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let sandbox = Sandbox::new()?;
        let store = Store::open(&sandbox.0, [0; 32])?;
        let path = sandbox.0.join(SNAPSHOT);
        let settings = vec![0; nor::CAPACITY];
        let mut disk = vec![0; card::CAPACITY];
        *disk.first_mut().context("first byte")? = 1;
        store.commit(&settings, &disk)?;
        let snapshot = fs::read(&path)?;
        for index in [0, MAGIC.len(), HEADER - 1, HEADER, HEADER + nor::CAPACITY] {
            let mut bytes = snapshot.clone();
            *bytes.get_mut(index).context("test byte")? ^= 1;
            fs::write(&path, &bytes)?;
            assert!(store.load().is_err());
            assert!(fs::read(&path)? == bytes, "damaged profile was modified");
        }
        for length in [
            0,
            HEADER,
            HEADER + nor::CAPACITY,
            HEADER + nor::CAPACITY + card::CAPACITY + 1,
        ] {
            File::create(&path)?.set_len(length as u64)?;
            assert!(store.load().is_err());
        }
        Ok(())
    }

    #[test]
    fn failed_checkpoint_preserves_the_last_complete_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        let sandbox = Sandbox::new()?;
        let store = Store::open(&sandbox.0, [0; 32])?;
        let settings = vec![0; nor::CAPACITY];
        let disk = vec![0; card::CAPACITY];
        store.commit(&settings, &disk)?;
        let blocked = sandbox.0.join(format!("radio.{}.tmp", std::process::id()));
        fs::write(&blocked, b"other data")?;
        let replacement = vec![1; nor::CAPACITY];
        assert!(store.commit(&replacement, &disk).is_err());
        assert_eq!(fs::read(&blocked)?, b"other data");
        assert!(
            store.load()?.context("old profile")?.settings == settings,
            "old settings retained"
        );
        fs::remove_file(&blocked)?;
        store.commit(&replacement, &disk)?;
        assert!(
            store.load()?.context("new profile")?.settings == replacement,
            "new settings persisted"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn avoids_following_profile_symlinks() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;
        let sandbox = Sandbox::new()?;
        let target = sandbox.0.join("absent");
        let lock = sandbox.0.join("radio.lock");
        symlink(&target, &lock)?;
        assert!(Store::open(&sandbox.0, [0; 32]).is_err());
        fs::remove_file(&lock)?;
        let store = Store::open(&sandbox.0, [0; 32])?;
        symlink(&target, sandbox.0.join(SNAPSHOT))?;
        assert!(store.load().is_err());
        assert!(
            store
                .commit(&vec![0; nor::CAPACITY], &vec![0; card::CAPACITY])
                .is_err()
        );
        assert!(!target.exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn stock_copy_keeps_storage_and_leaves_the_original_independent()
    -> Result<(), Box<dyn std::error::Error>> {
        let sandbox = Sandbox::new()?;
        let sections = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let open = |path| Radio::open(&sections, boot.as_deref(), None, DspMode::Reply, path);
        let mut temporary = open(None)?;
        temporary.tune(145_500)?;
        temporary.store_memory(12)?;
        temporary.assign_capture(MicKey::Pf1)?;
        let _bmp = temporary.capture(MicKey::Pf1)?;
        let saved = temporary.snapshot()?;
        let path = sandbox.0.join("radios").join("copy");
        temporary.copy_profile(&path)?;
        assert!(saved.is_current(&temporary));
        assert!(temporary.profile.is_none());
        let first = fs::read(path.join(SNAPSHOT))?;
        let mut copy = open(Some(&path))?;
        assert_eq!(copy.same_storage(&temporary), (true, true));
        temporary.clear_memory(12)?;
        assert!(temporary.copy_profile(&path).is_err());
        assert!(
            fs::read(path.join(SNAPSHOT))? == first,
            "replaced existing radio"
        );
        assert!(temporary.memory_name(12)?.is_none());
        copy.recall_memory(12)?;
        assert_eq!(copy.frequency_hz()?, 145_500_000);
        assert_eq!(copy.cpu.get_data().devices.card.captures()?.len(), 1);
        copy.copy_profile(&sandbox.0.join("another"))?;
        assert!(copy.profile.is_some());
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn stock_settings_and_sd_survive_a_new_guest() -> Result<(), Box<dyn std::error::Error>> {
        let sandbox = Sandbox::new()?;
        let mut first = sandbox.open(DspMode::Reply)?;
        let path = sandbox.0.join(SNAPSHOT);
        assert_eq!(first.screen()?.state, View::Home);
        assert!(!first.fm_mode()?);
        let factory = fs::read(&path)?;
        first.press(Key::Menu)?;
        first.save_profile()?;
        first.press(Key::Menu)?;
        assert!(fs::read(&path)? == factory, "unchanged while browsing");
        first.assign_capture(MicKey::Pf1)?;
        first.save_profile()?;
        assert!(fs::read(&path)? != factory, "PF change persisted");
        let bmp = first.capture(MicKey::Pf1)?;
        assert!(first.cpu.get_data().devices.card.dirty);
        first.save_profile()?;
        first.set_fm_mode(true)?;
        // A restart is also a checkpoint.
        first.reload()?;
        assert!(!first.cpu.get_data().nor.dirty);
        assert!(first.fm_mode()?);
        let state = first.cpu.get_data();
        let settings = state.nor.data.clone();
        let disk = state.devices.card.disk.clone();
        drop(first);
        let mut next = sandbox.open(DspMode::Timeout)?;
        assert_eq!(next.screen()?.state, View::Home);
        assert!(next.fm_mode()?);
        assert!(next.assigned(MicKey::Pf1)?);
        let state = next.cpu.get_data();
        assert!(state.nor.data == settings, "settings retained at startup");
        assert!(state.devices.card.disk == disk, "SD retained at startup");
        assert!(
            state
                .devices
                .card
                .captures()?
                .values()
                .any(|data| **data == bmp)
        );
        next.set_fm_mode(false)?;
        next.save_profile()?;
        next.remount()?;
        let _new = next.capture(MicKey::Pf1)?;
        next.save_profile()?;
        drop(next);
        let last = sandbox.open(DspMode::Reply)?;
        assert!(!last.fm_mode()?);
        assert_eq!(last.cpu.get_data().devices.card.captures()?.len(), 2);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn stock_power_cycle_persists_both_receivers() -> Result<(), Box<dyn std::error::Error>> {
        let sandbox = Sandbox::new()?;
        let mut first = sandbox.open(DspMode::Reply)?;
        first.tune(145_500)?;
        first.reload()?;
        assert_eq!(first.frequency_hz()?, 144_000_000);
        first.tune(145_500)?;
        first.tap(crate::PanelKey::Ab)?;
        first.tune(433_500)?;
        first.set_clock_running(true);
        first.advance(200)?;
        first.power_cycle()?;
        assert_eq!(first.rtc_time()?, "2026-12-14 13:22:01");
        first.advance(91)?;
        assert_eq!(first.rtc_time()?, "2026-12-14 13:22:02");
        assert_eq!(first.cpu.get_data().nor.bus_writes, 145);
        assert_eq!(first.active_band()?, 'B');
        assert_eq!(first.frequency_hz()?, 433_500_000);
        drop(first);

        let mut next = sandbox.open(DspMode::Reply)?;
        assert_eq!(next.active_band()?, 'B');
        assert_eq!(next.frequency_hz()?, 433_500_000);
        next.tap(crate::PanelKey::Ab)?;
        assert_eq!(next.frequency_hz()?, 145_500_000);
        next.store_memory(12)?;
        next.recall_memory(12)?;
        next.power_cycle()?;
        assert_eq!(next.active_band()?, 'A');
        assert_eq!(next.memory_channel()?, Some(12));
        assert_eq!(next.frequency_hz()?, 145_500_000);
        next.tap(crate::PanelKey::Ab)?;
        next.tune(99_500)?;
        next.power_cycle()?;
        assert_eq!(next.frequency_hz()?, 99_500_000);
        drop(next);

        // At Home the WFM receiver still has a guest timer outstanding.
        // Confirm a new session can finish tuning and accept another key.
        let mut broadcast = sandbox.open(DspMode::Reply)?;
        assert_eq!(broadcast.active_band()?, 'B');
        assert_eq!(broadcast.frequency_hz()?, 99_500_000);
        broadcast.tap(crate::PanelKey::Up)?;
        assert_eq!(broadcast.frequency_hz()?, 99_600_000);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn stock_memory_survives_profile_reopen() -> Result<(), Box<dyn std::error::Error>> {
        let sandbox = Sandbox::new()?;
        let mut first = sandbox.open(DspMode::Reply)?;
        assert!(first.recall_memory(12).is_err());
        first.tune(145_500)?;
        first.advance(230)?;
        assert_eq!(first.frequency_hz()?, 145_500_000);
        // In V1.03, tuning alone does not commit a memory. The front-panel
        // F, MR, 0, 1, 2, Enter sequence commits both pages immediately.
        assert_eq!(first.cpu.get_data().nor.bus_writes, 0);
        first.store_memory(12)?;
        first.save_profile()?;
        assert_eq!(first.cpu.get_data().nor.bus_writes, 290);
        first.advance(230)?;
        assert_eq!(first.cpu.get_data().nor.bus_writes, 290);
        drop(first);
        let mut next = sandbox.open(DspMode::Reply)?;
        assert_eq!(next.screen()?.state, View::Home);
        assert_eq!(next.frequency_hz()?, 144_000_000);
        assert_eq!(next.memory_channel()?, None);
        next.recall_memory(12)?;
        assert_eq!(next.frequency_hz()?, 145_500_000);
        assert_eq!(next.memory_channel()?, Some(12));
        assert_eq!(
            next.frame_digest()?,
            "d4b9fdf7a96ad375a298821099f09e97357d53dc6d28fe2be18bc858b6ad9598"
        );
        assert_eq!(next.cpu.get_data().nor.bus_writes, 0);
        Ok(())
    }

    /// Leave one free page in the active menu sector by filling the other
    /// unused records with retired copies. Boot the guest to rescan it.
    /// This avoids driving hundreds of menu edits in every local test.
    fn near_rotation(radio: &mut Radio) -> Result<usize> {
        let nor = &mut radio.cpu.get_data_mut().nor;
        let (sectors, _) = nor.data.as_chunks_mut::<{ nor::SECTOR_BYTES }>();
        let (index, sector) = sectors
            .iter_mut()
            .enumerate()
            .find(|(_, sector)| sector.starts_with(&[0x80, 0x3f]))
            .context("active V1.03 settings directory")?;
        let (directory, pages) = sector.split_at_mut(0x400);
        let (records, _) = directory.as_chunks_mut::<2>();
        let (pages, _) = pages.as_chunks_mut::<256>();
        let source = records
            .iter()
            .skip(4)
            .position(|entry| *entry == [0x3f, 0x10])
            .context("active menu page")?;
        let template = *pages.get(source).context("missing settings page")?;
        for (entry, page) in records.iter_mut().skip(4).zip(pages).take(507) {
            if *entry == [0xff, 0xff] {
                *entry = [0x1f, 0x10];
                *page = template;
            }
        }
        nor.dirty = true;
        radio.reload()?;
        Ok(index)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn stock_rotation_retains_fm_and_mic_changes() -> Result<(), Box<dyn std::error::Error>> {
        let sandbox = Sandbox::new()?;
        for mic in [false, true] {
            let mut radio = sandbox.open(DspMode::Timeout)?;
            let old = near_rotation(&mut radio)?;
            if mic {
                radio.assign_capture(MicKey::Pf1)?;
            } else {
                radio.set_fm_mode(true)?;
            }
            let state = radio.cpu.get_data();
            assert_eq!(state.nor.bus_writes, 31_399);
            assert_eq!(state.nor.transactions, 463);
            let sector = state
                .nor
                .data
                .as_chunks::<{ nor::SECTOR_BYTES }>()
                .0
                .get(old)
                .context("old sector")?;
            assert!(sector.iter().all(|&b| b == 0xff), "old sector erased");
            radio.save_profile()?;
        }
        let restored = sandbox.open(DspMode::Reply)?;
        assert_eq!(restored.cpu.get_data().nor.bus_writes, 0);
        assert!(restored.fm_mode()?);
        assert!(restored.assigned(MicKey::Pf1)?);
        Ok(())
    }
}
