// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Inspect a stopped guest, save an execution point and retry local edits.
//! Snapshot memory never leaves this process or crosses the CPU thread.

use std::{fmt, path::Path, rc::Rc};

use anyhow::{Context as _, Result, ensure};
use unicorn_engine::{Context, Prot, RegisterARM};

use crate::machine::{self, State};
use crate::{Images, Radio, startup};

/// Guest state at a command boundary. Addresses are ARM virtual addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestState {
    /// Program counter at the scheduler stop.
    pub pc: u32,
    /// Stack pointer in the current processor mode.
    pub sp: u32,
    /// Current program status register.
    pub cpsr: u32,
    /// Scheduler task identifier.
    pub task: u32,
    /// Current V1.03 front panel event byte.
    pub event: u8,
    /// Number of completed halfword or page programs in settings NOR since boot.
    pub transactions: usize,
}

/// An in-memory execution point from [`Radio::snapshot`]. Includes RAM,
/// registers, peripherals, settings and the SD card. The same running
/// instance can [rewind](Radio::rewind) more than once until its next reset.
pub struct Snapshot {
    context: Context,
    memory: Vec<(u64, Vec<u8>)>,
    state: State,
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("ticks", &self.state.devices.ticks)
            .finish_non_exhaustive()
    }
}

// Do not copy a callback error or an in-progress IRQ. The state holds all
// host-side queues and counters, including hash state for both UARTs.
fn copy_state(state: &State) -> Result<State> {
    ensure!(
        state.fault.is_none() && state.devices.delivery.is_none() && !state.nor.is_pending(),
        "guest is not at a completed command"
    );
    Ok(State {
        nor: state.nor.clone(),
        boot: state.boot.clone(),
        devices: state.devices.clone(),
        display: state.display.clone(),
        output: state.output.clone(),
        dsp: state.dsp.clone(),
        resets: state.resets.clone(),
        delays: state.delays,
        remaining_bytes: 0,
        generation: Rc::clone(&state.generation),
        fault: None,
    })
}

impl Snapshot {
    /// Whether this point can still be restored on the given radio. A
    /// power cycle, implicit reset or edited firmware invalidates it.
    #[must_use]
    pub fn is_current(&self, radio: &Radio) -> bool {
        Rc::ptr_eq(&radio.cpu.get_data().generation, &self.state.generation)
    }
}

impl Radio {
    /// Run a separate cold boot using these images, factory settings and
    /// modeled DSP replies. Return the first LCD flush as top-down RGB8
    /// and its SHA-256 digest before the firmware switches to Home.
    ///
    /// # Errors
    /// Returns boot or display errors. The running guest is untouched.
    pub fn startup_frame(&self) -> Result<(Vec<u8>, String)> {
        let rgb = startup::startup_picture(&self.images)?;
        let hash = crate::images::digest(&rgb);
        Ok((rgb, hash))
    }

    /// Identify the five loaded firmware sections across startup inputs.
    /// Matches the hexadecimal [fingerprint](Images::fingerprint) at input zero.
    #[must_use]
    pub fn image_identity(&self) -> String {
        use sha2::Digest as _;
        crate::images::hex(&self.images.section_hash().finalize())
    }

    /// Inspect the CPU, current task, keypad event and settings activity
    /// without executing code or changing any guest registers.
    ///
    /// # Errors
    ///
    /// Fails if registers or scheduler state cannot be read.
    pub fn guest_state(&self) -> Result<GuestState> {
        let cpu = &self.cpu;
        Ok(GuestState {
            pc: cpu.reg_read(RegisterARM::PC)?.try_into()?,
            sp: cpu.reg_read(RegisterARM::SP)?.try_into()?,
            cpsr: cpu.reg_read(RegisterARM::CPSR)?.try_into()?,
            task: machine::current(cpu)?,
            event: machine::num(cpu, 0xc23e_5628, 1)?.try_into()?,
            transactions: cpu.get_data().nor.transactions,
        })
    }

    /// Save one execution point, including unfinished menu edits. Each
    /// snapshot costs about 100 MiB. Keep it on the emulator thread.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// let saved = radio.snapshot()?;
    /// let state = radio.guest_state()?;
    /// radio.advance(200)?;
    /// radio.rewind(&saved)?;
    /// assert_eq!(radio.guest_state()?, state);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires a temporary guest at a command boundary. Saved profiles
    /// are excluded to prevent an implicit rollback of persistent files.
    pub fn snapshot(&self) -> Result<Snapshot> {
        ensure!(
            self.profile.is_none(),
            "use a temporary radio for execution snapshots"
        );
        self.checkpoint()
    }

