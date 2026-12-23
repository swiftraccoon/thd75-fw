// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Build just the supported, decoded AX.25 UI fixtures. Keep the replay
//! line alongside each frame so GUI recording preserves the user's input.

#[cfg(test)]
use super::afsk;
use crate::Radio;
use anyhow::{Context as _, Result, ensure};
use std::{fmt, str::FromStr};

/// One validated, local APRS receive event.
///
/// Parse `aprs:N0CALL:move:40100000:-76200000:90:12` as a replay action.
/// Formatting reproduces the action. Coordinates are signed millionths
/// of a degree. Only the virtual DSP receive ring sees the packet.
#[derive(Clone, PartialEq, Eq)]
pub struct AprsReport {
    action: String,
    packet: Vec<u8>,
}

impl AprsReport {
    pub(super) fn position(source: &str, lat: i32, lon: i32) -> Result<Self> {
        Radio::validate_aprs_source(source)?;
        format!("aprs:{source}:{lat}:{lon}").parse()
    }

    /// Build the full AX.25 frame (addresses, control, PID, information
    /// and FCS) for a native Bell 202 waveform.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn ax25_frame(&self) -> Vec<u8> {
        afsk::with_fcs(&self.packet)
    }

    /// Modulate a full AX.25 frame into deterministic Bell 202 AFSK
    /// samples at `sample_rate`.
    ///
    /// # Errors
    ///
    /// Rejects a sample rate that is not a multiple of 1200 or is below 4800.
    #[cfg(test)]
    pub(crate) fn bell202(frame: &[u8], sample_rate: u32) -> Result<Vec<i16>> {
        afsk::bell202(&afsk::ax25_bits(frame), sample_rate)
    }

    /// Modulate this report's frame into deterministic Bell 202 AFSK
    /// samples at `sample_rate`.
    ///
    /// # Errors
    ///
    /// Rejects a sample rate that is not a multiple of 1200 or is below 4800.
    #[cfg(test)]
    pub(crate) fn afsk(&self, sample_rate: u32) -> Result<Vec<i16>> {
        Self::bell202(&self.ax25_frame(), sample_rate)
    }

    /// Check an individual receiver before delivering a shared report.
    ///
    /// # Errors
    /// Rejects an unavailable receiver or an incompatible DSP header.
    pub fn check_receiver(radio: &Radio) -> Result<()> {
        ensure!(
            radio.aprs_ready()?,
            "APRS receiver is busy or off. Use F then 5 on a fresh virtual radio"
        );
        // Verify every destination before writing to any receive ring.
        let _header = crate::dsp::runtime_header(&radio.cpu, 3, 0x91, 4)?;
        Ok(())
    }

    /// Deliver this report to one or more independent virtual radios.
    /// All must be [ready](Radio::aprs_ready). Each guest applies its
    /// own filtering, duplicate detection and display settings.
    ///
    /// ```no_run
    /// # fn demo(a: &mut thd75_emu::Radio, b: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// use thd75_emu::AprsReport;
    /// let report: AprsReport = "aprs:N0CALL:move:40100000:-76200000:90:12".parse()?;
    /// report.receive_for(&mut [a, b])?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// An empty list or a receiver with APRS off fails before any
    /// delivery. A later guest error can leave earlier packets received.
    pub fn receive_for(&self, radios: &mut [&mut Radio]) -> Result<()> {
        ensure!(!radios.is_empty(), "no receivers selected");
        for radio in radios.iter() {
            Self::check_receiver(radio)?;
        }
        for radio in radios {
            radio.receive_aprs(&self.packet)?;
        }
        Ok(())
    }
}

// Keep the duplicate raw bytes out of step diagnostics.
impl fmt::Debug for AprsReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("AprsReport").field(&self.action).finish()
    }
}

impl fmt::Display for AprsReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.action)
    }
}

impl FromStr for AprsReport {
    type Err = anyhow::Error;

    fn from_str(action: &str) -> Result<Self> {
        let (source, fields) = action
            .strip_prefix("aprs:")
            .and_then(|rest| rest.split_once(':'))
            .context("expected aprs:SOURCE:REPORT")?;
        Radio::validate_aprs_source(source)?;
        let info = information(fields)?;
        let mut packet = Vec::with_capacity(16 + info.len());
        // Two padded, shifted AX.25 addresses, then UI and no-layer-3
        // PID. The DSP has already removed flags and the check sequence.
        for (address, last) in [("APK005", 0x60), (source, 0x61)] {
            packet.extend(format!("{address:<6}").bytes().map(|b| b << 1));
            packet.push(last);
        }
        packet.extend([0x03, 0xf0]);
        packet.extend(info.bytes());
        Ok(Self {
            action: action.into(),
            packet,
        })
    }
}

