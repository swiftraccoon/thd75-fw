// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Try ordinary guest inputs against one operating-screen capture. Every
//! candidate is a complete firmware-rendered frame, including the clock.

use anyhow::{Context as _, Result, ensure};
use thd75_emu::{Radio, View};

enum Input {
    Clock(String),
    Battery(u8),
    Carrier(u32, u8),
}

impl Input {
    fn apply(&self, radio: &mut Radio) -> Result<()> {
        match self {
            Self::Clock(time) => radio.set_rtc_time(time),
            Self::Battery(value) => radio.set_battery_sample(*value),
            Self::Carrier(hz, level) => radio.set_signal(*hz, *level),
        }
    }

    fn action(&self) -> String {
        match self {
            Self::Clock(time) => format!("rtc:{time}"),
            Self::Battery(value) => format!("battery:{value}"),
            Self::Carrier(hz, level) => format!("signal-hz:{hz}:{level}"),
        }
    }
}

fn difference(radio: &Radio, reference: &[u8]) -> Result<usize> {
    let screen = radio.screen()?;
    ensure!(
        screen.state == View::Home,
        "return Home before comparing operating conditions"
    );
    ensure!(
        reference.len() == screen.rgb.len(),
        "invalid reference size"
    );
    Ok(screen
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .zip(reference.as_chunks::<3>().0)
        .filter(|(a, b)| a != b)
        .count())
}

struct Search<'a> {
    reference: &'a [u8],
    best: usize,
    actions: Vec<Input>,
}

impl Search<'_> {
    fn try_inputs(&mut self, radio: &mut Radio, inputs: impl Iterator<Item = Input>) -> Result<()> {
        if self.best == 0 {
            return Ok(());
        }
        let start = radio.snapshot()?;
        let mut choice = None;
        for input in inputs {
            // RTC writes replace the previous time without ticking. ADC
            // inputs advance the guest and depend on its filter history.
            if !matches!(input, Input::Clock(_)) {
                radio.rewind(&start)?;
            }
            input.apply(radio)?;
            let count = difference(radio, self.reference)?;
            if count < self.best {
                self.best = count;
                choice = Some(input);
                if count == 0 {
                    break;
                }
            }
        }
        radio.rewind(&start)?;
        if let Some(input) = choice {
            input.apply(radio)?;
            ensure!(
                difference(radio, self.reference)? == self.best,
                "could not reproduce candidate"
            );
            if matches!(input, Input::Clock(_)) {
                self.actions.clear();
            }
            self.actions.push(input);
        }
        Ok(())
    }

    fn time(&mut self, radio: &mut Radio) -> Result<()> {
        // Test hours, then minutes with the winning hour. Let the guest
        // choose glyphs, time format and placement for this configuration.
        let current = radio.rtc_time()?;
        let (date, time) = current.split_once(' ').context("missing RTC date")?;
        let (_, tail) = time.split_once(':').context("missing RTC minute")?;
        self.try_inputs(
            radio,
            (0..24).map(|h| Input::Clock(format!("{date}T{h:02}:{tail}"))),
        )?;
        let current = radio.rtc_time()?.replace(' ', "T");
        let (hour, _) = current.split_once(':').context("missing RTC hour")?;
        self.try_inputs(
            radio,
            (0..60).map(|m| Input::Clock(format!("{hour}:{m:02}:00"))),
        )
    }
}

fn suffix(radio: &mut Radio, reference: &[u8]) -> Result<String> {
    let initial = difference(radio, reference)?;
    ensure!(
        radio.signal_schedule().is_empty()
            && radio.gps_schedule().is_empty()
            && radio.scan_modes()? == [0; 2]
            && !radio.priority_enabled()?,
        "stop scans and cancel scheduled inputs before matching Home"
    );
    let mut search = Search {
        reference,
        best: initial,
        actions: Vec::new(),
    };
    search.time(radio)?;
    search.try_inputs(
        radio,
        [105, 106, 108, 115, 120].into_iter().map(Input::Battery),
    )?;
    // Include weak signals for open squelch and points on both sides
    // of the stock meter transitions. Preserve user-supplied stations.
    let mut frequencies = radio.receiver_frequencies()?;
    if radio.active_band()? == 'B' {
        frequencies.reverse();
    }
    for hz in frequencies {
        if hz != 0 && !radio.signals().contains_key(&hz) {
            search.try_inputs(
                radio,
                [20, 25, 31, 36, 40, 45, 56, 64, 70, 75, 79, 86, 100, 128]
                    .into_iter()
                    .map(|n| Input::Carrier(hz, n)),
            )?;
        }
    }
    println!("Home differences {initial} → {} pixels", search.best);
    Ok(search
        .actions
        .iter()
        .map(Input::action)
        .collect::<Vec<_>>()
        .join(" "))
}

pub(super) fn fit(radio: &mut Radio, reference: &[u8]) -> Result<()> {
    let actions = suffix(radio, reference)?;
    if !actions.is_empty() {
        println!("Replay suffix   {actions}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, path::PathBuf};
    use thd75_emu::{DspMode, Key};

    #[test]
    #[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
    fn fit_reproduces_a_guest_frame_without_ignoring_any_pixels()
    -> Result<(), Box<dyn std::error::Error>> {
        Ok(fit_guest_frame(DspMode::Reply)?)
    }

    #[test]
    #[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
    fn firmware_dsp_home_match_restores_filter_state_between_trials()
    -> Result<(), Box<dyn std::error::Error>> {
        Ok(fit_guest_frame(DspMode::Firmware)?)
    }

    fn fit_guest_frame(mode: DspMode) -> Result<()> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        let mut radio = Radio::open(&dir, boot.as_deref(), None, mode, None)?;
        let start = radio.snapshot()?;
        radio.set_rtc_time("2026-01-01T23:59:00")?;
        radio.set_battery_sample(120)?;
        radio.set_signal(radio.frequency_hz()?, 128)?;
        let mut reference = radio.screen()?.rgb;
        radio.rewind(&start)?;
        drop(start);
        let actions = suffix(&mut radio, &reference)?;
        assert_eq!(difference(&radio, &reference)?, 0);
        assert_eq!(actions.matches("rtc:").count(), 1);
        assert!(actions.contains("T23:59:00"), "hour and minute both change");
        drop(radio);
        let mut radio = Radio::open(&dir, boot.as_deref(), None, mode, None)?;
        let options = crate::parse(
            actions
                .split_ascii_whitespace()
                .map(std::ffi::OsString::from),
        )?;
        let mut session = crate::Session::new(&dir, &options);
        crate::script(&mut radio, &options, &mut session)?;
        assert_eq!(difference(&radio, &reference)?, 0);
        *reference.last_mut().context("missing pixel")? ^= 8;
        assert_eq!(difference(&radio, &reference)?, 1);
        radio.press(Key::Menu)?;
        assert!(fit(&mut radio, &reference).is_err(), "requires Home");
        Ok(())
    }
}