    // An internal transaction can roll back its own changes before it
    // releases control or checkpoints storage. Never expose it to callers.
    pub(crate) fn checkpoint(&self) -> Result<Snapshot> {
        let state = copy_state(self.cpu.get_data())?;
        let context = self.cpu.context_init()?;
        let mut memory = Vec::new();
        for region in self.cpu.mem_regions()? {
            // Nor owns the MMIO window at 0x60000000. A bulk read here
            // would execute bus callbacks. All other writable pages have
            // backing RAM, including the register file and high vectors.
            if i64::from(region.perms) & i64::from(Prot::WRITE.0) == 0
                || region.begin == 0x6000_0000
            {
                continue;
            }
            let length = usize::try_from(region.end - region.begin + 1)?;
            memory.push((
                region.begin,
                self.cpu.mem_read_as_vec(region.begin, length)?,
            ));
        }
        Ok(Snapshot {
            context,
            memory,
            state,
        })
    }

    /// Restore a [snapshot](Self::snapshot) on its original guest. Files
    /// exported to the host after the snapshot remain on disk.
    ///
    /// # Errors
    ///
    /// A different engine, reset or firmware change invalidates the
    /// snapshot. A Unicorn error during restore requires a fresh session.
    pub fn rewind(&mut self, snapshot: &Snapshot) -> Result<()> {
        ensure!(
            snapshot.is_current(self),
            "snapshot belongs to another guest or an earlier boot"
        );
        let state = copy_state(&snapshot.state)?;
        for (address, bytes) in &snapshot.memory {
            self.cpu.mem_write(*address, bytes)?;
        }
        self.cpu.context_restore(&snapshot.context)?;
        self.cpu.ctl_flush_tlb()?;
        *self.cpu.get_data_mut() = state;
        Ok(())
    }

    /// Reread trusted replacement sections on a temporary radio.
    /// English menu-label edits apply live. Open screens redraw on their
    /// next guest update. Other edits start a fresh CPU at Home with the
    /// current committed settings and SD contents. Returns true for a
    /// restart. A successful change invalidates any execution snapshot.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// use std::path::Path;
    /// let restarted = radio.refresh_edits(Path::new("stock"), None, Path::new("edits"))?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires compatible images and the original boot route. Image
    /// validation or a failed restart leaves the current guest intact.
    pub fn refresh_edits(
        &mut self,
        stock: &Path,
        boot: Option<&Path>,
        edits: &Path,
    ) -> Result<bool> {
        ensure!(
            self.profile.is_none(),
            "reload edited sections on a temporary radio"
        );
        ensure!(
            self.images.boot.is_some() == boot.is_some(),
            "boot route changed"
        );
        let next =
            Images::load_patched(stock, boot, edits)?.with_boot_input(self.images.boot_input())?;
        ensure!(
            next.fingerprint() != self.images.fingerprint(),
            "edited sections have not changed"
        );
        if let Some(labels) = labels_only(&self.images, &next)? {
            // These bytes are read as data. The stage 0 NOR mapping
            // mirrors the same labels when the boot program is supplied.
            for (offset, text) in labels {
                if next.boot.is_some() {
                    self.cpu.mem_write(0x6020_0000 + offset, text)?;
                }
                self.cpu.mem_write(0xc000_0000 + offset, text)?;
            }
            self.images = next;
            self.cpu.get_data_mut().generation = Rc::new(());
            return Ok(false);
        }
        let state = self.cpu.get_data();
        ensure!(!state.nor.is_pending(), "unfinished settings write");
        let cpu = startup::cold_start(
            &next,
            state.nor.data.clone(),
            Some(state.devices.card.disk.clone()),
            self.dsp,
        )?;
        let mut replacement = Self {
            images: next,
            cpu,
            dsp: self.dsp,
            profile: None,
        };
        replacement.restore_clock(self.clock()?)?;
        replacement.restore_signals(self.stations())?;
        *self = replacement;
        Ok(true)
    }
}

type Labels<'a> = Vec<(u64, &'a [u8])>;