fn coordinate(value: i32, positive: char, negative: char, width: usize) -> String {
    // Round the whole magnitude to hundredths of arcminutes before
    // splitting it, so 59.999 minutes carries into the next degree.
    let minutes = (u64::from(value.unsigned_abs()) * 6 + 500) / 1000;
    let side = if value < 0 { negative } else { positive };
    format!(
        "{:0width$}{:02}.{:02}{side}",
        minutes / 6000,
        (minutes / 100) % 60,
        minutes % 100
    )
}

fn location(lat: &str, lon: &str) -> Result<String> {
    let lat: i32 = lat.parse().context("expected latitude in millionths")?;
    let lon: i32 = lon.parse().context("expected longitude in millionths")?;
    ensure!(
        lat.unsigned_abs() <= 90_000_000 && lon.unsigned_abs() <= 180_000_000,
        "APRS position out of range"
    );
    let lat = coordinate(lat, 'N', 'S', 2);
    let lon = coordinate(lon, 'E', 'W', 3);
    Ok(format!("{lat}/{lon}"))
}

fn printable(text: &str, max: usize) -> Result<()> {
    ensure!(
        (1..=max).contains(&text.len())
            && text.trim() == text
            && text.bytes().all(|b| (32..=126).contains(&b)),
        "use 1–{max} printable ASCII characters without surrounding spaces"
    );
    Ok(())
}

fn message(fields: &str, ack: bool) -> Result<String> {
    let (to, rest) = fields.split_once(':').context("expected TO:ID")?;
    Radio::validate_aprs_source(to).context("invalid recipient")?;
    let (id, body) = if ack {
        (rest, None)
    } else {
        let (id, text) = rest.split_once(':').context("expected ID:TEXT")?;
        printable(text, 67)?;
        ensure!(
            !text.contains(['{', '|', '~']),
            "reserved APRS message character"
        );
        // Omit the identifier to receive ordinary text without asking
        // the guest to prepare an acknowledgment.
        if id.is_empty() {
            return Ok(format!(":{to:<9}:{text}"));
        }
        (id, Some(text))
    };
    ensure!(
        (1..=5).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric()),
        "use 1–5 letters or digits for the message ID"
    );
    Ok(body.map_or_else(
        || format!(":{to:<9}:ack{id}"),
        |text| format!(":{to:<9}:{text}{{{id}"),
    ))
}

fn bearing(value: &str) -> Result<u16> {
    let degrees = value.parse()?;
    ensure!(degrees <= 360, "expected a direction of 0–360 degrees");
    Ok(degrees)
}

fn three_digits(value: &str) -> Result<u16> {
    let value = value.parse()?;
    ensure!(value <= 999, "expected 0–999");
    Ok(value)
}

