// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Drive the V1.03 AI2/GPS path through UART1. The four NMEA records
//! describe a synthetic stationary receiver with a fixed sky view.

use crate::Radio;
use crate::machine::{Cpu, num};
use anyhow::{Context as _, Result, ensure};

pub(super) type Position = Option<(i32, i32)>;

const FIX: u64 = 0xc23e_5474;

fn coordinate(value: i32, positive: char, negative: char, width: usize) -> String {
    let side = if value < 0 { negative } else { positive };
    let magnitude = value.unsigned_abs();
    let degrees = magnitude / 1_000_000;
    // A millionth of a degree is 0.6 units of 0.0001 arc minutes.
    let minutes = (magnitude % 1_000_000 * 6 + 5) / 10;
    format!(
        "{degrees:0width$}{:02}.{:04},{side}",
        minutes / 10_000,
        minutes % 10_000
    )
}

fn sentence(body: &str) -> String {
    let sum = body.bytes().fold(0, |a, b| a ^ b);
    format!("${body}*{sum:02X}\r\n")
}

// Task 17 removes doubled DLE at 0xC00A7F24 and validates the little-endian
// length and additive checksum. Its 0xD3 branch forwards the bytes after
// four prefix bytes to task 16. The zero prefix is a synthetic choice.
fn frame(body: &str) -> Result<Vec<u8>> {
    let message = sentence(body);
    ensure!(message.len() <= 100, "GPS sentence exceeds guest record");
    let len = u8::try_from(message.len() + 4)?;
    let content = [1, 0xd3, len, 0, 0, 0, 0, 0]
        .into_iter()
        .chain(message.bytes());
    let sum = content
        .clone()
        .fold(16u16, |a, b| a.wrapping_add(u16::from(b)));
    let mut bytes = vec![16];
    for byte in content.chain(sum.to_le_bytes()) {
        bytes.push(byte);
        if byte == 16 {
            bytes.push(byte);
        }
    }
    bytes.extend([16, 3]);
    Ok(bytes)
}

fn sentences(time: &str, date: &str, fix: Option<(i32, i32)>) -> Result<[String; 4]> {
    // 0xC004D084 dispatches the buffered records only upon a GSV record.
    if let Some((lat, lon)) = fix {
        check_fix(lat, lon)?;
        let lat = coordinate(lat, 'N', 'S', 2);
        let lon = coordinate(lon, 'E', 'W', 3);
        Ok([
            format!("GPRMC,{time}.00,A,{lat},{lon},0.0,0.0,{date},,,A"),
            format!("GPGGA,{time}.00,{lat},{lon},1,04,1.0,0.0,M,0.0,M,,"),
            "GPGSA,A,3,01,02,03,04,,,,,,,,,1.5,1.0,1.1".into(),
            "GPGSV,1,1,04,01,40,090,30,02,60,180,35,03,50,270,40,04,70,000,45".into(),
        ])
    } else {
        Ok([
            format!("GPRMC,{time}.00,V,,,,,,,{date},,,N"),
            format!("GPGGA,{time}.00,,,,,0,00,99.9,,,,,,"),
            "GPGSA,A,1,,,,,,,,,,,,,99.9,99.9,99.9".into(),
            "GPGSV,1,1,00,".into(),
        ])
    }
}

fn check_fix(lat: i32, lon: i32) -> Result<()> {
    ensure!(
        lat.unsigned_abs() <= 90_000_000 && lon.unsigned_abs() <= 180_000_000,
        "GPS coordinates out of range"
    );
    Ok(())
}

fn input(cpu: &mut Cpu<'_>, fix: Position) -> Result<()> {
    let (time, date) = crate::rtc::nmea_timestamp(cpu)?;
    for body in sentences(&time, &date, fix)? {
        super::input::feed(cpu, 1, &frame(&body)?)?;
    }
    Ok(())
}

/// Run after the timer and RTC interrupts have returned. The UART IRQ may
/// itself generate work for the serial and DSP drivers.
pub(crate) fn scheduled(cpu: &mut Cpu<'_>) -> Result<()> {
    let state = cpu.get_data_mut();
    if let Some(fix) = state.output.route.remove(&state.devices.ticks) {
        input(cpu, fix)?;
    }
    Ok(())
}

impl Radio {
    /// Send a synthetic stationary fix through UART1. Latitude and longitude
    /// are signed millionths of a degree (north and east positive). NMEA
    /// timestamps reflect the guest clock and time zone. [Read
    /// back](Self::gps_position) the position accepted by the guest.
    ///
    /// ```no_run
    /// # fn demo(radio:&mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.gps_fix(-37_500_000, 151_125_000)?;
    /// assert_eq!(radio.gps_position()?, Some((-37_500_000, 151_125_000)));
    /// radio.gps_lost()?;
    /// assert_eq!(radio.gps_position()?, None);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects out-of-range coordinates, invalid guest dates or an unavailable
    /// [receiver](Self::uart_receive). A transfer can fail partway through.
    pub fn gps_fix(&mut self, latitude_e6: i32, longitude_e6: i32) -> Result<()> {
        input(&mut self.cpu, Some((latitude_e6, longitude_e6)))
    }