// Only the English halves of the original 221 title strings can change
// live. Require stable descriptors and no change elsewhere in any section.
fn labels_only<'a>(old: &Images, next: &'a Images) -> Result<Option<Labels<'a>>> {
    // An earlier overlay may have moved the labels. Only trust the
    // original V1.03 descriptor table to identify live data regions.
    const TITLE_SHA256: &str = "c931d5a5051c6c5928f9487ef00973aea7d9180b8ceadcd46fd0ec244469788e";
    if old.art != next.art || old.font != next.font || old.data != next.data || old.dsp != next.dsp
    {
        return Ok(None);
    }
    let table = old
        .firmware
        .get(0x14_c1a8..0x14_c1a8 + 16 * 221)
        .context("short menu table")?;
    if crate::images::digest(table) != TITLE_SHA256 {
        return Ok(None);
    }
    let mut compared = old.firmware.clone();
    let mut edits = Vec::new();
    for entry in table.as_chunks::<16>().0 {
        let id = u16::from_le_bytes([entry[0], entry[1]]);
        let offset = 0x26c + 40 * usize::from(id);
        let range = offset..offset + 20;
        let Some(bytes) = next.firmware.get(range.clone()) else {
            return Ok(None);
        };
        let dest = compared.get_mut(range).context("short title")?;
        if dest != bytes {
            let Some((first, _)) = bytes.split_first() else {
                return Ok(None);
            };
            let label = bytes.split(|b| *b == 0).next().context("empty title")?;
            if *first == 0
                || label.len() == 20
                || !label.iter().all(|b| b.is_ascii_graphic() || *b == b' ')
            {
                return Ok(None);
            }
            dest.copy_from_slice(bytes);
            edits.push((u64::try_from(offset)?, bytes));
        }
    }
    Ok((compared == next.firmware).then_some(edits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DspMode, Key};
    use std::{env, fs, path::PathBuf};

    fn source() -> Result<(PathBuf, Option<PathBuf>)> {
        let dir = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
        Ok((
            PathBuf::from(dir),
            env::var_os("THD75_BOOT").map(PathBuf::from),
        ))
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn rewind_restores_execution_and_media() -> Result<(), Box<dyn std::error::Error>> {
        let (stock, boot) = source()?;
        let mut guest = Radio::open(&stock, boot.as_deref(), None, DspMode::Reply, None)?;
        guest.set_clock_running(true);
        guest.tune(145_500)?;
        guest.select_menu("101")?;
        guest.press(Key::Enter)?;
        let before = guest.guest_state()?;
        let saved = guest.snapshot()?;
        let lcd = guest.frame_digest()?;
        let mut results = vec![];
        for _ in 0..2 {
            guest.press(Key::Down)?;
            guest.save_edit()?;
            guest.press(Key::Menu)?;
            guest.store_memory(12)?;
            guest.advance(321)?;
            guest.uart_receive(0, b"I\r")?;
            results.push((
                guest.frame_digest()?,
                guest.guest_state()?,
                guest.telemetry(),
                guest.rtc_time()?,
                guest.uart_digest(0)?,
            ));
            guest.rewind(&saved)?;
            assert_eq!(guest.frame_digest()?, lcd);
            assert_eq!(guest.guest_state()?, before);
            assert_eq!(guest.memory_name(12)?, None);
            assert!(
                guest.cpu.get_data().nor.data == saved.state.nor.data,
                "NOR mismatch"
            );
        }
        assert_eq!(results.first(), results.last());
        assert!(saved.is_current(&guest));
        guest.reload()?;
        assert!(!saved.is_current(&guest));
        assert!(guest.rewind(&saved).is_err(), "stale CPU context applied");
        Ok(())
    }

    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn live_label_and_validated_restart() -> Result<(), Box<dyn std::error::Error>> {
        let (stock, boot) = source()?;
        let mut guest = Radio::open(&stock, boot.as_deref(), None, DspMode::Reply, None)?;
        guest.tune(145_500)?;
        guest.store_memory(12)?;
        let saved = guest.snapshot()?;
        let dir = env::temp_dir().join(format!("thd75-edit-{}", std::process::id()));
        #[cfg(unix)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let _ = builder.mode(0o700);
        }
        builder.create(&dir)?;
        let folder = Directory(dir);
        let file = folder.0.join("FIRMWARE_0x00200000.bin");
        let mut bytes = guest.images.firmware.clone();
        fs::write(&file, b"partial")?;
        assert!(
            guest
                .refresh_edits(&stock, boot.as_deref(), &folder.0)
                .is_err(),
            "partial file accepted"
        );
        guest.rewind(&saved)?;
        let before = guest.telemetry();
        bytes
            .get_mut(0xb7c..0xb80)
            .context("missing menu label")?
            .copy_from_slice(b"Test");
        fs::write(&file, &bytes)?;
        assert!(
            !guest.refresh_edits(&stock, boot.as_deref(), &folder.0)?,
            "unnecessary reset"
        );
        assert_eq!(guest.telemetry(), before);
        assert!(guest.rewind(&saved).is_err(), "old snapshot accepted");
        assert_eq!(guest.frequency_hz()?, 145_500_000);
        assert!(
            guest
                .menu_catalog()?
                .iter()
                .any(|e| e.code == "101" && e.label.starts_with("Test")),
            "live label missing"
        );
        *bytes.get_mut(0xa6).context("version field")? = b'9';
        fs::write(&file, &bytes)?;
        assert!(
            guest.refresh_edits(&stock, boot.as_deref(), &folder.0)?,
            "restart skipped"
        );
        guest.recall_memory(12)?;
        assert_eq!(guest.frequency_hz()?, 145_500_000);
        Ok(())
    }
}
