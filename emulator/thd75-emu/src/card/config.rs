// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Native Config Data exports and restores. V1.03 creates and reads the
//! FAT16 file, validates the header and programs the settings sectors.
//! A host import substitutes only the contents of a staged guest file.

mod backup;
mod preview;
pub use backup::{BackupSelection, BackupTrial, DrSelection, VirtualBackup};

use super::{CLUSTER, Card};
use crate::machine::{Cpu, num};
use crate::{DspMode, PanelKey as Key, Radio, View, devices, display, startup};
use anyhow::{Context, Result, ensure};

const EVENT: u64 = 0xc23e_5628;
// Dialog history used by the V1.03 message renderer at 0xC0040A78.
// 14 -> 15 means export complete, 17 -> 18 means restart after import.
const MESSAGE: u64 = 0xc23e_5453;
const FILE_LIST: u32 = 82;
const REPEATER_TITLE: u32 = 160;
const DATA: [&[u8; 11]; 2] = [b"SETTINGS   ", b"DATA       "];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Transfer {
    #[default]
    Idle,
    Config,
    RepeaterList,
}

pub(crate) fn restart_prompt(cpu: &Cpu<'_>) -> Result<bool> {
    Ok(num(cpu, EVENT, 1)? == 7 && num(cpu, MESSAGE, 1)? == 18 && num(cpu, MESSAGE + 2, 1)? == 17)
}

// The initial receiver transaction must finish before the firmware
// accepts the export. Otherwise the Saving dialog stays open indefinitely.
pub(crate) fn config_key(cpu: &Cpu<'_>, code: Option<&str>, key: Key) -> Result<Transfer> {
    // Menu 812 leaves the file list and opens a confirmation dialog.
    // Only the final confirmation consumes the tab-separated list.
    let confirm = matches!(key, Key::Enter | Key::Right);
    if confirm
        && num(cpu, EVENT, 1)? == 3
        && num(cpu, display::CURRENT_TITLE, 2)? == REPEATER_TITLE
        && num(cpu, 0xc23e_5914, 4)? == 0xc004_3095
    {
        return Ok(Transfer::RepeaterList);
    }
    if (matches!(code, Some("800" | "801" | "802" | "803"))
        && matches!(key, Key::Digit(0) | Key::Enter | Key::Right))
        || (confirm && num(cpu, EVENT, 1)? == FILE_LIST)
    {
        Ok(Transfer::Config)
    } else {
        Ok(Transfer::Idle)
    }
}

fn validate(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() == Radio::CONFIG_SIZE,
        "expected a {}-byte Config Data file",
        Radio::CONFIG_SIZE
    );
    // Native menu 800 writes a model, a version and a repeated model at
    // offsets 0, 8 and 16. The firmware checks further fields on import.
    ensure!(
        bytes.starts_with(b"TH-D75\xff\xffV1.03\xff\xff\xffTH-D75"),
        "expected a TH-D75 V1.03 Config Data header"
    );
    Ok(())
}

impl Card {
    fn stage(&mut self, bytes: &[u8]) -> Result<()> {
        let mut positions = Vec::new();
        let files = self.files(&DATA, *b"D75", Some(&mut positions))?;
        ensure!(
            files.len() == 1
                && files
                    .values()
                    .next()
                    .is_some_and(|v| v.len() == bytes.len())
                && positions.len() == bytes.len().div_ceil(CLUSTER),
            "unexpected restore template"
        );
        for (start, chunk) in positions.into_iter().zip(bytes.chunks(CLUSTER)) {
            self.disk
                .get_mut(start..start + chunk.len())
                .context("restore extent")?
                .copy_from_slice(chunk);
        }
        Ok(())
    }
}

const HEADER_SIZE: usize = 256;

// Only classify dialogs observed immediately after message 17 with no
// settings write. Unexpected transitions are errors in a matrix run.
#[derive(Debug)]
struct Declined {
    inputs: Vec<u8>,
    mcp: bool,
}