    /// Send loss of fix via UART1. The guest can retain the last coordinates
    /// internally, but [the fix](Self::gps_position) becomes unavailable.
    ///
    /// # Errors
    ///
    /// Requires a valid guest clock and an active UART, as for [a
    /// fix](Self::gps_fix).
    pub fn gps_lost(&mut self) -> Result<()> {
        input(&mut self.cpu, None)
    }

    /// Queue a fix at a future guest tick. A second point at the same
    /// delay replaces the first. Pass `None` for a gap in reception.
    /// Each point uses the same guest UART path as [a fix](Self::gps_fix).
    /// A restart clears the route. A snapshot includes the remaining points.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.schedule_gps(50, Some((40_100_000, -76_200_000)))?;
    /// radio.schedule_gps(150, Some((40_101_000, -76_200_000)))?;
    /// radio.schedule_gps(250, None)?;
    /// radio.advance(150)?;
    /// assert_eq!(radio.gps_position()?, Some((40_101_000, -76_200_000)));
    /// radio.cancel_route();
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects invalid coordinates, a zero delay, timer overflow or an
    /// inactive UART. Delivery errors surface while advancing the guest.
    pub fn schedule_gps(&mut self, delay_ticks: u32, fix: Position) -> Result<()> {
        ensure!(super::active(&self.cpu), "GPS requires DSP service");
        ensure!(delay_ticks > 0, "GPS delay must be positive");
        if let Some((lat, lon)) = fix {
            check_fix(lat, lon)?;
        }
        let state = self.cpu.get_data_mut();
        let deadline = state
            .devices
            .ticks
            .checked_add(delay_ticks)
            .context("GPS deadline overflows timer")?;
        let _ = state.output.route.insert(deadline, fix);
        Ok(())
    }

    /// Remaining ticks and fix for each point, earliest first.
    #[must_use]
    pub fn gps_schedule(&self) -> Vec<(u32, Position)> {
        let state = self.cpu.get_data();
        state
            .output
            .route
            .iter()
            .map(|(&at, &fix)| (at - state.devices.ticks, fix))
            .collect()
    }

    /// Clear queued fixes without changing the current position.
    pub fn cancel_route(&mut self) {
        self.cpu.get_data_mut().output.route.clear();
    }

    /// Read a valid fix from the guest's RMC record as signed millionths
    /// of a degree. Rounding through 0.0001 arc minutes can shift the last
    /// digit by one. Returns `None` if there is no valid fix.
    ///
    /// # Errors
    ///
    /// Fails if the guest record is unreadable or out of range.
    pub fn gps_position(&self) -> Result<Option<(i32, i32)>> {
        // The RMC handler at 0xC004D7D2 fills date/time, degrees, minutes
        // and fractional minutes. Flag bits 2 and 3 denote south and west.
        let flags = num(&self.cpu, FIX + 14, 1)?;
        if flags & 3 != 1 {
            return Ok(None);
        }
        let read = |base, negative, limit| -> Result<i32> {
            let degrees = num(&self.cpu, base, 1)?;
            let minutes = num(&self.cpu, base + 1, 1)?;
            let fraction = num(&self.cpu, base + 2, 2)?;
            let value = degrees * 1_000_000 + ((minutes * 10_000 + fraction) * 10 + 3) / 6;
            ensure!(
                minutes < 60 && fraction < 10_000 && value <= limit,
                "invalid guest GPS coordinate"
            );
            let value = i32::try_from(value)?;
            Ok(if flags & negative == 0 { value } else { -value })
        };
        Ok(Some((
            read(FIX + 6, 4, 90_000_000)?,
            read(FIX + 10, 8, 180_000_000)?,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_round_to_four_decimal_minutes() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(coordinate(-75_123_456, 'E', 'W', 3), "07507.4074,W");
        assert_eq!(coordinate(89_999_999, 'N', 'S', 2), "8959.9999,N");
        assert_eq!(coordinate(0, 'N', 'S', 2), "0000.0000,N");
        let [rmc, ..] = sentences("132158", "141226", Some((0, -75_123_456)))?;
        assert!(rmc.contains("07507.4074,W"), "unexpected RMC {rmc}");
        Ok(())
    }

    #[test]
    fn valid_and_void_nmea() -> Result<(), Box<dyn std::error::Error>> {
        let (time, date) = ("132158", "141226");
        let [rmc, ..] = sentences(time, date, Some((-90_000_000, 180_000_000)))?;
        assert_eq!(
            rmc,
            "GPRMC,132158.00,A,9000.0000,S,18000.0000,E,0.0,0.0,141226,,,A"
        );
        let [_, gga, ..] = sentences(time, date, None)?;
        assert!(
            gga.contains("GPGGA,132158.00,,,,,0,00,"),
            "unexpected void fix"
        );
        assert!(
            sentences(time, date, Some((i32::MIN, 0))).is_err(),
            "invalid latitude accepted"
        );
        assert!(
            sentences(time, date, Some((0, 180_000_001))).is_err(),
            "invalid longitude accepted"
        );
        assert_eq!(
            sentence("GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W"),
            "$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n"
        );
        assert!(
            frame("123456")?.starts_with(&[16, 1, 0xd3, 16, 16, 0]),
            "DLE in the length field must be doubled"
        );
        Ok(())
    }
}
