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

    pub(super) fn due(&mut self, ctx: &Context) -> Option<u16> {
        self.due_at(ctx, Instant::now())
    }

    fn due_at(&mut self, ctx: &Context, now: Instant) -> Option<u16> {
        if self.paused {
            return None;
        }
        let elapsed = now.duration_since(self.last);
        if elapsed < INTERVAL {
            ctx.request_repaint_after(INTERVAL.saturating_sub(elapsed));
            return None;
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

    #[test]
    fn bounded_after_sleep_and_pause() {
        let ctx = Context::default();
        let mut pace = Pace::new(false);
        let after_sleep = pace.last + Duration::from_secs(50);
        assert_eq!(pace.due_at(&ctx, after_sleep), Some(10));
        assert_eq!(pace.due_at(&ctx, after_sleep), None);
        pace.toggle();
        assert!(pace.due_at(&ctx, after_sleep).is_none());
        pace.toggle();
        assert!(!pace.paused);
    }

    #[test]
    fn idle_speed_cycles_without_unpausing() {
        let ctx = Context::default();
        let mut pace = Pace::new(true);
        for speed in [2, 4, 8, 1] {
            pace.cycle_speed();
            assert_eq!(pace.speed(), speed);
            assert_eq!(pace.due_at(&ctx, pace.last + INTERVAL), None);
            pace.toggle();
            assert_eq!(pace.due_at(&ctx, pace.last + INTERVAL), Some(speed * 5));
            assert_eq!(
                pace.due_at(&ctx, pace.last + Duration::from_secs(15)),
                Some((10 * speed).min(40))
            );
            pace.toggle();
        }
    }
}