impl std::fmt::Display for Declined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = if self.mcp {
            "Please use MCP-D75."
        } else {
            "This file is invalid."
        };
        write!(f, "guest did not confirm Config Data import. {message}")?;
        if !self.inputs.is_empty() {
            write!(
                f,
                " Startup inputs matching this backup header {:?}",
                self.inputs
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for Declined {}

#[derive(Clone, Copy)]
enum Input<'a> {
    Backup(&'a [u8]),
    Keys([Option<u8>; 5]),
}

/// V1.03 accepted a Config Data backup and booted with its settings on a
/// disposable virtual radio.
///
/// Compare [`Self::identical`] separately because
/// a successful restore can still produce different bytes on re-export.
/// The report contains no channel labels or settings values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigReport {
    /// Number of bytes that differ in the 256-byte file header.
    pub header_changed: usize,
    /// Number of bytes that differ in the 320 KiB settings payload.
    pub payload_changed: usize,
    /// Occupied ordinary memory slots (000–999) after import and restart.
    pub memory_count: usize,
}

impl ConfigReport {
    /// Whether menu 800 reproduced every byte of the input backup.
    #[must_use]
    pub const fn identical(&self) -> bool {
        self.header_changed == 0 && self.payload_changed == 0
    }

    fn compare(source: &[u8], replay: &[u8]) -> Result<Self> {
        validate(source)?;
        validate(replay)?;
        let (source_header, source_settings) = source.split_at(HEADER_SIZE);
        let (header, settings) = replay.split_at(HEADER_SIZE);
        let changes = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(x, y)| x != y).count();
        // Same directory as the running guest at 0xC0C02000. Each regular
        // memory has a four-byte entry whose first byte is FF when empty.
        let memory_count = settings
            .get(0x2000..0x2000 + 4 * 1000)
            .context("missing memory directory")?
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|entry| entry[0] != 0xff)
            .count();
        Ok(Self {
            header_changed: changes(source_header, header),
            payload_changed: changes(source_settings, settings),
            memory_count,
        })
    }
}

impl Radio {
    /// Byte length of the V1.03 Config Data file produced by menu 800.
    /// A 256-byte header precedes 1,280 logical configuration pages.
    pub const CONFIG_SIZE: usize = HEADER_SIZE + 0x5_0000;

    fn require_config_home(&self) -> Result<()> {
        self.require_shortcuts()?;
        ensure!(
            self.dsp != DspMode::Timeout
                && display::navigation(&self.cpu)?.0 == View::Home
                && num(&self.cpu, devices::FS_STATE, 1)? == 2
                && !self.cpu.get_data().nor.is_pending(),
            "configuration transfer requires Home, DSP service and a mounted card"
        );
        Ok(())
    }

    /// Ask the firmware to export Config Data via menu 800 and return the
    /// new `.d75` bytes. The guest also commits tuning and keeps the backup
    /// on its SD card. Call [`Self::save_profile`] to persist the changes.
    ///
    /// ```no_run
    /// # fn example(source: &mut thd75_emu::Radio, destination: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// let backup = source.export_config()?;
    /// destination.import_config(&backup)?;
    /// destination.save_profile()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires Home, an unlocked keypad, DSP service and a mounted card.
    /// A failure can leave changed settings, a dialog or a partial file
    /// on the card.
    pub fn export_config(&mut self) -> Result<Vec<u8>> {
        self.require_config_home()?;
        let before = self
            .cpu
            .get_data()
            .devices
            .card
            .files(&DATA, *b"D75", None)?;
        self.select_menu("800")?;
        self.tap(Key::Digit(0))?;
        ensure!(
            num(&self.cpu, EVENT, 1)? == 7
                && num(&self.cpu, MESSAGE, 1)? == 15
                && num(&self.cpu, MESSAGE + 2, 1)? == 14,
            "firmware did not confirm Config Data export"
        );
        let mut after = self
            .cpu
            .get_data()
            .devices
            .card
            .files(&DATA, *b"D75", None)?;
        for (name, old) in before {
            ensure!(
                after.remove(&name).as_ref() == Some(&old),
                "export changed an existing backup"
            );
        }
        ensure!(after.len() == 1, "expected a single new Config Data export");
        let file = after
            .into_values()
            .next()
            .context("missing Config Data export")?;
        validate(&file)?;
        self.tap(Key::Ab)?;
        self.require_config_home()?;
        Ok(file)
    }

    /// Import trusted V1.03 Config Data bytes using menu 810 on a temporary
    /// card. Replace the running guest only after the firmware reports success
    /// and the imported settings boot with the original card. Any live edits
    /// and volatile state are lost on success. See [`Self::export_config`].
    ///
    /// # Errors
    ///
    /// Requires Home, an unlocked keypad, DSP service and a mounted card.
    /// A bad size, header, import or restart leaves the original guest
    /// and profile untouched. The header check cannot establish the source
    /// or integrity of the settings.
    pub fn import_config(&mut self, bytes: &[u8]) -> Result<()> {
        validate(bytes)?;
        self.require_config_home()?;
        self.restore(Input::Backup(bytes))
    }

