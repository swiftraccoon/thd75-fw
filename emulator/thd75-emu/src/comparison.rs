// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Observable differences between two independent emulated radios.

use crate::{HEIGHT, Radio, Screen, View, WIDTH};
use anyhow::{Result, ensure};

/// Differences at one point in a paired run. These cover user-visible
/// state and peripheral activity, not every register and byte of RAM.
#[derive(Debug, PartialEq, Eq)]
pub struct Comparison {
    /// Number of changed RGB pixels, regardless of other state.
    pub pixels: usize,
    /// Whether the virtual cards differ, including FAT metadata.
    pub sd_changed: bool,
    /// Inclusive pixel bounds and any other differences. Empty for a match.
    pub changes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Changes {
    pixels: usize,
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Changes {
    fn description(&self) -> Option<String> {
        (self.pixels > 0).then(|| {
            format!(
                "{} pixels at ({},{})..({},{})",
                self.pixels, self.left, self.top, self.right, self.bottom
            )
        })
    }
}

fn difference(stock: &[u8], edited: &[u8]) -> Result<Changes> {
    ensure!(
        stock.len() == edited.len() && stock.len().is_multiple_of(3),
        "invalid LCD dimensions"
    );
    let mut changes = Changes {
        pixels: 0,
        left: WIDTH,
        top: HEIGHT,
        right: 0,
        bottom: 0,
    };
    for (index, (a, b)) in stock
        .as_chunks::<3>()
        .0
        .iter()
        .zip(edited.as_chunks::<3>().0.iter())
        .enumerate()
    {
        if a != b {
            let (x, y) = (index % WIDTH, index / WIDTH);
            changes.pixels += 1;
            changes.left = changes.left.min(x);
            changes.right = changes.right.max(x);
            changes.top = changes.top.min(y);
            changes.bottom = changes.bottom.max(y);
        }
    }
    Ok(changes)
}

fn location(screen: &Screen) -> String {
    format!(
        "{:?} {} enter={}",
        screen.state,
        screen.code.as_deref().unwrap_or("-"),
        u8::from(screen.can_enter)
    )
}

fn tuning(radio: &Radio, screen: &Screen) -> Result<Option<(char, u32, Option<u16>)>> {
    if screen.state != View::Home {
        return Ok(None);
    }
    Ok(Some((
        radio.active_band()?,
        radio.frequency_hz()?,
        radio.memory_channel()?,
    )))
}

impl Screen {
    /// Compare two top-down 240 × 180 RGB8 frames. Returns the number of
    /// changed pixels and inclusive coordinates, or None for a match.
    ///
    /// # Errors
    /// Rejects incorrectly sized frames.
    pub fn pixel_difference(a: &[u8], b: &[u8]) -> Result<Option<String>> {
        ensure!(a.len() == WIDTH * HEIGHT * 3, "invalid LCD dimensions");
        Ok(difference(a, b)?.description())
    }
}

impl Radio {
    /// Compare the stock guest to an edited build at the same input step.
    /// Pass each guest's current screen to avoid a second LCD read.
    ///
    /// ```no_run
    /// use thd75_emu::{CatalogPatch, DspMode, Key, Radio};
    /// # fn preview(source: &std::path::Path) -> anyhow::Result<()> {
    /// let mut stock = Radio::open(source, None, None, DspMode::Reply, None)?;
    /// let mut edited = CatalogPatch::Orange.open(source, None, DspMode::Reply, None, 0)?;
    /// for guest in [&mut stock, &mut edited] {
    ///     guest.select_menu("906")?;
    ///     guest.press(Key::Enter)?;
    /// }
    /// let delta = stock.compare(&stock.screen()?, &edited, &edited.screen()?)?;
    /// assert!(delta.pixels > 0);
    /// assert!(!delta.sd_changed);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns errors for invalid display dimensions or inaccessible guest state.
    pub fn compare(&self, a: &Screen, patched: &Self, b: &Screen) -> Result<Comparison> {
        let stock = self;
        ensure!(a.rgb.len() == WIDTH * HEIGHT * 3, "invalid LCD dimensions");
        let delta = difference(&a.rgb, &b.rgb)?;
        let mut changes = Vec::new();
        if let Some(description) = delta.description() {
            changes.push(description);
        }
        if location(a) != location(b) {
            changes.push(format!("navigation {} -> {}", location(a), location(b)));
        }
        let before = tuning(stock, a)?;
        let after = tuning(patched, b)?;
        if before != after {
            changes.push(format!("tuning {before:?} -> {after:?}"));
        }
        if stock.receiver_frequencies()? != patched.receiver_frequencies()?
            || stock.squelch_open()? != patched.squelch_open()?
            || stock.scan_modes()? != patched.scan_modes()?
            || stock.signal_levels()? != patched.signal_levels()?
        {
            changes.push("reception".into());
        }
        if stock.meter_samples()? != patched.meter_samples()?
            || stock.power_samples()? != patched.power_samples()?
        {
            changes.push("ADC samples".into());
        }
        if stock.dsp_tone_requests()? != patched.dsp_tone_requests()? {
            changes.push("DSP tone requests".into());
        }
        if stock.tone_matches()? != patched.tone_matches()? {
            changes.push("tone gates".into());
        }
        if stock.gps_position()? != patched.gps_position()? {
            changes.push("GPS position".into());
        }
        if stock.telemetry() != patched.telemetry() {
            changes.push(format!(
                "peripherals {:?} -> {:?}",
                stock.telemetry(),
                patched.telemetry()
            ));
        }
        for port in 0..=1 {
            if stock.uart_digest(port)? != patched.uart_digest(port)? {
                changes.push(format!("UART{port} TX"));
            }
        }
        let (nor, sd) = stock.same_storage(patched);
        if !nor {
            changes.push("settings".into());
        }
        if !sd {
            changes.push("SD".into());
        }
        let (first, second) = (stock.rtc_time()?, patched.rtc_time()?);
        if first != second {
            changes.push(format!("clock {first} -> {second}"));
        }

        Ok(Comparison {
            pixels: delta.pixels,
            sd_changed: !sd,
            changes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_pixels_and_reports_inclusive_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let frame = [0; WIDTH * 6];
        let mut edited = frame;
        assert_eq!(difference(&frame, &edited)?.pixels, 0);
        edited[12..15].fill(1);
        edited[WIDTH * 3 + 1] = 2;
        assert_eq!(
            difference(&frame, &edited)?,
            Changes {
                pixels: 2,
                left: 0,
                top: 0,
                right: 4,
                bottom: 1
            }
        );
        assert!(difference(&frame, &[]).is_err());
        Ok(())
    }
}
