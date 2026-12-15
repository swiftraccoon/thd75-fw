// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Offline TH-D75 V1.03 ARM926 execution with volatile settings and card storage.
//! One radio lives entirely on the thread that constructed it.
//!
//! # Browse and take a screenshot
//!
//! The caller supplies a directory of unmodified sections from `thd75-extract`.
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
mod devices;
mod display;
mod images;
mod irq;
mod machine;
mod mic;
#[cfg(test)]
mod mmu_tests;
mod nor;
mod peer;
mod serial;
mod startup;
#[cfg(test)]
mod stock_tests;

use anyhow::{Result, ensure};
pub use display::{HEIGHT, Key, Screen, View, WIDTH};
pub use images::Images;
use machine::Cpu;
use std::fmt;

/// How the simulated DSP responds during a session. The ARM runs in both
/// modes. Neither option executes DSP instructions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DspMode {
    /// Let the application's own DSP startup timer expire.
    #[default]
    Timeout,
    /// Supply a modeled startup handshake, samples and serial completions.
    Reply,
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

/// A stock guest. Dropping it discards its card and settings.
///
/// Actions execute synchronously. An error after key delivery may leave
/// guest state partially updated. Use a fresh session for reproducible
/// retries after a failed guest execution or consistency check.
pub struct Radio {
    images: Images,
    cpu: Cpu<'static>,
    dsp: DspMode,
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
    /// Generate factory settings with the guest and boot to the home display.
    /// Uses [`DspMode::Timeout`].
    ///
    /// # Errors
    ///
    /// Propagates initialization failures from [`Self::with_dsp`].
    pub fn start(images: Images) -> Result<Self> {
        Self::with_dsp(images, DspMode::Timeout)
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
        Ok(Self { images, cpu, dsp })
    }

    /// Restart with a fresh CPU and retain only the committed settings and virtual card.
    ///
    /// # Errors
    ///
    /// Rejects a pending NOR operation. A startup failure leaves the previous
    /// guest, its settings and card in place.
    pub fn reload(&mut self) -> Result<()> {
        let state = self.cpu.get_data();
        ensure!(!state.nor.is_pending(), "pending NOR operation");
        self.cpu = startup::cold_start(
            &self.images,
            state.nor.data.clone(),
            Some(state.devices.card.disk.clone()),
            self.dsp,
        )?;
        Ok(())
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
    /// Rejects other views and unexpected existing assignments. An execution
    /// or verification failure may occur after the settings write.
    pub fn assign_capture(&mut self, key: MicKey) -> Result<()> {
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
    /// Rejects other views. A guest or card check can fail after unmounting,
    /// leaving the virtual card unavailable.
    pub fn remount(&mut self) -> Result<()> {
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
    /// Rejects other views. A failed editor, persistence or navigation
    /// check may leave the guest in a menu with the new mode already saved.
    pub fn set_fm_mode(&mut self, enabled: bool) -> Result<()> {
        self.edit_fm(enabled, true)
    }

    fn edit_fm(&mut self, enabled: bool, confirm: bool) -> Result<()> {
        ensure!(
            display::navigation(&self.cpu)?.0 == View::Home,
            "return Home before changing FM mode"
        );
        let old = fm_enabled(&self.cpu)?;
        if old == enabled {
            return Ok(());
        }
        let before = self.cpu.get_data().nor.bus_writes;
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
        ensure!(
            !nor.is_pending()
                && nor.bus_writes == before + if confirm { 145 } else { 0 }
                && fm_enabled(&self.cpu)? == expected
                && display::navigation(&self.cpu)?.1.as_deref() == Some("700"),
            "unexpected FM save result"
        );
        self.press(Key::Left)?;
        self.press(Key::Left)?;
        self.press(Key::Menu)
    }

    /// Deliver a keypad edge to the guest. Stop at individual settings.
    ///
    /// # Errors
    ///
    /// Rejects unavailable keys before delivery. Consult [`Screen::allows`]
    /// on the latest frame. A failed scan, unexpected settings write or
    /// inconsistent display update can occur after the guest changes view.
    pub fn press(&mut self, key: Key) -> Result<()> {
        let (view, code, enter) = display::navigation(&self.cpu)?;
        ensure!(
            display::allowed(view, enter, key),
            "key {key:?} unavailable here"
        );
        self.cpu.get_data_mut().display = display::Display::after(view, code);
        let before = self.cpu.get_data().nor.bus_writes;
        devices::scan(&mut self.cpu, key.scan())?;
        ensure!(
            self.cpu.get_data().nor.bus_writes == before,
            "settings changed during browsing"
        );
        let _navigation = display::navigation(&self.cpu)?;
        Ok(())
    }
}