    fn restore(&mut self, input: Input<'_>) -> Result<()> {
        let clock = self.clock()?;
        let signals = self.stations();
        let card = self.cpu.get_data().devices.card.disk.clone();
        let (restored, ()) = self.staged(input, Some(card), |guest| {
            guest.restore_clock(clock)?;
            guest.restore_signals(signals)
        })?;
        self.cpu = restored;
        Ok(())
    }

    /// Exercise menu 810, reboot, then export with menu 800 on a disposable
    /// guest with a fresh card. This never checkpoints the open profile or
    /// advances the original CPU. A successful check only demonstrates
    /// compatibility with the current emulation and firmware.
    ///
    /// ```no_run
    /// # fn example(radio: &mut thd75_emu::Radio, bytes: &[u8]) -> anyhow::Result<()> {
    /// let result = radio.check_config(bytes)?;
    /// println!("{} memories, identical = {}", result.memory_count, result.identical());
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires Home, an unlocked keypad and a mounted card with DSP
    /// service. Rejects malformed files, failed imports, startup failures and
    /// incomplete exports. The original guest stays in place on failure.
    pub fn check_config(&mut self, bytes: &[u8]) -> Result<ConfigReport> {
        validate(bytes)?;
        self.require_config_home()?;
        let (_, report) = self.staged(Input::Backup(bytes), None, |guest| {
            let replay = guest.export_config()?;
            ConfigReport::compare(bytes, &replay)
        })?;
        Ok(report)
    }

