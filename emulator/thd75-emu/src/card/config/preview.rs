// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Reproduce PF assignments entirely on virtual media.

use super::{Cpu, HEADER_SIZE, Input, Radio};
use anyhow::{Context, Result, ensure};

// V1.03 row 105 from docs/FORMAT.md. The first two bytes are front
// PF1/PF2, then Mic PF1–PF3. Table row 27 stores Screen Capture as 0x1F.
pub(super) const FRONT: usize = 0x107a;
const SLOTS: u64 = 0xc0c0_107a;
const FACTORY: [u8; 5] = [0x0a, 0x0b, 0x22, 0x23, 0x24];
const FRONT_CAPTURE: [Option<u8>; 5] = [Some(CAPTURE), None, None, None, None];
const CAPTURE: u8 = 0x1f;

pub(super) fn assign(backup: &mut [u8], keys: [Option<u8>; 5]) -> Result<[u8; 5]> {
    let slots = backup
        .get_mut(HEADER_SIZE + FRONT..)
        .and_then(<[u8]>::first_chunk_mut::<5>)
        .context("missing PF key settings")?;
    for ((slot, original), choice) in slots.iter_mut().zip(FACTORY).zip(keys) {
        if let Some(value) = choice {
            ensure!(*slot == original, "preview requires factory PF assignments");
            *slot = value;
        }
    }
    Ok(*slots)
}

pub(super) fn verify(cpu: &Cpu<'_>, expected: [u8; 5]) -> Result<()> {
    ensure!(
        cpu.mem_read_as_vec(SLOTS, expected.len())? == expected,
        "PF assignments did not survive restore"
    );
    Ok(())
}

impl Radio {
    /// Simulate the same external front PF1 assignment on each temporary
    /// comparison guest. V1.03's menu 940 omits Screen Capture even with
    /// [the decoder patch](crate::CatalogPatch::ScreenCapture). A front
    /// PF1 tap at Home tests the decoder after this setup.
    ///
    /// Menu 800 runs on a disposable copy of committed settings. Only PF1
    /// changes in the in-memory backup. Menu 810 restores it, then the guest
    /// reboots with the original card. Success invalidates prior snapshots
    /// and loses volatile state such as unsaved tuning. No host file is used.
    ///
    /// ```no_run
    /// # fn example(guest: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// guest.preview_front_capture()?;
    /// guest.tap("pf1".parse()?)?;
    /// let captures = guest.sd_entries("/KENWOOD/TH-D75/CAPTURE")?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires a temporary guest, factory PF1, unlocked idle Home,
    /// mounted card and DSP service. A failed export, import, restart
    /// or assignment readback leaves the original guest in place.
    pub fn preview_front_capture(&mut self) -> Result<()> {
        self.preview_keys(FRONT_CAPTURE)
    }

    pub(crate) fn preview_keys(&mut self, keys: [Option<u8>; 5]) -> Result<()> {
        ensure!(
            self.profile.is_none(),
            "use a temporary guest for PF preview"
        );
        self.require_config_home()?;
        self.restore(Input::Keys(keys))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CatalogPatch, DspMode, PanelKey};
    use std::{env, path::PathBuf};

    #[test]
    fn assignment_changes_only_the_factory_front_slot() -> Result<(), Box<dyn std::error::Error>> {
        let mut backup = vec![0xa5; Radio::CONFIG_SIZE];
        let index = HEADER_SIZE + FRONT;
        assert!(
            assign(&mut backup, FRONT_CAPTURE).is_err(),
            "changed a custom assignment"
        );
        assert!(
            assign(&mut [], FRONT_CAPTURE).is_err(),
            "accepted a truncated backup"
        );
        *backup.get_mut(index).context("missing slot")? = FACTORY[0];
        let mut expected = backup.clone();
        *expected.get_mut(index).context("missing slot")? = CAPTURE;
        assert_eq!(
            assign(&mut backup, FRONT_CAPTURE)?,
            [CAPTURE, 0xa5, 0xa5, 0xa5, 0xa5]
        );
        assert!(backup == expected, "preview changed unrelated settings");
        assert!(
            assign(&mut backup, FRONT_CAPTURE).is_err(),
            "accepted repeated assignment"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn only_patched_front_pf1_writes_a_capture() -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("stock extraction")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut stock = Radio::open(&dir, boot.as_deref(), None, DspMode::Reply, None)?;
        let mut patched =
            CatalogPatch::ScreenCapture.open(&dir, boot.as_deref(), DspMode::Reply, None, 0)?;
        for guest in [&mut stock, &mut patched] {
            let snapshot = guest.snapshot()?;
            let original = guest.cpu.get_data().devices.card.disk.clone();
            let captures = guest.sd_entries("/KENWOOD/TH-D75/CAPTURE")?;
            assert_eq!(captures.len(), 0);
            guest.preview_front_capture()?;
            assert!(
                !snapshot.is_current(guest),
                "preview should restart the guest"
            );
            assert!(
                guest.cpu.get_data().devices.card.disk == original,
                "preview changed the SD card"
            );
        }
        assert_eq!(stock.same_storage(&patched), (true, true));
        let pf1 = "pf1".parse::<PanelKey>()?;
        stock.tap(pf1)?;
        patched.tap(pf1)?;
        let folder = "/KENWOOD/TH-D75/CAPTURE";
        let before = stock.sd_entries(folder)?;
        let after = patched.sd_entries(folder)?;
        assert_eq!(before.len(), 0);
        assert_eq!(after.len(), 1);
        let image = after.first().context("missing capture")?;
        let bytes = patched.sd_read(&format!("{folder}/{}", image.name))?;
        assert!(bytes.starts_with(b"BM"), "invalid BMP signature");
        assert_eq!(bytes.len(), 54 + 240 * 180 * 3);
        assert_eq!(bytes.get(18..22), Some(240_u32.to_le_bytes().as_slice()));
        assert_eq!(bytes.get(22..26), Some(180_u32.to_le_bytes().as_slice()));
        assert_eq!(bytes.get(28..30), Some(24_u16.to_le_bytes().as_slice()));
        assert!(
            !stock.same_storage(&patched).1,
            "missing comparison difference"
        );
        Ok(())
    }
}
