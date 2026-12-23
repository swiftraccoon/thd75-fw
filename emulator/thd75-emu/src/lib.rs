// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

#![doc = include_str!("../README.md")]

//! Offline TH-D75 V1.03 ARM926 execution with optional persistent storage.
//! One radio lives entirely on the thread that constructed it.
//!
//! # Edit a setting
//!
//! [`Radio::select_menu`] stops at the item. When a choice list opens,
//! [`Radio::turn`] changes the highlighted option. Confirm with Enter or
//! discard the edit with [`Radio::cancel_edit`]. An enabled profile only
//! records data that the firmware has written to virtual storage.
//!
//! ```no_run
//! use std::path::Path;
//! use thd75_emu::{DspMode, Key, Radio, View};
//!
//! # fn main() -> anyhow::Result<()> {
//! let mut radio = Radio::open(Path::new("stock"), None, None,
//!     DspMode::Firmware, Some(Path::new("my-radio")))?;
//! radio.select_menu("101")?;
//! radio.press(Key::Enter)?;
//! if radio.screen()?.state == View::Editor {
//!     radio.turn(-1)?;
//!     radio.press(Key::Enter)?;
//!     radio.save_profile()?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Tune and name a memory
//!
//! Frequency entry uses kHz. The readback uses Hz. Storing an occupied
//! channel replaces its contents. This example uses a temporary radio.
//!
//! ```no_run
//! use std::path::Path;
//! use thd75_emu::{DspMode, Radio};
//!
//! # fn main() -> anyhow::Result<()> {
//! let mut radio = Radio::open(Path::new("stock"), None, None, DspMode::Firmware, None)?;
//! radio.tune(145_500)?;
//! radio.store_memory(12)?;
//! radio.rename_memory(12, "Local")?;
//! radio.reload()?;
//! radio.recall_memory(12)?;
//! assert_eq!(radio.frequency_hz()?, 145_500_000);
//! assert_eq!(radio.memory_name(12)?.as_deref(), Some("Local"));
//! # Ok(())
//! # }
//! ```
//!
//! # Browse and take a screenshot
//!
//! The caller supplies the original updater or a directory of unmodified
//! sections from `thd75-extract`.
//! The first capture requires a key assignment at Home. The firmware stores
//! both the assignment and the resulting file inside this session.
//!
//! ```no_run
//! use std::path::Path;
//! use thd75_emu::{Images, Key, MicKey, Radio, View};
//!
//! # fn main() -> anyhow::Result<()> {
//! let images = Images::load(Path::new("extracted"), None)?;
//! let mut radio = Radio::start(images)?;
//! radio.assign_capture(MicKey::Pf1)?;
//! radio.reload()?;
//! assert!(radio.assigned(MicKey::Pf1)?);
//! radio.press(Key::Menu)?;
//! let grid = radio.screen()?;
//! assert_eq!(grid.state, View::Grid);
//! if grid.allows(Key::Enter) {
//!     radio.press(Key::Enter)?;
//! }
//! let bmp = radio.capture(MicKey::Pf1)?;
//! assert!(bmp.starts_with(b"BM"));
//! # Ok(())
//! # }
//! ```

mod boot;
mod card;
mod comparison;
mod development;
mod devices;
mod display;
pub mod dsp;
mod encoder;
mod images;
mod input;
mod irq;
mod machine;
mod mic;
#[cfg(test)]
mod mmu_tests;
mod nor;
mod panel;
mod peer;
mod power;
mod profile;
mod reception;
mod rtc;
mod serial;
mod startup;
#[cfg(test)]
mod stock_tests;

use anyhow::{Result, ensure};
pub use card::{
    BackupSelection, BackupTrial, ConfigReport, DrSelection, SdEntry, SdRestoreError, VirtualBackup,
};
pub use comparison::Comparison;
pub use development::{GuestState, Snapshot};
pub use display::{HEIGHT, Key, MenuEntry, Screen, View, WIDTH};
pub use images::{CatalogPatch, Images, Logo, Project};
use machine::Cpu;
pub use panel::{MemoryChannel, PanelKey};
pub use peer::DspStartupStatus;
pub use reception::{AprsMessage, AprsReport, DstarReport, Station, Tone};
pub use rtc::TICKS_PER_SECOND;
pub use serial::Telemetry;
use std::{fmt, path::Path};

