// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Resizable control strip and relative encoder. Accumulate partial
//! detents across frames so slow drags can make single-step adjustments.

use super::{ACCENT, BORDER, Command, MUTED, compare::Mode};
use eframe::egui::{CursorIcon, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

#[derive(Default)]
pub(crate) struct LayoutState {
    pub(super) mode: Mode,
    width: Option<f32>,
    remainder: f32,
    angle: f32,
}

impl LayoutState {
    pub(super) fn divider(&mut self, ui: &Ui, body: Rect) -> f32 {
        let max = (body.width() - 424.0).clamp(278.0, 450.0);
        let width = self
            .width
            .unwrap_or_else(|| (body.width() * 0.32).clamp(278.0, 330.0))
            .min(max);
        let x = body.right() - width - 14.0;
        let response = ui
            .interact(
                Rect::from_center_size(pos2(x, body.center().y), vec2(14.0, body.height())),
                ui.scope_id().with("resize"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeHorizontal)
            .on_hover_text("Drag to resize the keypad. Double-click to reset.");
        if response.double_clicked() {
            self.width = None;
        } else if response.dragged() {
            self.width = Some((width - response.drag_delta().x).clamp(278.0, max));
        }
        let color = if response.hovered() || response.dragged() {
            ACCENT
        } else {
            BORDER
        };
        let _ = ui.painter().rect_filled(
            Rect::from_center_size(pos2(x, body.center().y), vec2(3.0, 48.0)),
            2,
            color,
        );
        body.right() - width
    }

    fn motion(&mut self, delta: f32, speed: f32) -> i16 {
        // Keep slow movement at one detent per nine points. Accelerate
        // the gesture, then feed each step through the ordinary encoder.
        let gain = 1.0 + ((speed - 250.0) / 400.0).clamp(0.0, 2.0);
        self.remainder = delta.mul_add(gain, self.remainder).clamp(-108.0, 108.0);
        let mut count = 0_i16;
        while self.remainder.abs() >= 9.0 && count.unsigned_abs() < 12 {
            let step = if self.remainder > 0.0 { 1 } else { -1 };
            count += step;
            self.remainder = f32::mul_add(f32::from(step), -9.0, self.remainder);
        }
        self.angle += f32::from(count) * std::f32::consts::TAU / 24.0;
        count
    }

    pub(super) fn dial(&mut self, ui: &Ui, keys: Rect, ready: bool) -> Option<Command> {
        let center = keys.right_top() + vec2(-21.0, 16.0);
        let control = ui
            .interact(
                Rect::from_center_size(center, Vec2::splat(42.0)),
                ui.scope_id().with("encoder"),
                Sense::drag(),
            )
            .on_hover_cursor(CursorIcon::Grab)
            .on_hover_text(
                "Drag up or right to increase. Faster drags accelerate. Hold Shift for fine steps.",
            );
        if control.drag_started() {
            self.remainder = 0.0;
        }
        let steps = if ready && control.dragged() {
            let delta = control.drag_delta();
            let speed = ui.input(|state| {
                if state.modifiers.shift {
                    0.0
                } else {
                    let velocity = state.pointer.velocity();
                    (velocity.x - velocity.y).abs()
                }
            });
            self.motion(delta.x - delta.y, speed)
        } else {
            0
        };
        let painter = ui.painter();
        let _shadow =
            painter.circle_filled(center + vec2(0.0, 2.0), 22.0, eframe::egui::Color32::BLACK);
        let _ = painter.circle_filled(center, 21.0, super::BASE);
        let _ = painter.circle_filled(center, 20.0, BORDER);
        let _ = painter.circle_filled(center, 14.5, super::BASE);
        let _ = painter.circle_stroke(center, 14.0, Stroke::new(1.0, BORDER));
        for n in 0_i16..24 {
            let unit = Vec2::angled(self.angle + f32::from(n) * std::f32::consts::TAU / 24.0);
            let _ = painter.line_segment(
                [center + unit * 16.0, center + unit * 19.0],
                Stroke::new(if n % 3 == 0 { 2.0 } else { 1.0 }, MUTED),
            );
        }
        let unit = Vec2::angled(self.angle - std::f32::consts::FRAC_PI_2);
        let _ = painter.line_segment(
            [center + unit * 5.0, center + unit * 15.0],
            Stroke::new(3.0, ACCENT),
        );
        (steps != 0).then_some(Command::Turn(steps))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into())
        }
    }

    #[test]
    fn partial_detents_and_direction() -> Result<(), Box<dyn std::error::Error>> {
        let mut dial = LayoutState::default();
        check(dial.motion(5.0, 0.0) == 0, "partial detent")?;
        check(dial.motion(4.0, 100.0) == 1, "first full detent")?;
        check(dial.motion(-27.0, 250.0) == -3, "negative detents")?;
        check(dial.motion(9.0, 650.0) == 2, "partial accumulation")?;
        check(dial.motion(-9.0, 1050.0) == -3, "negative accumulation")?;
        check(dial.motion(1000.0, 1500.0) == 12, "large motion")?;
        check(dial.motion(0.0, 0.0) == 0, "zero motion")?;
        Ok(())
    }
}