fn information(fields: &str) -> Result<String> {
    if let Some(rest) = fields.strip_prefix("message:") {
        return message(rest, false);
    }
    if let Some(rest) = fields.strip_prefix("ack:") {
        return message(rest, true);
    }
    match fields.splitn(9, ':').collect::<Vec<_>>().as_slice() {
        [lat, lon] => Ok(format!("!{}>Virtual station", location(lat, lon)?)),
        ["move", lat, lon, course, speed] => Ok(format!(
            "!{}>{:03}/{:03}Virtual mobile",
            location(lat, lon)?,
            bearing(course)?,
            three_digits(speed)?
        )),
        ["weather", lat, lon, temp, dir, speed, gust] => {
            let temp: i16 = temp.parse()?;
            ensure!(
                (-99..=999).contains(&temp),
                "expected temperature in °F, −99 to 999"
            );
            Ok(format!(
                "!{}_{:03}/{:03}g{:03}t{temp:03}",
                location(lat, lon)?,
                bearing(dir)?,
                three_digits(speed)?,
                three_digits(gust)?
            ))
        }
        ["object", lat, lon, name] => {
            printable(name, 9)?;
            // A stable fixture time, the first of the month at noon UTC.
            Ok(format!(
                ";{name:<9}*011200z{}>Virtual object",
                location(lat, lon)?
            ))
        }
        ["telemetry", seq, a1, a2, a3, a4, a5, bits] => {
            ensure!(
                bits.len() == 8 && bits.bytes().all(|b| matches!(b, b'0' | b'1')),
                "expected eight binary digits"
            );
            Ok(format!(
                "T#{:03},{:03},{:03},{:03},{:03},{:03},{bits}",
                three_digits(seq)?,
                a1.parse::<u8>()?,
                a2.parse::<u8>()?,
                a3.parse::<u8>()?,
                a4.parse::<u8>()?,
                a5.parse::<u8>()?
            ))
        }
        _ => anyhow::bail!(
            "expected APRS position, move, weather, object, message, ack or telemetry fields"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_carry_into_the_next_degree() -> Result<(), Box<dyn std::error::Error>> {
        for source in ["", "lower", "NAME-1", "TOOLONG", "ID:move:0:0"] {
            assert!(AprsReport::position(source, 0, 0).is_err(), "{source}");
        }
        assert!(
            AprsReport::position("TEST", i32::MIN, 0).is_err(),
            "invalid latitude"
        );
        assert!(
            AprsReport::position("TEST", 0, 180_000_001).is_err(),
            "invalid longitude"
        );
        assert!(
            AprsReport::position("TEST", -89_999_999, 180_000_000)?
                .packet
                .ends_with(b"!9000.00S/18000.00E>Virtual station")
        );
        assert!(
            AprsReport::position("N0CALL", 40_100_000, -76_200_000)?
                .packet
                .ends_with(b"!4006.00N/07612.00W>Virtual station")
        );
        Ok(())
    }

    #[test]
    fn frame_bytes_and_replay_preserve_user_fields() -> Result<(), Box<dyn std::error::Error>> {
        for (inputs, info) in [
            (
                "move:40100000:-76200000:90:12",
                "!4006.00N/07612.00W>090/012Virtual mobile",
            ),
            (
                "weather:0:0:-3:270:12:16",
                "!0000.00N/00000.00E_270/012g016t-03",
            ),
            (
                "object:0:0:Blue Hill",
                ";Blue Hill*011200z0000.00N/00000.00E>Virtual object",
            ),
            (
                "telemetry:1:0:25:255:3:4:01001010",
                "T#001,000,025,255,003,004,01001010",
            ),
            (
                "message:K1ABC:A1234:Time: 4 pm",
                ":K1ABC    :Time: 4 pm{A1234",
            ),
            ("message:K1ABC::Hi", ":K1ABC    :Hi"),
            ("ack:K1ABC:A1234", ":K1ABC    :ackA1234"),
        ] {
            let line = format!("aprs:N0CALL:{inputs}");
            let report: AprsReport = line.parse()?;
            assert_eq!(report.to_string(), line);
            assert_eq!(report.packet.get(14..16), Some(&[0x03, 0xf0][..]));
            assert_eq!(report.packet.get(16..), Some(info.as_bytes()));
            assert!(report.receive_for(&mut []).is_err(), "empty receiver list");
        }
        Ok(())
    }

    #[test]
    fn malformed_fields_are_rejected_before_delivery() -> Result<(), Box<dyn std::error::Error>> {
        for fields in [
            "move:0:0:361:0",
            "move:0:0:1:1000",
            "weather:0:0:-100:1:2:3",
            "weather:0:0:5:999:0:3",
            "telemetry:1:256:0:0:0:0:00000000",
            "telemetry:1:1:1:1:1:1:00000002",
            "telemetry:1:1:1:1:1:1:0000000",
            "object:0:0:LONG OBJECT",
            "object:0:0:",
            "object:0:0:bad\nname",
            "message:K1ABC:missing",
            "message:K1ABC:A:extra{12",
            "message:K1ABC:A:bad\ntext",
            "message:K1ABC:A:",
            "message:K1ABC:A:spaced ",
            "ack::15",
            "ack:K1ABC:123456",
            "ack:K1ABC:15:extra",
            "message:tooLong:123:test",
        ] {
            let parsed = format!("aprs:N0CALL:{fields}").parse::<AprsReport>();
            let _error = parsed.err().context(format!("accepted {fields}"))?;
        }
        Ok(())
    }
}
