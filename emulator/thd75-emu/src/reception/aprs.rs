// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A virtual report arrives at the input to the ARM packet
//! decoder. The firmware owns the station list, filters and display.

use crate::machine::num;
use crate::{DspMode, Radio, peer};
use anyhow::{Result, ensure};

// 0xC0128EFC copies an offset/length pair from this 4096-byte shared
// ring into the ARM workspace via 0xC00BE36E. Our peer delivers only
// one short report at a time. The next can reuse offset zero after IRQ
// return and completion of the packet task.
const RING: u64 = 0xc3d4_1000;
const WORKSPACE: u64 = 0xc23b_b87c;

#[cfg(test)]
mod afsk;
mod history;
mod report;
pub use history::AprsMessage;
pub use report::AprsReport;

impl Radio {
    /// Whether the firmware is listening for APRS on a settled data
    /// band. On a new V1.03 guest, tap F then 5 to enable APRS.
    ///
    /// # Errors
    ///
    /// Returns errors when guest receiver state cannot be read.
    pub fn aprs_ready(&self) -> Result<bool> {
        Ok(self.dsp == DspMode::Reply && self.aprs_listening()?)
    }

    /// Whether the guest is listening for APRS on a settled data band,
    /// independent of the DSP backend. Native receive checks use this
    /// after enabling APRS in firmware DSP mode.
    pub(crate) fn aprs_listening(&self) -> Result<bool> {
        // 0xC008BEF8 distinguishes APRS (1) and KISS (2). 0xC00D6EAC
        // selects the data band before forwarding the ring descriptor.
        let band = num(&self.cpu, 0xc23e_59fd, 1)?;
        // The group 3 command 0x91 dispatch table at 0xC0142830
        // selects the ring handler only in state 6. A numbered message
        // can leave A in state 2 while B remains in state 6.
        Ok(num(&self.cpu, 0xc23e_59a4, 1)? == 1
            && num(&self.cpu, 0xc23e_59fc, 1)? == 1
            && band <= 1
            && num(&self.cpu, 0xc23e_4558 + 2 * u64::from(band), 2)? == 6
            && num(&self.cpu, 0xc23e_455a, 2)? == 6)
    }

    /// Check the source label for a synthetic [position](Self::aprs_position).
    ///
    /// # Errors
    ///
    /// Accepts one to six uppercase ASCII letters or digits, without an SSID.
    pub fn validate_aprs_source(source: &str) -> Result<()> {
        ensure!(
            (1..=6).contains(&source.len())
                && source
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
            "use one to six uppercase letters or digits for the virtual source"
        );
        Ok(())
    }

    /// Deliver a virtual fixed-station position to the V1.03 packet
    /// decoder using a group 3 DSP notification. Coordinates are signed
    /// millionths of a degree, rounded to hundredths of arcminutes.
    /// This input follows demodulation and is independent of ADC levels.
    /// Filters and operating mode can change whether a popup appears.
    ///
    /// ```no_run
    /// # fn demo(radio:&mut thd75_emu::Radio)->anyhow::Result<()> {
    /// use thd75_emu::PanelKey;
    /// radio.tap(PanelKey::Function)?;
    /// radio.tap(PanelKey::Digit(5))?;
    /// if radio.aprs_ready()? {
    ///     radio.aprs_position("N0CALL",40_100_000,-76_200_000)?;
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires [APRS](Self::aprs_ready) and a valid source and position.
    /// A delivery error may occur after the firmware consumes the packet.
    pub fn aprs_position(
        &mut self,
        source: &str,
        latitude_e6: i32,
        longitude_e6: i32,
    ) -> Result<()> {
        AprsReport::position(source, latitude_e6, longitude_e6)?.receive_for(&mut [self])
    }

    fn receive_aprs(&mut self, data: &[u8]) -> Result<()> {
        let [lo, hi] = u16::try_from(data.len())?.to_le_bytes();
        self.cpu.mem_write(RING, data)?;
        peer::report(&mut self.cpu, 3, 0x91, &[0, 0, lo, hi])?;
        ensure!(
            num(&self.cpu, WORKSPACE + 4096, 2)? == u32::try_from(data.len())?
                && self.cpu.mem_read_as_vec(WORKSPACE, data.len())? == data,
            "guest did not accept the APRS ring descriptor"
        );
        Ok(())
    }
}
