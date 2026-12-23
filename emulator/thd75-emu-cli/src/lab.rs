// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Local receive schedule and synthetic GPS input.

use anyhow::{Context as _, Result, ensure};
use thd75_emu::{AprsMessage, AprsReport, DspMode, DstarReport, Radio, Station};

pub(super) const USAGE: &str =
    "Lab: after:TICKS:HZ:LEVEL  cancel-schedule  battery:RAW  gps:LAT_E6:LON_E6  gps-lost  lab
     station:TICKS:HZ:LEVEL:TONE:NAME  (off, c8, d0)  waypoint:TICKS:LAT_E6:LON_E6
     waypoint:TICKS:lost  cancel-route  aprs:SOURCE:LAT_E6:LON_E6
     aprs:SOURCE:move:LAT_E6:LON_E6:COURSE:KNOTS  aprs:SOURCE:object:LAT_E6:LON_E6:NAME
     aprs:SOURCE:weather:LAT_E6:LON_E6:TEMP_F:DIR:MPH:GUST_MPH
     aprs:SOURCE:message:TO:ID:TEXT  aprs:SOURCE:ack:TO:ID
     aprs:SOURCE:telemetry:SEQ:A1:A2:A3:A4:A5:BITS
     aprs-history  expect:aprs-station:ROW:NAME  expect:aprs-message:ROW:SOURCE:ID:TEXT
     dstar:BAND:SOURCE:SUFFIX:TEXT  serial-peer";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    Read,
    Schedule(u32, u32, u8),
    Station(u32, Station),
    Waypoint(u32, Option<(i32, i32)>),
    CancelRoute,
    CancelSchedule,
    Battery(u8),
    SerialPeer,
    Gps(i32, i32),
    Lost,
    Aprs(AprsReport),
    Dstar(DstarReport),
    History,
    CheckStation(usize, String),
    CheckMessage(usize, AprsMessage),
}

impl Action {
    pub(super) fn parse(name: &str) -> Option<Result<Self>> {
        match name {
            "aprs-history" => return Some(Ok(Self::History)),
            "lab" => return Some(Ok(Self::Read)),
            "serial-peer" => return Some(Ok(Self::SerialPeer)),
            "cancel-schedule" => return Some(Ok(Self::CancelSchedule)),
            "cancel-route" => return Some(Ok(Self::CancelRoute)),
            "gps-lost" => return Some(Ok(Self::Lost)),
            _ => {}
        }
        let (kind, fields) = name.split_once(':')?;
        match kind {
            "aprs" => Some(name.parse().map(Self::Aprs)),
            "dstar" => Some(name.parse().map(Self::Dstar)),
            "expect" => fields.strip_prefix("aprs-").map(Self::check),
            "station" => Some(Self::station(fields)),
            "waypoint" => Some(Self::waypoint(fields)),
            "after" => Some(Self::schedule(fields)),
            "battery" => Some(
                fields
                    .parse::<u8>()
                    .map(Self::Battery)
                    .context("expected battery sample 0–255"),
            ),
            "gps" => Some(Self::coordinates(fields).map(|(lat, lon)| Self::Gps(lat, lon))),
            _ => None,
        }
    }