/// Choose how the ARM exchanges messages with the DSP during a session.
/// The [DSP reset probe](Radio::dsp_report) always runs separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DspMode {
    /// Let the application's own DSP startup timer expire.
    Timeout,
    /// Supply a startup handshake, samples, runtime DSP acknowledgments and serial completions.
    Reply,
    /// Run the loaded V1.03 DSP on the same shared memory as the ARM.
    /// Unsupported execution stops the session without substituting replies.
    #[default]
    Firmware,
}

/// The simulated PTT key state passed to [`Radio::set_ptt`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttState {
    /// Release the key, returning `GP0[7]` to its idle high level.
    Up,
    /// Press the key, driving `GP0[7]` low.
    Down,
}

/// A simulated microphone key, in zero-based firmware slot order.
///
/// ```
/// use thd75_emu::MicKey;
/// assert_eq!(MicKey::try_from(0).ok(), Some(MicKey::Pf1));
/// assert!(MicKey::try_from(3).is_err());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MicKey {
    /// Mic PF1, configured in menu 942.
    Pf1 = 0,
    /// Mic PF2, configured in menu 943.
    Pf2 = 1,
    /// Mic PF3, configured in menu 944.
    Pf3 = 2,
}

impl MicKey {
    /// All three assignable microphone keys, in firmware order.
    pub const ALL: [Self; 3] = [Self::Pf1, Self::Pf2, Self::Pf3];
}

impl TryFrom<u8> for MicKey {
    type Error = anyhow::Error;

    /// Convert a zero-based slot, rejecting values outside `0..=2`.
    fn try_from(slot: u8) -> Result<Self> {
        Self::ALL
            .get(usize::from(slot))
            .copied()
            .ok_or_else(|| anyhow::anyhow!("invalid microphone slot {slot}"))
    }
}

fn fm_enabled(cpu: &Cpu<'_>) -> Result<bool> {
    let mode = machine::num(cpu, 0xc23e_5714, 1)?;
    ensure!(mode <= 1, "unknown FM mode");
    Ok(mode == 1)
}

/// A running guest. Use [`Self::open_profile`] and [`Self::save_profile`]
/// to keep its settings and card when the session ends.
///
/// Actions execute synchronously. An error after key delivery may leave
/// guest state partially updated. Use a fresh session for reproducible
/// retries after a failed guest execution or consistency check.
pub struct Radio {
    images: Images,
    cpu: Cpu<'static>,
    dsp: DspMode,
    profile: Option<profile::Store>,
}

impl fmt::Debug for Radio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Radio")
            .field("images", &self.images)
            .field("dsp", &self.dsp)
            .finish_non_exhaustive()
    }
}

impl Radio {
    /// The DSP backend selected at startup, also used on reload.
    #[must_use]
    pub const fn dsp_mode(&self) -> DspMode {
        self.dsp
    }

    /// Load the stock base and optional local edits, then start a new or
    /// persistent session. Both desktop frontends use this entry point.
    ///
    /// # Errors
    ///
    /// Propagates image validation, profile access and startup failures.
    pub fn open(
        stock: &Path,
        boot: Option<&Path>,
        patched: Option<&Path>,
        dsp: DspMode,
        profile: Option<&Path>,
    ) -> Result<Self> {
        Self::open_with_input(stock, boot, patched, dsp, profile, 0)
    }

