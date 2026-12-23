// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Simulate an already decoded, direct DV call. Guest code reads the
//! same band-specific DSP buffers as the DV display task on V1.03.

use super::{DspMode, Radio, num};
use crate::peer;
use anyhow::{Context as _, Result, ensure};
use std::{fmt, str::FromStr};

/// A local D-STAR DIRECT header and short message for one virtual band.
/// Both the destination and repeater fields are fixed for this fixture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DstarReport {
    band: char,
    source: String,
    suffix: String,
    text: String,
}

impl fmt::Display for DstarReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            band,
            source,
            suffix,
            text,
        } = self;
        write!(f, "dstar:{band}:{source}:{suffix}:{text}")
    }
}

impl FromStr for DstarReport {
    type Err = anyhow::Error;

    fn from_str(action: &str) -> Result<Self> {
        let mut fields = action
            .strip_prefix("dstar:")
            .context("expected dstar:")?
            .splitn(4, ':');
        let band = fields.next().context("missing DV band")?.parse()?;
        let source = fields.next().context("missing DV source")?;
        let suffix = fields.next().context("missing DV suffix")?;
        let text = fields.next().context("missing DV short message")?;
        Self::new(band, source, suffix, text)
    }
}

// V1.03 reads all 41 bytes, including the two little-endian PFCS bytes.
// Compute the reflected CCITT checksum even though the DSP would have
// checked it before delivery.
fn check_sequence(data: &[u8]) -> [u8; 2] {
    let mut crc = u16::MAX;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 0 { 0 } else { 0x8408 };
        }
    }
    (!crc).to_le_bytes()
}

impl DstarReport {
    /// Retain the caller's synthetic header while using a decoded message.
    pub(crate) fn with_message(&self, text: &str) -> Result<Self> {
        Self::new(self.band, &self.source, &self.suffix, text)
    }

    /// Create one decoded fixture addressed to CQCQCQ.
    ///
    /// # Errors
    ///
    /// Use band A or B, a source of 1–8 uppercase letters or digits,
    /// an optional suffix of up to four such characters and 1–20
    /// printable ASCII characters of short text.
    pub fn new(band: char, source: &str, suffix: &str, text: &str) -> Result<Self> {
        ensure!(matches!(band, 'A' | 'B'), "expected D-STAR band A or B");
        let valid = |s: &str| {
            s.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        ensure!(
            (1..=8).contains(&source.len()) && valid(source),
            "use 1–8 uppercase letters or digits for the DV source"
        );
        ensure!(
            suffix.len() <= 4 && valid(suffix),
            "use up to four uppercase letters or digits for the DV suffix"
        );
        ensure!(
            (1..=20).contains(&text.len())
                && text.trim() == text
                && text.bytes().all(|b| (32..=126).contains(&b)),
            "use 1–20 printable ASCII characters without surrounding spaces"
        );
        Ok(Self {
            band,
            source: source.into(),
            suffix: suffix.into(),
            text: text.into(),
        })
    }

    /// Check the selected band before delivering a shared call.
    ///
    /// # Errors
    /// Rejects an unavailable receiver or an incompatible DSP header.
    pub fn check_receiver(&self, radio: &Radio) -> Result<()> {
        let [a, b] = radio.dstar_ready()?;
        ensure!(
            if self.band == 'A' { a } else { b },
            "select DV with MODE and open the carrier on band {}",
            self.band
        );
        // Validate the entire series, including the close command,
        // before any receiver can enter a call or copy a header.
        let group = 4 + u8::from(self.band == 'B');
        for (command, length) in [(0xa0, 1), (0xa4, 1), (0xa2, 0)] {
            let _header = crate::dsp::runtime_header(&radio.cpu, group, command, length)?;
        }
        Ok(())
    }

    /// Deliver to the same band on independent [ready](Radio::dstar_ready)
    /// guests. The firmware populates the call screen and RX history.
    ///
    /// ```no_run
    /// # fn demo(radio:&mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// use thd75_emu::{DstarReport, PanelKey};
    /// radio.tap(PanelKey::Mode)?;
    /// radio.set_signal(144_000_000,128)?;
    /// let report = DstarReport::new('A',"N0CALL","D75","Hello from the lab!")?;
    /// report.receive_for(&mut [radio])?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects an empty list or an unready receiver before delivery.
    /// A later failure may leave a guest partway through the call.
    pub fn receive_for(&self, radios: &mut [&mut Radio]) -> Result<()> {
        ensure!(!radios.is_empty(), "no receivers selected");
        let band = u8::from(self.band == 'B');
        for radio in radios.iter() {
            self.check_receiver(radio)?;
        }
        let header = self.header();
        let text = format!("{:<20}", self.text);
        for radio in radios {
            radio.receive_dstar(band, &header, text.as_bytes(), |_| Ok(()))?;
        }
        Ok(())
    }

    /// Run an offline audio interval after the text copy, before the
    /// firmware closes the call and writes RX History.
    pub(crate) fn during_call<T>(
        &self,
        radio: &mut Radio,
        receive: impl FnOnce(&mut Radio, u8) -> Result<T>,
    ) -> Result<T> {
        self.check_receiver(radio)?;
        let band = u8::from(self.band == 'B');
        let text = format!("{:<20}", self.text);
        radio.receive_dstar(band, &self.header(), text.as_bytes(), |r| receive(r, band))
    }

    fn header(&self) -> Vec<u8> {
        let mut bytes = vec![0; 3];
        bytes.extend(
            format!(
                "DIRECT  DIRECT  CQCQCQ  {:<8}{:<4}",
                self.source, self.suffix
            )
            .bytes(),
        );
        bytes.extend(check_sequence(&bytes));
        bytes
    }
}

// V1.03 0xC010355A indexes 148-byte records with band IDs 1 and 2.
const DV_A: u64 = 0xc23d_9d84 + 148;

impl Radio {
    /// Check for idle DV receivers with open squelch and a simulated
    /// carrier on their tuned frequency. Returns A then B.
    ///
    /// # Errors
    ///
    /// Fails if tuning or receiver state cannot be read.
    pub fn dstar_ready(&self) -> Result<[bool; 2]> {
        if self.dsp != DspMode::Reply || num(&self.cpu, 0xc23e_455a, 2)? != 6 {
            return Ok([false; 2]);
        }
        let [sa, sb] = self.squelch_open()?;
        let [la, lb] = self.signal_levels()?;
        let dv = |band: u64| -> Result<bool> {
            // In direct DV the high nibble in the displayed tuning
            // record is 1. The internal receiver mode can lag a MODE tap.
            Ok(
                num(&self.cpu, crate::panel::TUNING + 40 * band + 9, 1)? >> 4 == 1
                    && num(&self.cpu, DV_A + 148 * band + 6, 1)? == 95,
            )
        };
        Ok([sa && la != 0 && dv(0)?, sb && lb != 0 && dv(1)?])
    }