    fn check(fields: &str) -> Result<Self> {
        let (kind, rest) = fields.split_once(':').context("missing APRS row")?;
        let (row, value) = rest
            .split_once(':')
            .context("missing expected APRS fields")?;
        let row = row.parse::<usize>()?;
        ensure!((1..=100).contains(&row), "expected APRS row 1–100");
        match kind {
            "station" => {
                ensure!(
                    (1..=9).contains(&value.len())
                        && value.bytes().all(|b| (32..=126).contains(&b))
                        && value.trim() == value,
                    "expected a station name of 1–9 printable ASCII characters"
                );
                Ok(Self::CheckStation(row, value.into()))
            }
            "message" => {
                let (source, rest) = value.split_once(':').context("expected SOURCE:ID:TEXT")?;
                let (id, text) = rest.split_once(':').context("expected ID:TEXT")?;
                Radio::validate_aprs_source(source)?;
                ensure!(
                    id.len() <= 5 && id.bytes().all(|b| b.is_ascii_alphanumeric()),
                    "invalid APRS message ID"
                );
                ensure!(
                    (1..=67).contains(&text.len())
                        && text.bytes().all(|b| (32..=126).contains(&b))
                        && text.trim() == text,
                    "invalid APRS message text"
                );
                Ok(Self::CheckMessage(
                    row,
                    AprsMessage {
                        source: source.into(),
                        id: id.into(),
                        text: text.into(),
                    },
                ))
            }
            _ => anyhow::bail!("expected aprs-station or aprs-message"),
        }
    }

    fn timed(text: &str) -> Result<(u32, &str)> {
        let (delay, rest) = text
            .split_once(':')
            .context("expected TICKS and event data")?;
        let delay = delay.parse()?;
        ensure!(delay > 0, "delay must be positive");
        Ok((delay, rest))
    }

    fn station(text: &str) -> Result<Self> {
        let (delay, fields) = Self::timed(text)?;
        let mut fields = fields.splitn(4, ':');
        let station = Station {
            hz: fields.next().context("missing frequency in Hz")?.parse()?,
            level: fields.next().context("missing signal level")?.parse()?,
            tone: fields.next().context("missing station tone")?.parse()?,
            name: fields
                .next()
                .context("expected station:TICKS:HZ:LEVEL:TONE:NAME")?
                .into(),
        };
        station.validate()?;
        Ok(Self::Station(delay, station))
    }

    fn waypoint(text: &str) -> Result<Self> {
        let (delay, point) = Self::timed(text)?;
        let fix = if point == "lost" {
            None
        } else {
            Some(Self::coordinates(point)?)
        };
        Ok(Self::Waypoint(delay, fix))
    }

    fn schedule(text: &str) -> Result<Self> {
        let (delay, rest) = Self::timed(text)?;
        let (hz, level) = rest
            .split_once(':')
            .context("expected after:TICKS:HZ:LEVEL")?;
        let hz = hz.parse()?;
        ensure!(hz > 0, "frequency must be positive");
        Ok(Self::Schedule(delay, hz, level.parse()?))
    }

    fn coordinates(text: &str) -> Result<(i32, i32)> {
        let (lat, lon) = text.split_once(':').context("expected gps:LAT_E6:LON_E6")?;
        let lat = lat.parse::<i32>()?;
        let lon = lon.parse::<i32>()?;
        ensure!(
            lat.unsigned_abs() <= 90_000_000 && lon.unsigned_abs() <= 180_000_000,
            "expected GPS coordinates in signed millionths of a degree"
        );
        Ok((lat, lon))
    }