    /// As [`Self::open`], with the four-bit startup selector described by
    /// [`Images::with_boot_input`]. Nondefault inputs need separate profiles.
    ///
    /// # Errors
    ///
    /// Rejects invalid selectors and propagates errors from [`Self::open`].
    pub fn open_with_input(
        stock: &Path,
        boot: Option<&Path>,
        patched: Option<&Path>,
        dsp: DspMode,
        profile: Option<&Path>,
        boot_input: u8,
    ) -> Result<Self> {
        let images = if let Some(path) = patched {
            Images::load_patched(stock, boot, path)?
        } else {
            Images::load(stock, boot)?
        }
        .with_boot_input(boot_input)?;
        if let Some(path) = profile {
            Self::open_profile(images, dsp, path)
        } else {
            Self::with_dsp(images, dsp)
        }
    }

    /// Generate factory settings with the guest and boot to the home display.
    /// Runs the loaded DSP alongside the ARM. Use [`Self::with_dsp`] to
    /// select modeled replies or the startup timeout explicitly.
    ///
    /// # Errors
    ///
    /// Propagates initialization failures from [`Self::with_dsp`].
    pub fn start(images: Images) -> Result<Self> {
        Self::with_dsp(images, DspMode::default())
    }

    /// Generate factory settings, then start a guest with the selected DSP mode.
    /// The mode also applies to subsequent [reloads](Self::reload).
    ///
    /// # Errors
    ///
    /// Fails if Unicorn cannot initialize or execute the guest, or if the
    /// reset, settings, scheduler or peripheral checks fail before Home.
    pub fn with_dsp(images: Images, dsp: DspMode) -> Result<Self> {
        let settings = startup::defaults(&images)?;
        let cpu = startup::cold_start(&images, settings, None, dsp)?;
        Ok(Self {
            images,
            cpu,
            dsp,
            profile: None,
        })
    }

    /// Restart with a fresh CPU, the committed settings and the virtual card.
    /// The RTC retains its time, even when frozen. Use [`Self::power_cycle`]
    /// to also save the current tuning before restarting.
    ///
    /// # Errors
    ///
    /// Rejects a pending NOR operation. A startup failure leaves the previous
    /// guest, its settings and card in place.
    pub fn reload(&mut self) -> Result<()> {
        self.save_profile()?;
        let clock = self.clock()?;
        let signals = self.stations();
        let state = self.cpu.get_data();
        ensure!(!state.nor.is_pending(), "pending NOR operation");
        let next = startup::cold_start(
            &self.images,
            state.nor.data.clone(),
            Some(state.devices.card.disk.clone()),
            self.dsp,
        )?;
        let previous = std::mem::replace(&mut self.cpu, next);
        if let Err(error) = self
            .restore_clock(clock)
            .and_then(|()| self.restore_signals(signals))
        {
            self.cpu = previous;
            return Err(error);
        }
        Ok(())
    }

    /// Compare committed settings NOR and virtual SD bytes, in that order.
    /// The two booleans exclude ROM, CPU state and profile metadata.
    #[must_use]
    pub fn same_storage(&self, other: &Self) -> (bool, bool) {
        let a = self.cpu.get_data();
        let b = other.cpu.get_data();
        (
            a.nor.data == b.nor.data,
            a.devices.card.disk == b.devices.card.disk,
        )
    }

    /// SHA-256 of committed settings NOR and the complete virtual FAT16
    /// disk, including free space. Use with [`Self::frame_digest`] to check
    /// a deterministic replay. Profile headers are excluded.
    #[must_use]
    pub fn storage_digests(&self) -> (String, String) {
        let data = self.cpu.get_data();
        (
            images::digest(&data.nor.data),
            images::digest(&data.devices.card.disk),
        )
    }

    /// Read the current LCD and available navigation actions.
    ///
    /// # Errors
    ///
    /// Fails if the guest display is unreadable or the current menu state
    /// cannot be identified from its display messages.
    pub fn screen(&self) -> Result<Screen> {
        display::screen(&self.cpu)
    }

    /// SHA-256 of the untouched 240 × 180 RGB565LE framebuffer.
    ///
    /// # Errors
    ///
    /// Fails if Unicorn cannot read the 86,400 framebuffer bytes.
    pub fn frame_digest(&self) -> Result<String> {
        Ok(images::digest(&display::frame(&self.cpu)?))
    }