    // Always restore the original CPU and profile after the staged run,
    // even when validating the rebooted guest fails. Only restore
    // installs the returned CPU. No staging operation can save a profile.
    fn staged<T>(
        &mut self,
        input: Input<'_>,
        destination: Option<Vec<u8>>,
        after_boot: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(Cpu<'static>, T)> {
        let settings = self.cpu.get_data().nor.data.clone();
        let staging = startup::cold_start(&self.images, settings, None, self.dsp)?;
        let profile = self.profile.take();
        let original = std::mem::replace(&mut self.cpu, staging);
        let result = self
            .restore_staged(input, &original, destination)
            .and_then(|()| after_boot(self));
        self.profile = profile;
        let restored = std::mem::replace(&mut self.cpu, original);
        Ok((restored, result?))
    }

    fn restore_staged(
        &mut self,
        input: Input<'_>,
        original: &Cpu<'_>,
        destination: Option<Vec<u8>>,
    ) -> Result<()> {
        // Generate a genuine guest directory entry with its timestamp and
        // long filename. A bare 8.3 alias is invisible to the import menu.
        let mut template = self.export_config()?;
        // The preview edits this disposable guest's own menu 800 export.
        // Normal imports still substitute the entire caller-supplied backup.
        let (bytes, expected) = match input {
            Input::Backup(bytes) => (bytes, None),
            Input::Keys(keys) => {
                let slots = preview::assign(&mut template, keys)?;
                (template.as_slice(), Some(slots))
            }
        };
        let card = &mut self.cpu.get_data_mut().devices.card;
        card.stage(bytes)?;
        // Restart with independent filesystem caches and the original NOR.
        let previous = original.get_data();
        self.cpu = startup::cold_start(
            &self.images,
            previous.nor.data.clone(),
            Some(std::mem::take(&mut card.disk)),
            self.dsp,
        )?;
        devices::settle(&mut self.cpu)?;
        self.select_menu("810")?;
        self.tap(Key::Digit(0))?;
        ensure!(
            num(&self.cpu, EVENT, 1)? == FILE_LIST,
            "guest did not find the import file"
        );
        self.tap(Key::Enter)?;
        let dialog = num(&self.cpu, MESSAGE, 1)?;
        if num(&self.cpu, EVENT, 1)? == 7
            && matches!(dialog, 19 | 21)
            && num(&self.cpu, MESSAGE + 2, 1)? == 17
            && self.cpu.get_data().nor.bus_writes == 0
            && !self.cpu.get_data().nor.is_pending()
        {
            return Err(Declined {
                inputs: backup::matching_inputs(bytes),
                mcp: dialog == 21,
            }
            .into());
        }
        ensure!(
            restart_prompt(&self.cpu)?,
            "guest did not confirm Config Data import"
        );
        // Boot from the guest's committed sectors at the restart prompt.
        let nor = &mut self.cpu.get_data_mut().nor;
        ensure!(
            !nor.is_pending() && nor.bus_writes > 0,
            "missing settings commit"
        );
        self.cpu = startup::cold_start(
            &self.images,
            std::mem::take(&mut nor.data),
            destination,
            self.dsp,
        )?;
        let state = self.cpu.get_data_mut();
        state.nor.dirty = true;
        state.devices.card.dirty |= previous.devices.card.dirty;
        self.require_config_home()?;
        if let Some(slots) = expected {
            preview::verify(&self.cpu, slots)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MicKey;
    use std::{env, path::PathBuf};

    #[test]
    fn only_repeater_confirmation_gets_the_list_budget() -> Result<(), Box<dyn std::error::Error>> {
        use crate::{machine, nor};
        let mut cpu = machine::create(nor::Nor::new(&[], vec![0xff; nor::CAPACITY])?)?;
        cpu.mem_map(0xc23e_0000, 0x6000, unicorn_engine::Prot::ALL)?;
        machine::word(&mut cpu, display::CURRENT_TITLE, REPEATER_TITLE)?;
        machine::word(&mut cpu, EVENT, FILE_LIST)?;
        assert_eq!(config_key(&cpu, None, Key::Enter)?, Transfer::Config);
        machine::word(&mut cpu, EVENT, 3)?;
        assert_eq!(config_key(&cpu, None, Key::Enter)?, Transfer::Idle);
        machine::word(&mut cpu, 0xc23e_5914, 0xc004_3095)?;
        assert_eq!(config_key(&cpu, None, Key::Left)?, Transfer::Idle);
        for key in [Key::Right, Key::Enter] {
            assert_eq!(config_key(&cpu, None, key)?, Transfer::RepeaterList);
        }
        machine::word(&mut cpu, display::CURRENT_TITLE, REPEATER_TITLE - 1)?;
        assert_eq!(config_key(&cpu, None, Key::Enter)?, Transfer::Idle);
        Ok(())
    }

    #[test]
    fn count_header_payload_and_memory_changes_separately() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut source = vec![0xff; Radio::CONFIG_SIZE];
        source
            .first_chunk_mut::<22>()
            .context("short header")?
            .copy_from_slice(b"TH-D75\xff\xffV1.03\xff\xff\xffTH-D75");
        let identical = ConfigReport::compare(&source, &source)?;
        assert!(identical.identical());
        assert_eq!(identical.memory_count, 0);
        let mut replay = source.clone();
        for offset in [
            0xff,
            0x100,
            0x2100,
            0x2101,
            0x2100 + 4 * 999,
            0x2100 + 4 * 1000,
            Radio::CONFIG_SIZE - 1,
        ] {
            *replay.get_mut(offset).context("short configuration")? = 0;
        }
        let changed = ConfigReport::compare(&source, &replay)?;
        assert_eq!(changed.header_changed, 1);
        assert_eq!(changed.payload_changed, 6);
        assert_eq!(changed.memory_count, 2);
        assert!(!changed.identical());
        let _ = replay.pop();
        assert!(ConfigReport::compare(&source, &replay).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn disposable_check_preserves_live_radio() -> Result<(), Box<dyn std::error::Error>> {
        let mut radio = stock()?;
        radio.tune(145_500)?;
        radio.store_memory(12)?;
        let mut backup = radio.export_config()?;
        radio.tune(145_600)?;
        radio.store_memory(999)?;
        radio.set_clock_running(true);
        radio.advance(201)?;
        let before = radio.frame_digest()?;
        let time = radio.rtc_time()?;
        let activity = radio.telemetry();
        let storage = radio.cpu.get_data();
        let original = storage.nor.data.clone();
        let disk = storage.devices.card.disk.clone();
        let report = radio.check_config(&backup)?;
        assert!(report.identical(), "ordinary backup changed on round-trip");
        assert_eq!(report.memory_count, 1);
        // Check that successful import and byte-for-byte identity are
        // distinct results. Only the guest decides whether to import.
        *backup.get_mut(0xff).context("missing padding")? ^= 1;
        let adjusted = radio.check_config(&backup)?;
        assert_eq!(adjusted.header_changed, 1);
        assert_eq!(adjusted.payload_changed, 0);
        assert_eq!(adjusted.memory_count, 1);
        assert!(!adjusted.identical());
        *backup.get_mut(0xff).context("missing padding")? ^= 1;
        *backup.get_mut(0x81).context("missing header")? = 0xff;
        assert!(
            radio.check_config(&backup).is_err(),
            "guest accepted invalid header"
        );
        assert_eq!(radio.frame_digest()?, before);
        assert_eq!(radio.telemetry(), activity);
        assert_eq!(radio.rtc_time()?, time);
        assert_eq!(radio.frequency_hz()?, 145_600_000);
        let storage = radio.cpu.get_data();
        assert!(storage.nor.data == original, "check changed settings");
        assert!(storage.devices.card.disk == disk, "check changed SD");
        radio.recall_memory(999)?;
        Ok(())
    }

    #[test]
    fn reject_wrong_file_or_version() -> Result<(), Box<dyn std::error::Error>> {
        let mut file = vec![0xff; Radio::CONFIG_SIZE];
        assert!(validate(&file).is_err(), "accepted erased header");
        let magic = b"TH-D75\xff\xffV1.03\xff\xff\xffTH-D75";
        let prefix = file
            .first_chunk_mut::<22>()
            .context("short config header")?;
        prefix.copy_from_slice(magic);
        validate(&file)?;
        let _ = file.pop();
        assert!(validate(&file).is_err(), "accepted short config");
        assert!(validate(&[]).is_err(), "accepted empty config");
        Ok(())
    }

    fn stock() -> Result<Radio> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("stock extraction")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        Radio::open(&dir, boot.as_deref(), None, DspMode::Reply, None)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn firmware_exports_and_restores_on_a_second_radio() -> Result<(), Box<dyn std::error::Error>> {
        let mut first = stock()?;
        first.tune(145_500)?;
        first.store_memory(12)?;
        first.rename_memory(12, "Local")?;
        first.assign_capture(MicKey::Pf1)?;
        let backup = first.export_config()?;
        assert_eq!(backup.len(), Radio::CONFIG_SIZE);
        // Native file offsets include the 256-byte header. Channel 012
        // starts on the third page of six 40-byte channel records each.
        let hz = 145_500_000_u32.to_le_bytes();
        assert_eq!(backup.get(0x400..0x404), Some(hz.as_slice()));
        assert_eq!(backup.get(0x4300..0x4304), Some(hz.as_slice()));
        assert_eq!(backup.get(0x1_01c0..0x1_01c5), Some(b"Local".as_slice()));
        first.reload()?;
        assert_eq!(first.frequency_hz()?, 145_500_000);
        drop(first);

        let mut radio = stock()?;
        assert_eq!(radio.memory_name(12)?, None);
        radio.assign_capture(MicKey::Pf2)?;
        let _bmp = radio.capture(MicKey::Pf2)?;
        let disk = radio.cpu.get_data().devices.card.disk.clone();
        radio.set_clock_running(true);
        radio.advance(101)?;
        let time = radio.rtc_time()?;
        radio.import_config(&backup)?;
        assert_eq!(radio.rtc_time()?, time);
        assert_eq!(radio.frequency_hz()?, 145_500_000);
        assert!(radio.assigned(MicKey::Pf1)?);
        assert!(
            radio.cpu.get_data().devices.card.disk == disk,
            "import changed SD"
        );
        assert!(radio.cpu.get_data().nor.dirty);
        radio.reload()?;
        assert_eq!(radio.memory_name(12)?.as_deref(), Some("Local"));
        radio.recall_memory(12)?;
        assert_eq!(radio.frequency_hz()?, 145_500_000);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn raw_shortcuts_export_and_restore() -> Result<(), Box<dyn std::error::Error>> {
        let mut radio = stock()?;
        let mut first = radio.export_config()?;
        // Keep the model and version intact. An invalid header field at
        // 0x81 is rejected by the running guest after staging.
        *first.get_mut(0x81).context("missing header")? = 0xff;
        let original = radio.cpu.get_data().nor.data.clone();
        let disk = radio.cpu.get_data().devices.card.disk.clone();
        let previous = radio.frame_digest()?;
        let error = radio
            .import_config(&first)
            .err()
            .context("guest accepted invalid header")?;
        assert!(error.to_string().contains("guest did not confirm"));
        assert_eq!(radio.frame_digest()?, previous);
        assert!(
            radio.cpu.get_data().nor.data == original,
            "failed import changed NOR"
        );
        assert!(
            radio.cpu.get_data().devices.card.disk == disk,
            "failed import changed SD"
        );
        radio.tune(145_500)?;
        for key in [
            Key::Menu,
            Key::Digit(8),
            Key::Digit(0),
            Key::Digit(0),
            Key::Ab,
        ] {
            radio.tap(key)?;
        }
        assert_eq!(
            radio
                .cpu
                .get_data()
                .devices
                .card
                .files(&DATA, *b"D75", None)?
                .len(),
            2
        );
        for key in [
            Key::Menu,
            Key::Digit(8),
            Key::Digit(1),
            Key::Digit(0),
            Key::Enter,
        ] {
            radio.tap(key)?;
        }
        if !restart_prompt(&radio.cpu)? {
            return Err(anyhow::anyhow!("guest restore missing").into());
        }
        radio.tap(Key::Ab)?;
        Ok(radio.require_config_home()?)
    }
}