    pub(crate) fn dv_call_active(&self, band: u8) -> Result<bool> {
        Ok(num(&self.cpu, DV_A + 148 * u64::from(band) + 6, 1)? == 0)
    }

    fn receive_dstar<T>(
        &mut self,
        band: u8,
        header: &[u8],
        text: &[u8],
        receive: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let group = 4 + band;
        let i = u64::from(band);
        let buffer = 0x8000_0c10 + 0x400 * i;
        let record = DV_A + 148 * i;
        // Group 4/5 command A0 opens the digital receive path. A4
        // selectors 0 and 3 reach 0xC0107692 and 0xC0107B30 via
        // 0xC00A255A. The ARM copies 41 header bytes and 20 text bytes.
        peer::report(&mut self.cpu, group, 0xa0, &[0])?;
        self.cpu.mem_write(buffer, header)?;
        peer::report(&mut self.cpu, group, 0xa4, &[0])?;
        let accepted = self.dv_call_active(band)?
            && self.cpu.mem_read_as_vec(0xc23e_3a44 + 42 * i, 41)? == header;
        if accepted {
            self.cpu.mem_write(buffer + 41, text)?;
            peer::report(&mut self.cpu, group, 0xa4, &[3])?;
        }
        let copied = accepted && self.cpu.mem_read_as_vec(record + 26, 20)? == text;
        let result = if copied {
            receive(self)
        } else {
            Err(anyhow::anyhow!(
                "guest did not accept the DV header and text"
            ))
        };
        // End the call through the same mailbox. The guest saves its
        // history and rearms the header handler for the next call.
        peer::report(&mut self.cpu, group, 0xa2, &[])?;
        ensure!(
            num(&self.cpu, record + 6, 1)? == 95,
            "guest did not complete the DV receive sequence"
        );
        result
    }
}

#[cfg(test)]
mod gmsk;
#[cfg(test)]
mod header;
#[cfg(test)]
mod slow;
#[cfg(test)]
pub(crate) mod waveform;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_header_layout_and_replay_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(check_sequence(b"123456789"), [0x6e, 0x90]);
        let action = "dstar:B:N0CALL:D75:Time: 10 AM";
        let report = action.parse::<DstarReport>()?;
        assert_eq!(report.to_string(), action);
        let header = report.header();
        assert_eq!(header.len(), 41);
        assert_eq!(header.get(27..39), Some(&b"N0CALL  D75 "[..]));
        assert!(report.receive_for(&mut []).is_err(), "empty list");
        for bad in [
            "dstar:C:AA::test",
            "dstar:B:a::test",
            "dstar:A:TOOLONG09::text",
            "dstar:A:A:LONG5:text",
            "dstar:A:A::",
            "dstar:A:A::a\nb",
            "dstar:A:A::01234567890123456789x",
        ] {
            assert!(bad.parse::<DstarReport>().is_err(), "{bad}");
        }
        Ok(())
    }
}