    /// Assign Screen Capture at Home. Repeating the assignment is a no-op.
    /// The setting persists across reloads in this session.
    ///
    /// # Errors
    ///
    /// Rejects a locked keypad, other views and unexpected choice lists.
    /// Execution or verification can fail after the settings write.
    pub fn assign_capture(&mut self, key: MicKey) -> Result<()> {
        self.require_shortcuts()?;
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home,
            "return Home to assign a key"
        );
        mic::assign(&mut self.cpu, key)
    }

    /// Whether a simulated mic PF key is assigned to Screen Capture.
    ///
    /// # Errors
    ///
    /// Fails if the firmware's active assignment table cannot be read.
    pub fn assigned(&self, key: MicKey) -> Result<bool> {
        mic::assigned(&self.cpu, key)
    }

    /// Press an assigned mic PF key and read the guest's new BMP from its card.
    /// This does not write a host file.
    ///
    /// # Errors
    ///
    /// Rejects unassigned keys and unavailable displays, cards or microphones.
    /// Guest execution or BMP validation can fail after the guest has
    /// created a file. Retrying can produce a second file.
    pub fn capture(&mut self, key: MicKey) -> Result<Vec<u8>> {
        mic::capture(&mut self.cpu, key)
    }

    /// Use menu 820 from Home, cycle virtual card detection and verify the remount.
    ///
    /// # Errors
    ///
    /// Rejects a locked keypad or other views. A check can fail after unmounting,
    /// leaving the virtual card unavailable.
    pub fn remount(&mut self) -> Result<()> {
        self.require_shortcuts()?;
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home,
            "return Home to remount"
        );
        card::remount(&mut self.cpu)
    }

    /// Whether menu 700 is enabled in the running application.
    ///
    /// # Errors
    ///
    /// Fails if the mode byte is unreadable or outside `0..=1`.
    pub fn fm_mode(&self) -> Result<bool> {
        fm_enabled(&self.cpu)
    }

    /// Change FM Radio Mode via the emulated keypad, starting and ending at Home.
    /// This controls whether menu 710 opens in the current simulated profile.
    ///
    /// # Errors
    ///
    /// Rejects a locked keypad or other views. A failed editor, persistence
    /// or navigation check may leave the guest in a menu with the new mode
    /// already saved.
    pub fn set_fm_mode(&mut self, enabled: bool) -> Result<()> {
        self.edit_fm(enabled, true)
    }

    fn edit_fm(&mut self, enabled: bool, confirm: bool) -> Result<()> {
        self.require_shortcuts()?;
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home,
            "return Home before changing FM mode"
        );
        let old = fm_enabled(&self.cpu)?;
        if old == enabled {
            return Ok(());
        }
        let before = self.cpu.get_data().nor.activity();
        // Menu, 7, 0, 0. Verify that the guest opened the intended editor.
        for (scan, event) in [(0x32, 1), (0x01, 2), (0x10, 2), (0x10, 3), (0x42, 3)] {
            self.cpu.get_data_mut().display = display::Display::default();
            devices::scan(&mut self.cpu, scan)?;
            ensure!(
                machine::num(&self.cpu, 0xc23e_5628, 1)? == event,
                "unexpected FM editor state"
            );
        }
        ensure!(
            machine::num(&self.cpu, 0xc23e_207c, 2)? == 151
                && self.cpu.mem_read_as_vec(0xc23e_525c, 3)?
                    == [87, u8::from(enabled), u8::from(old)],
            "unexpected selection at menu 700"
        );
        self.cpu.get_data_mut().display = display::Display::default();
        devices::scan(&mut self.cpu, if confirm { 0x40 } else { 0x41 })?;
        let nor = &self.cpu.get_data().nor;
        let expected = if confirm { enabled } else { old };
        let saved = if confirm {
            nor.replaced_page(before)
        } else {
            nor.activity() == before
        };
        ensure!(
            !nor.is_pending()
                && saved
                && fm_enabled(&self.cpu)? == expected
                && display::navigation(&self.cpu)?.1.as_deref() == Some("700"),
            "unexpected FM save result"
        );
        self.press(Key::Left)?;
        self.press(Key::Left)?;
        self.press(Key::Menu)
    }

    /// Allow pending guest timers and peripheral work to run without a key.
    ///
    /// # Errors
    ///
    /// An interrupt or unfinished NOR transaction can fail after earlier ticks.
    pub fn advance(&mut self, ticks: u16) -> Result<()> {
        irq::advance(&mut self.cpu, u32::from(ticks))?;
        ensure!(
            !self.cpu.get_data().nor.is_pending(),
            "unfinished settings write"
        );
        Ok(())
    }

    /// Deliver a navigation key. Enter confirms the current editor field.
    /// Use [`Self::tap`] to send raw front-panel switches at any screen.
    ///
    /// # Errors
    ///
    /// Rejects unavailable keys before delivery. A failed scan, unexpected
    /// settings write or inconsistent display can occur after the guest changes view.
    pub fn press(&mut self, key: Key) -> Result<()> {
        let (view, _, enter) = display::navigation(&self.cpu)?;
        ensure!(
            display::allowed(view, enter, key),
            "key {key:?} unavailable here"
        );
        let before = self.cpu.get_data().nor.bus_writes;
        self.tap(key.into())?;
        ensure!(
            matches!(view, View::Editor | View::Panel)
                || self.cpu.get_data().nor.bus_writes == before,
            "settings changed during browsing"
        );
        let _navigation = display::navigation(&self.cpu)?;
        Ok(())
    }

    /// Select a menu item from Home using its three-character number.
    /// Stop before activating the item, including for one-shot operations.
    ///
    /// # Errors
    ///
    /// Requires an unlocked keypad. A hidden item or unavailable group can
    /// leave the guest in the menu.
    pub fn select_menu(&mut self, code: &str) -> Result<()> {
        self.require_shortcuts()?;
        let [icon @ b'1'..=b'9', group @ b'0'..=b'9', b'0'..=b'9' | b'A'] = *code.as_bytes() else {
            anyhow::bail!("expected a three-character menu number such as 101");
        };
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home,
            "select a menu from Home"
        );
        self.press(Key::Menu)?;
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Grid,
            "Menu did not open"
        );
        self.tap(PanelKey::Digit(icon - b'0'))?;
        self.tap(PanelKey::Digit(group - b'0'))?;
        for _ in 0..11 {
            let (view, selected, _) = display::navigation(&self.cpu)?;
            ensure!(view == View::Item, "group unavailable for {code}");
            if selected.as_deref() == Some(code) {
                return Ok(());
            }
            self.press(Key::Down)?;
        }
        anyhow::bail!("menu {code} unavailable")
    }

    /// Discard an unconfirmed setting. Left backs out of a choice, number
    /// or limit pair. For text, the virtual side key dismisses the entire
    /// menu. The keypad then returns to the same title without a restart.
    ///
    /// # Errors
    ///
    /// Rejects calls outside an editor. Propagates input and navigation errors.
    pub fn cancel_edit(&mut self) -> Result<()> {
        let (view, code, _) = display::navigation(&self.cpu)?;
        ensure!(view == View::Editor, "no menu edit in progress");
        if display::in_clock_editor(&self.cpu)? {
            self.tap(PanelKey::Mode)?;
            ensure!(
                display::navigation(&self.cpu)?.0 == View::Item,
                "clock editor did not close"
            );
            return Ok(());
        }
        if display::in_text_editor(&self.cpu)? {
            let code = code.ok_or_else(|| anyhow::anyhow!("missing text menu number"))?;
            return self.dismiss_text(&code);
        }
        for _ in 0..2 {
            self.press(Key::Left)?;
            if display::navigation(&self.cpu)?.0 != View::Editor {
                return Ok(());
            }
        }
        anyhow::bail!("editor still open after cancel")
    }
}
