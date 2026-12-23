// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The V1.03 calendar uses six packed BCD registers. Keep them authoritative
//! so edits made by the guest take effect before the next periodic event.

use crate::machine::{Cpu, num, word};
use crate::{Radio, irq};
use anyhow::{Result, ensure};

const RTC: u64 = 0x01c2_3000;
const RUNNING: u64 = RTC + 0x44;
const INTERRUPTS: u64 = RTC + 0x48;
const IRQ: u32 = 19;

/// Simulated timer rate used for desktop pacing and the RTC. This is a
/// model parameter, independent of host scheduling and ARM instruction rate.
pub const TICKS_PER_SECOND: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Calendar {
    year: u8,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

const SEED: Calendar = Calendar {
    year: 26,
    month: 12,
    day: 14,
    hour: 13,
    minute: 21,
    second: 58,
};

impl Calendar {
    const fn days(self) -> u8 {
        match self.month {
            2 if self.year.is_multiple_of(4) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    fn read(cpu: &Cpu<'_>) -> Result<Self> {
        let field = |offset| -> Result<u8> {
            let bcd = u8::try_from(num(cpu, RTC + offset, 4)?)?;
            ensure!(bcd & 15 < 10 && bcd >> 4 < 10, "invalid RTC BCD");
            Ok((bcd >> 4) * 10 + (bcd & 15))
        };
        let date = Self {
            second: field(0)?,
            minute: field(4)?,
            hour: field(8)?,
            day: field(12)?,
            month: field(16)?,
            year: field(20)?,
        };
        date.checked()
    }

    fn checked(self) -> Result<Self> {
        ensure!(
            (1..=12).contains(&self.month)
                && (1..=self.days()).contains(&self.day)
                && self.hour < 24
                && self.minute < 60
                && self.second < 60,
            "invalid RTC date or time"
        );
        Ok(self)
    }

    fn parse(value: &str) -> Result<Self> {
        let bytes: &[u8; 19] = value
            .as_bytes()
            .try_into()
            .map_err(|_| anyhow::anyhow!("expected YYYY-MM-DDTHH:MM:SS"))?;
        ensure!(
            &bytes[..2] == b"20"
                && bytes[4] == b'-'
                && bytes[7] == b'-'
                && matches!(bytes[10], b'T' | b' ')
                && bytes[13] == b':'
                && bytes[16] == b':',
            "expected YYYY-MM-DDTHH:MM:SS in 2000–2099"
        );
        let field = |[a, b]: [u8; 2]| -> Result<u8> {
            ensure!(
                a.is_ascii_digit() && b.is_ascii_digit(),
                "expected decimal RTC digits"
            );
            Ok((a - b'0') * 10 + (b - b'0'))
        };
        Self {
            year: field([bytes[2], bytes[3]])?,
            month: field([bytes[5], bytes[6]])?,
            day: field([bytes[8], bytes[9]])?,
            hour: field([bytes[11], bytes[12]])?,
            minute: field([bytes[14], bytes[15]])?,
            second: field([bytes[17], bytes[18]])?,
        }
        .checked()
    }

    fn write(self, cpu: &mut Cpu<'_>) -> Result<()> {
        let fields = [
            self.second,
            self.minute,
            self.hour,
            self.day,
            self.month,
            self.year,
        ];
        for (offset, value) in (0..).step_by(4).zip(fields) {
            word(
                cpu,
                RTC + offset,
                u32::from(((value / 10) << 4) | (value % 10)),
            )?;
        }
        Ok(())
    }

    // Return the largest boundary crossed, matching the low two bits of
    // the RTC periodic interrupt selector (second, minute, hour, day).
    const fn next_second(&mut self) -> u32 {
        self.second += 1;
        if self.second < 60 {
            return 0;
        }
        self.second = 0;
        self.minute += 1;
        if self.minute < 60 {
            return 1;
        }
        self.minute = 0;
        self.hour += 1;
        if self.hour < 24 {
            return 2;
        }
        self.hour = 0;
        self.next_day();
        3
    }

    const fn next_day(&mut self) {
        self.day += 1;
        if self.day > self.days() {
            self.day = 1;
            self.month += 1;
            if self.month > 12 {
                self.month = 1;
                self.year = (self.year + 1) % 100;
            }
        }
    }

    // Invert the V1.03 UTC-to-local table at 0xC004DF84. Config byte
    // 0x1083 is a quarter-hour index from UTC-14 to UTC+14. Stock falls
    // back to index 56 (UTC) for an invalid setting at 0xC00271A8.
    fn utc(mut self, zone: u8) -> Result<Self> {
        let zone = if zone <= 112 { zone } else { 56 };
        let minutes =
            i16::from(self.hour) * 60 + i16::from(self.minute) + (56 - i16::from(zone)) * 15;
        if minutes < 0 {
            if self.day == 1 {
                if self.month == 1 {
                    self.year = (self.year + 99) % 100;
                    self.month = 12;
                } else {
                    self.month -= 1;
                }
                self.day = self.days();
            } else {
                self.day -= 1;
            }
        } else if minutes >= 1440 {
            self.next_day();
        }
        self.hour = u8::try_from(minutes.rem_euclid(1440) / 60)?;
        self.minute = u8::try_from(minutes.rem_euclid(60))?;
        Ok(self)
    }
}

pub(crate) fn nmea_timestamp(cpu: &Cpu<'_>) -> Result<(String, String)> {
    let zone = num(cpu, 0xc0c0_1083, 1)?.try_into()?;
    let Calendar {
        year,
        month,
        day,
        hour,
        minute,
        second,
    } = Calendar::read(cpu)?.utc(zone)?;
    Ok((
        format!("{hour:02}{minute:02}{second:02}"),
        format!("{day:02}{month:02}{year:02}"),
    ))
}

#[derive(Clone, Copy)]
pub(crate) struct Clock {
    value: Calendar,
    phase: Option<u32>,
}

pub(crate) fn initialize(cpu: &mut Cpu<'_>) -> Result<()> {
    word(cpu, RUNNING, 2)?;
    SEED.write(cpu)
}

pub(crate) fn tick(cpu: &mut Cpu<'_>) -> Result<()> {
    let Some(phase) = cpu.get_data_mut().devices.rtc_phase.as_mut() else {
        return Ok(());
    };
    *phase += 1;
    if *phase < TICKS_PER_SECOND {
        return Ok(());
    }
    *phase = 0;
    let mut date = Calendar::read(cpu)?;
    let boundary = date.next_second();
    date.write(cpu)?;
    let mode = num(cpu, INTERRUPTS, 4)?;
    if mode & 4 != 0 && boundary >= (mode & 3) {
        irq::deliver(cpu, IRQ)?;
    }
    Ok(())
}

impl Radio {
    /// Advance the real-time clock with guest ticks, including ticks during
    /// a key hold. Start frozen for reproducible scripts. This never reads
    /// the host date or advances the guest on a background thread.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.set_clock_running(true);
    /// radio.advance(200)?;
    /// assert_eq!(radio.rtc_time()?, "2026-12-14 13:22:00");
    /// # Ok(()) }
    /// ```
    pub fn set_clock_running(&mut self, running: bool) {
        let phase = &mut self.cpu.get_data_mut().devices.rtc_phase;
        if running != phase.is_some() {
            *phase = running.then_some(0);
        }
    }

    /// Read the guest calendar as `YYYY-MM-DD HH:MM:SS` in the modeled
    /// 2000–2099 century. No time zone conversion is applied.
    ///
    /// # Errors
    ///
    /// Rejects invalid BCD fields or a date outside the calendar.
    pub fn rtc_time(&self) -> Result<String> {
        let Calendar {
            year,
            month,
            day,
            hour,
            minute,
            second,
        } = Calendar::read(&self.cpu)?;
        Ok(format!(
            "20{year:02}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
        ))
    }

    /// Check a [calendar input](Self::set_rtc_time) before starting a replay.
    ///
    /// # Errors
    ///
    /// Rejects invalid times or dates outside 2000–2099.
    pub fn validate_rtc_time(value: &str) -> Result<()> {
        Calendar::parse(value).map(drop)
    }

    /// Set the guest calendar directly at Home. Use local time as
    /// `YYYY-MM-DDTHH:MM:SS` or the form returned by [`Self::rtc_time`].
    /// The phase restarts at a whole second. A frozen clock stays frozen.
    ///
    /// ```no_run
    /// # fn sample(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.set_rtc_time("2028-02-28T23:59:59")?;
    /// radio.set_clock_running(true);
    /// radio.advance(100)?;
    /// assert_eq!(radio.rtc_time()?, "2028-02-29 00:00:00");
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects invalid dates, times outside 2000–2099 and edits away
    /// from Home. A guest fault can occur after writing the calendar.
    pub fn set_rtc_time(&mut self, value: &str) -> Result<()> {
        let date = Calendar::parse(value)?;
        ensure!(
            crate::display::navigation(&self.cpu)?.0 == crate::View::Home,
            "return Home to set the RTC"
        );
        date.write(&mut self.cpu)?;
        if let Some(phase) = self.cpu.get_data_mut().devices.rtc_phase.as_mut() {
            *phase = 0;
        }
        irq::deliver(&mut self.cpu, IRQ)
    }

    pub(crate) fn clock(&self) -> Result<Clock> {
        Ok(Clock {
            value: Calendar::read(&self.cpu)?,
            phase: self.cpu.get_data().devices.rtc_phase,
        })
    }

    pub(crate) fn restore_clock(&mut self, clock: Clock) -> Result<()> {
        if clock.phase.is_some() || clock.value != SEED {
            clock.value.write(&mut self.cpu)?;
            self.cpu.get_data_mut().devices.rtc_phase = clock.phase;
            // Startup drew Home using the seed clock. Ask the registered
            // firmware handler to refresh its cached date and LCD.
            irq::deliver(&mut self.cpu, IRQ)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DspMode;
    use std::{env, path::PathBuf};

    #[test]
    fn validate_clock_before_guest_start() -> Result<(), Box<dyn std::error::Error>> {
        for invalid in [
            "1999-12-31T23:59:59",
            "2023-02-29T23:59:59",
            "2024-04-31T23:59:59",
            "2024-12-31T24:00:00",
            "2024-12-31T23:00:60",
            "2024-1-1",
            "2024-01-01T+1:00:00",
        ] {
            assert!(
                Radio::validate_rtc_time(invalid).is_err(),
                "accepted {invalid}"
            );
        }
        assert_eq!(Calendar::parse("2026-12-14 13:21:58")?, SEED);
        Ok(Radio::validate_rtc_time("2000-02-29T12:00:00")?)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn frozen_and_running_dates_survive_restarts() -> Result<(), Box<dyn std::error::Error>> {
        let stock = PathBuf::from(
            env::var_os("THD75_SECTIONS").ok_or_else(|| anyhow::anyhow!("set THD75_SECTIONS"))?,
        );
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = Radio::open(&stock, boot.as_deref(), None, DspMode::Reply, None)?;
        let initial = radio.frame_digest()?;
        radio.set_rtc_time("2028-02-28T23:59:59")?;
        assert_ne!(initial, radio.frame_digest()?);
        radio.advance(100)?;
        radio.reload()?;
        assert_eq!(radio.rtc_time()?, "2028-02-28 23:59:59");
        radio.set_clock_running(true);
        radio.advance(100)?;
        assert_eq!(radio.rtc_time()?, "2028-02-29 00:00:00");
        radio.set_power_inputs(120, 90, 35)?;
        radio.set_battery_sample(121)?;
        assert_eq!(radio.power_samples()?, [121, 90, 35]);
        radio.power_cycle()?;
        assert_eq!(radio.power_samples()?, [121, 90, 35]);
        assert_eq!(radio.rtc_time()?, "2028-02-29 00:00:01");
        radio.reload()?;
        assert_eq!(radio.power_samples()?, [0, 0, 0]);
        Ok(())
    }

    #[test]
    fn gps_clock_uses_quarter_hours_across_date_boundaries()
    -> Result<(), Box<dyn std::error::Error>> {
        let leap = Calendar {
            year: 24,
            month: 3,
            day: 1,
            hour: 0,
            minute: 0,
            second: 12,
        };
        assert_eq!(
            leap.utc(57)?,
            Calendar {
                month: 2,
                day: 29,
                hour: 23,
                minute: 45,
                ..leap
            }
        );
        let jan = Calendar {
            year: 0,
            month: 1,
            ..leap
        };
        let dec = Calendar {
            year: 99,
            month: 12,
            day: 31,
            hour: 10,
            ..jan
        };
        assert_eq!(jan.utc(112)?, dec);
        assert_eq!(dec.utc(0)?, jan);
        assert_eq!(jan.utc(255)?, jan);
        Ok(())
    }

    #[test]
    fn calendar_boundaries() -> Result<(), Box<dyn std::error::Error>> {
        for (year, month, day, next) in [
            (0, 2, 28, (0, 2, 29)),
            (24, 2, 29, (24, 3, 1)),
            (25, 2, 28, (25, 3, 1)),
            (26, 4, 30, (26, 5, 1)),
            (99, 12, 31, (0, 1, 1)),
        ] {
            let mut date = Calendar {
                year,
                month,
                day,
                hour: 23,
                minute: 59,
                second: 59,
            };
            assert_eq!(date.next_second(), 3);
            assert_eq!((date.year, date.month, date.day), next);
            assert_eq!((date.hour, date.minute, date.second), (0, 0, 0));
            let utc = date.utc(56)?;
            assert_eq!(utc, date, "UTC conversion changed boundary date");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires V1.03 sections"]
    fn minute_interrupt_redraws_home() -> Result<(), Box<dyn std::error::Error>> {
        let stock = PathBuf::from(
            env::var_os("THD75_SECTIONS").ok_or_else(|| anyhow::anyhow!("set THD75_SECTIONS"))?,
        );
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = Radio::open(&stock, boot.as_deref(), None, DspMode::Reply, None)?;
        let home = radio.frame_digest()?;
        radio.set_clock_running(true);
        radio.advance(199)?;
        assert_eq!(home, radio.frame_digest()?);
        assert_eq!(radio.rtc_time()?, "2026-12-14 13:21:59");
        radio.advance(1)?;
        let next = radio.frame_digest()?;
        assert_ne!(next, home);
        assert_eq!(radio.cpu.get_data().devices.irq_counts.get(&IRQ), Some(&1));
        assert_eq!(radio.rtc_time()?, "2026-12-14 13:22:00");
        radio.advance(67)?;
        radio.reload()?;
        assert_eq!(radio.frame_digest()?, next);
        radio.advance(33)?;
        assert_eq!(radio.rtc_time()?, "2026-12-14 13:22:01");
        Ok(())
    }
}