    pub(super) fn apply(self, radio: &mut Radio) -> Result<()> {
        match self {
            Self::SerialPeer => radio.connect_virtual_peer(),
            Self::Schedule(ticks, hz, level) => radio.schedule_signal(ticks, hz, level),
            Self::Station(delay, station) => radio.schedule_station(delay, station),
            Self::Waypoint(delay, fix) => radio.schedule_gps(delay, fix),
            Self::CancelRoute => {
                radio.cancel_route();
                Ok(())
            }
            Self::CancelSchedule => {
                radio.cancel_schedule();
                Ok(())
            }
            Self::Gps(lat, lon) => radio.gps_fix(lat, lon),
            Self::Lost => radio.gps_lost(),
            Self::Aprs(report) => report.receive_for(&mut [radio]),
            Self::Dstar(report) => report.receive_for(&mut [radio]),
            Self::History => {
                for (i, name) in radio.aprs_station_list()?.iter().enumerate() {
                    eprintln!("Station {:3}  {name}", i + 1);
                }
                for (i, message) in radio.aprs_message_list()?.iter().enumerate() {
                    let AprsMessage { source, id, text } = message;
                    eprintln!("Message {:3}  {source}  {id}  {text}", i + 1);
                }
                Ok(())
            }
            Self::CheckStation(row, expected) => {
                let history = radio.aprs_station_list()?;
                let actual = history.get(row - 1);
                ensure!(
                    actual == Some(&expected),
                    "expected APRS station {row} {expected:?}, got {actual:?}"
                );
                Ok(())
            }
            Self::CheckMessage(row, expected) => {
                let history = radio.aprs_message_list()?;
                let actual = history.get(row - 1);
                ensure!(
                    actual == Some(&expected),
                    "expected APRS message {row} {expected:?}, got {actual:?}"
                );
                Ok(())
            }
            Self::Battery(raw) => radio.set_battery_sample(raw),
            Self::Read => {
                let t = radio.telemetry();
                eprintln!("{}", super::startup_status(radio));
                eprintln!(
                    "Tick {}  ADC battery {}  meters {:?}  UART1 RX {} bytes  DSP 0x90 {:?}",
                    t.ticks,
                    radio.battery_sample()?,
                    radio.meter_samples()?,
                    t.uart_received[1],
                    t.dsp_last_status
                );
                eprintln!(
                    "GPS (millionths) {:?}  DSP receive tone requests (mode, code) {:?}",
                    radio.gps_position()?,
                    radio.dsp_tone_requests()?
                );
                eprintln!("Tone gates A/B {:?}", radio.tone_matches()?);
                if radio.dsp_mode() == DspMode::Reply {
                    eprintln!(
                        "Simulated report injection  APRS ready {}  D-STAR A/B ready {:?}",
                        radio.aprs_ready()?,
                        radio.dstar_ready()?
                    );
                }
                for (delay, fix) in radio.gps_schedule() {
                    eprintln!("  +{delay} ticks  GPS {fix:?}");
                }
                for (delay, station) in radio
                    .stations()
                    .into_iter()
                    .map(|s| (0, s))
                    .chain(radio.station_schedule())
                {
                    let Station {
                        hz,
                        level,
                        tone,
                        name,
                    } = station;
                    eprintln!("  +{delay} ticks  {hz} Hz  level {level}  {tone}  {name}");
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_are_validated_before_execution() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            Action::parse("after:12:144012500:0").transpose()?,
            Some(Action::Schedule(12, 144_012_500, 0))
        );
        assert_eq!(
            Action::parse("gps:-90000000:180000000").transpose()?,
            Some(Action::Gps(-90_000_000, 180_000_000))
        );
        assert_eq!(
            Action::parse("waypoint:123:lost").transpose()?,
            Some(Action::Waypoint(123, None))
        );
        assert_eq!(
            Action::parse("station:2:144000000:128:c8:Blue Ridge").transpose()?,
            Some(Action::Station(
                2,
                Station {
                    hz: 144_000_000,
                    level: 128,
                    tone: thd75_emu::Tone::Ctcss(8),
                    name: "Blue Ridge".into(),
                }
            ))
        );
        for text in [
            "expect:aprs-station:0:N0CALL",
            "expect:aprs-station:101:N0CALL",
            "expect:aprs-station:1:",
            "expect:aprs-message:2:N0CALL:15",
            "expect:aprs-message:2:N0CALL:15:",
            "aprs::1:1",
            "aprs:N0CALL:-90000001:1",
            "aprs:Test:1:1",
            "station:0:144000000:4:off:X",
            "station:1:144000000:4:d256:X",
            "station:1:144000000:4:c8",
            "waypoint:1:-90000001:1",
            "waypoint:0:lost",
            "after:0:1:1",
            "after:4:0:1",
            "after:5:1:256",
            "after:5:2",
            "gps:90000001:0",
            "gps:0:-180000001",
            "battery:256",
            "battery:-1",
        ] {
            assert!(Action::parse(text).transpose().is_err(), "{text}");
        }
        Ok(())
    }
}
