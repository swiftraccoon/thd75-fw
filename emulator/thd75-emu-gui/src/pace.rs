// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Schedule small, bounded bursts of guest idle time. A suspended window
//! never accumulates an unbounded backlog or blocks the next key press.

use std::time::{Duration, Instant};

use eframe::egui::Context;
use thd75_emu::TICKS_PER_SECOND;

const TICK: Duration = Duration::from_nanos(1_000_000_000 / TICKS_PER_SECOND as u64);
const INTERVAL: Duration = Duration::from_millis(50);

pub(super) struct Pace {
    pub(super) paused: bool,
    speed: u16,
    last: Instant,
}

impl Pace {
    pub(super) fn new(paused: bool) -> Self {
        Self {
            paused,
            speed: 1,
            last: Instant::now(),
        }
    }

    pub(super) fn toggle(&mut self) {
        self.paused = !self.paused;
        self.reset();
    }

    pub(super) const fn speed(&self) -> u16 {
        self.speed
    }

    // Accelerate automatic idle ticks only. The duration of a key hold,
    // a dial detent or a manual Wait remains fixed in guest ticks.
    pub(super) fn cycle_speed(&mut self) {
        self.speed = if self.speed == 8 { 1 } else { self.speed * 2 };
        self.reset();
    }

    pub(super) fn reset(&mut self) {
        self.last = Instant::now();
    }

    pub(super) fn due(&mut self, ctx: &Context, live: bool) -> Option<u16> {
        self.due_at(ctx, Instant::now(), live)
    }

    fn due_at(&mut self, ctx: &Context, now: Instant, live: bool) -> Option<u16> {
        if self.paused {
            return None;
        }
        let elapsed = now.duration_since(self.last);
        if elapsed < INTERVAL {
            ctx.request_repaint_after(INTERVAL.saturating_sub(elapsed));
            return None;
        }
        if live && self.speed == 1 {
            // Advance the speaker clock one 50 ms period at a time. Keep
            // the fractional remainder across repaints and at most one
            // extra period after a stall or a suspended window.
            self.last += INTERVAL.max(elapsed.saturating_sub(INTERVAL));
            return Some(5);
        }
        let tick = TICK / u32::from(self.speed);
        // Never enqueue more than two frame periods or 40 guest ticks.
        let limit = (10 * self.speed).min(40);
        let ticks = u16::try_from(elapsed.as_nanos() / tick.as_nanos())
            .unwrap_or(limit)
            .min(limit);
        self.last = if ticks == limit {
            now
        } else {
            self.last + tick * u32::from(ticks)
        };
        Some(ticks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(
        condition: bool,
        message: impl Into<String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into().into())
        }
    }

    #[test]
    fn bounded_after_sleep_and_pause() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = Context::default();
        let mut pace = Pace::new(false);
        let after_sleep = pace.last + Duration::from_secs(50);
        check(
            pace.due_at(&ctx, after_sleep, false) == Some(10),
            "first due tick",
        )?;
        check(
            pace.due_at(&ctx, after_sleep, false).is_none(),
            "second due tick",
        )?;
        pace.toggle();
        check(
            pace.due_at(&ctx, after_sleep, false).is_none(),
            "paused due tick",
        )?;
        pace.toggle();
        check(!pace.paused, "pause did not toggle")?;
        Ok(())
    }

    #[test]
    fn live_audio_keeps_cadence_and_caps_catch_up_at_two_periods()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = Context::default();
        let mut pace = Pace::new(false);
        let begin = pace.last;
        // A late repaint must not move the next audio deadline.
        for (ms, ticks) in [(49, None), (66, Some(5)), (99, None), (100, Some(5))] {
            check(
                pace.due_at(&ctx, begin + Duration::from_millis(ms), true) == ticks,
                format!("cadence at {ms} ms"),
            )?;
        }
        let late = begin + Duration::from_secs(60);
        for ticks in [Some(5), Some(5), None] {
            check(pace.due_at(&ctx, late, true) == ticks, "catch-up cap")?;
        }
        pace.toggle();
        check(pace.due_at(&ctx, late, true).is_none(), "paused catch-up")?;
        Ok(())
    }

    #[test]
    fn idle_speed_cycles_without_unpausing() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = Context::default();
        let mut pace = Pace::new(true);
        for speed in [2, 4, 8, 1] {
            pace.cycle_speed();
            check(pace.speed() == speed, "wrong speed")?;
            check(
                pace.due_at(&ctx, pace.last + INTERVAL, false).is_none(),
                "paused pace produced ticks",
            )?;
            pace.toggle();
            check(
                pace.due_at(&ctx, pace.last + INTERVAL, false) == Some(speed * 5),
                "wrong interval ticks",
            )?;
            check(
                pace.due_at(&ctx, pace.last + Duration::from_secs(15), false)
                    == Some((10 * speed).min(40)),
                "wrong capped ticks",
            )?;
            pace.toggle();
        }
        Ok(())
    }
}
