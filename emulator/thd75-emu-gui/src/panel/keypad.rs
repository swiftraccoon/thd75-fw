// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The physical arrangement and dual legends follow the TH-D75 manual,
//! section 4-1. Move MONI and the encoder above the pad to keep the side
//! and top controls visible. The emulator shortcuts stay below the pad.

use eframe::egui::{
    self, Align2, Color32, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use thd75_emu::{PanelKey as P, Screen, View};

use super::{ACCENT, BASE, BORDER, Command, Controls, MUTED, TEXT, button, heading, switch};
use crate::KeyState;

const SHELL: Color32 = Color32::from_rgb(26, 34, 44);
const CAP: Color32 = Color32::from_rgb(55, 67, 82);
const RIM: Color32 = Color32::from_rgb(91, 109, 129);
const SECONDARY: Color32 = Color32::from_rgb(255, 194, 109);

struct Legend {
    key: P,
    digit: &'static str,
    shifted: &'static str,
    letters: &'static str,
    primary: &'static str,
}

const fn legend(
    key: P,
    digit: &'static str,
    shifted: &'static str,
    letters: &'static str,
    primary: &'static str,
) -> Legend {
    Legend {
        key,
        digit,
        shifted,
        letters,
        primary,
    }
}

const PAD: [Legend; 12] = [
    legend(P::Digit(1), "1", "M>V", "@", "VFO"),
    legend(P::Digit(2), "2", "M.IN", "ABC", "MR"),
    legend(P::Digit(3), "3", "C.IN", "DEF", "CALL"),
    legend(P::Digit(4), "4", "NEW", "GHI", "MSG"),
    legend(P::Digit(5), "5", "APRS", "JKL", "LIST"),
    legend(P::Digit(6), "6", "OBJ", "MNO", "BCN"),
    legend(P::Digit(7), "7", "SHIFT", "PQRS", "REV"),
    legend(P::Digit(8), "8", "T.SEL", "TUV", "TONE"),
    legend(P::Digit(9), "9", "ATT", "WXYZ", "PF1"),
    legend(P::Star, "*", "FINE", "", "MHz"),
    legend(P::Digit(0), "0", "POS", "", "MARK"),
    legend(P::Hash, "#", "STEP", "", "PF2"),
];

// Deliver time as part of the gesture, keeping host acceleration and
// automatic ticks independent. Cap a single hold at five guest seconds.
fn held_ticks(seconds: f64) -> Option<u16> {
    if !seconds.is_finite() || seconds < 0.3 {
        return None;
    }
    let elapsed = std::time::Duration::from_secs_f64(seconds.min(5.0));
    let ticks = elapsed.as_nanos() * u128::from(thd75_emu::TICKS_PER_SECOND) / 1_000_000_000;
    u16::try_from(ticks).ok()
}

// egui stops considering a stationary press a click after its own timeout.
// Retain the initial time and accept a release inside the same key.
fn duration(ui: &Ui, response: &egui::Response) -> Option<u16> {
    let (press, release, now) = ui.input(|state| {
        (
            state.pointer.primary_pressed(),
            state.pointer.primary_released(),
            state.time,
        )
    });
    let id = response.id.with("key-down");
    if press {
        // A previous press can lose its release when the window loses focus.
        let _old = ui.data_mut(|data| data.remove_temp::<f64>(id));
        if response.is_pointer_button_down_on() {
            let _stored = ui.data_mut(|data| data.insert_temp(id, now));
        }
    }
    if release {
        let start = ui.data_mut(|data| data.remove_temp::<f64>(id))?;
        if response.contains_pointer() {
            return held_ticks(now - start);
        }
    }
    None
}

fn paired(ui: &mut Ui, first: P) -> Option<Command> {
    let mut result = None;
    let _label = ui.strong(format!("Press {first} together with"));
    let _grid = egui::Grid::new(ui.scope_id().with("chord")).show(ui, |ui| {
        for (index, other) in [
            P::Mode,
            P::Ab,
            P::Menu,
            P::Function,
            P::Monitor,
            P::Left,
            P::Up,
            P::Down,
            P::Right,
            P::Enter,
        ]
        .into_iter()
        .chain(PAD.iter().map(|legend| legend.key))
        .enumerate()
        {
            let button =
                egui::Button::new(other.to_string().to_uppercase()).min_size(Vec2::new(46.0, 26.0));
            if ui.add_enabled(first != other, button).clicked() {
                result = Some(Command::Chord(first, other, 0));
                ui.close();
            }
            if index % 5 == 4 {
                ui.end_row();
            }
        }
    });
    let _note = ui.weak("For an F shortcut, tap each key separately.");
    result
}

struct Keypad<'a> {
    controls: &'a Controls,
    screen: Option<&'a Screen>,
    enabled: bool,
    hold: bool,
    state: KeyState,
    view: View,
    action: Option<Command>,
}

impl Keypad<'_> {
    fn active(&self, command: Command) -> bool {
        self.enabled
            && match command {
                Command::Press(k) => self.screen.is_some_and(|s| s.allows(k)),
                _ => true,
            }
    }

    fn press(&self, key: P) -> Command {
        switch(self.view, key, self.hold)
    }

    /// Include the same accessible label for a custom-painted key as for
    /// a native button. Use actual keypad coordinates for its hit area.
    fn cap(&mut self, ui: &Ui, rect: Rect, key: P, name: &str, primary: bool) -> Color32 {
        let command = self.press(key);
        let enabled = self.active(command);
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let shortcut = self.controls.panel_key(key);
        let tip = if key == P::Enter
            && let Some(hint) = self.screen.and_then(Screen::enter_hint)
        {
            hint.to_owned()
        } else if shortcut.is_empty() {
            format!("{name}  ·  Hold or right-click to pair")
        } else {
            format!("{name}  ·  {shortcut}  ·  Hold or right-click to pair")
        };
        let response = ui
            .interact(rect, ui.scope_id().with(key.to_string()), sense)
            .on_hover_text(tip);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
        let hovered = enabled && (response.hovered() || response.has_focus());
        let down = enabled && response.is_pointer_button_down_on();
        let (fill, border, ink) = if !enabled {
            (SHELL, BORDER, MUTED)
        } else if primary || down {
            (
                if hovered {
                    Color32::from_rgb(145, 244, 229)
                } else {
                    ACCENT
                },
                ACCENT,
                BASE,
            )
        } else if hovered {
            (Color32::from_rgb(67, 91, 109), ACCENT, TEXT)
        } else {
            (CAP, RIM, TEXT)
        };
        let painter = ui.painter();
        let radius = if primary { 18 } else { 7 };
        let inset = if down { 0.0 } else { 2.0 };
        let _ = painter.rect_filled(rect.translate(vec2(0.0, 2.0)), radius, Color32::BLACK);
        let face = rect.translate(vec2(0.0, 2.0 - inset));
        let _ = painter.rect(
            face,
            radius,
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        if enabled && !primary && !down {
            let top = face.left_top() + vec2(7.0, 1.5);
            let _ = painter.line_segment(
                [top, top + vec2(face.width() - 14.0, 0.0)],
                Stroke::new(1.0, Color32::from_white_alpha(24)),
            );
        }
        let elapsed = duration(ui, &response);
        if enabled {
            if let Some(ticks) = elapsed {
                response.surrender_focus();
                self.action = Some(if self.hold {
                    Command::Hold(key)
                } else {
                    Command::TimedHold(key, ticks)
                });
            } else if response.clicked() {
                response.surrender_focus();
                self.action = Some(command);
            }
            let _popup = response.context_menu(|ui| {
                if let Some(action) = paired(ui, key) {
                    self.action = Some(action);
                }
            });
        }
        ink
    }

    fn digits(&mut self, ui: &Ui, area: Rect) {
        let gap = 5.0;
        let size = vec2(
            2.0f32.mul_add(-gap, area.width()) / 3.0,
            3.0f32.mul_add(-gap, area.height()) / 4.0,
        );
        let large = (size.y * 0.5).clamp(18.0, 23.0);
        for (row, legends) in [0.0, 1.0, 2.0, 3.0]
            .into_iter()
            .zip(PAD.as_chunks::<3>().0.iter())
        {
            for (col, item) in [0.0, 1.0, 2.0].into_iter().zip(legends) {
                let at = area.min + vec2(col * (size.x + gap), row * (size.y + gap));
                let rect = Rect::from_min_size(at, size);
                let name = format!("{}  {}", item.digit, item.primary);
                let ink = self.cap(ui, rect, item.key, &name, false);
                let (hi, lo) = if ink == BASE {
                    (BASE, BASE)
                } else if self.enabled {
                    (SECONDARY, MUTED)
                } else {
                    (MUTED, MUTED)
                };
                let inner = rect.shrink2(vec2(8.0, 3.0));
                // Leave the primary and shifted legends readable when
                // the keypad is at its minimum height.
                let compact = size.y < 38.0;
                for (text, pos, align, size, color) in [
                    (item.digit, inner.left_top(), Align2::LEFT_TOP, large, ink),
                    (item.shifted, inner.right_top(), Align2::RIGHT_TOP, 11.0, hi),
                    (
                        if compact { "" } else { item.letters },
                        inner.left_bottom(),
                        Align2::LEFT_BOTTOM,
                        10.0,
                        lo,
                    ),
                    (
                        item.primary,
                        inner.right_bottom(),
                        Align2::RIGHT_BOTTOM,
                        if compact { 11.0 } else { 13.0 },
                        ink,
                    ),
                ] {
                    let _ = ui
                        .painter()
                        .text(pos, align, text, FontId::proportional(size), color);
                }
            }
        }
    }

    fn navigation(&mut self, ui: &Ui, area: Rect) {
        let center = area.center();
        let radius = area.height() * 0.5;
        let (left, right) = (center.x - radius - 8.0, center.x + radius + 8.0);
        for (x, y, key, label, shifted) in [
            (area.left(), area.top(), P::Mode, "MODE", "DIGITAL"),
            (area.left(), center.y + 3.0, P::Menu, "MENU", "LOW"),
            (right, area.top(), P::Ab, "A/B", "DUAL"),
            (right, center.y + 3.0, P::Function, "F", "LOCK"),
        ] {
            let rect = Rect::from_min_size(pos2(x, y), vec2(left - area.left(), radius - 3.0));
            let ink = self.cap(ui, rect, key, label, false);
            let hi = if ink == BASE {
                BASE
            } else if self.enabled {
                SECONDARY
            } else {
                MUTED
            };
            let _ = ui.painter().text(
                rect.center() - vec2(0.0, 9.0),
                Align2::CENTER_CENTER,
                shifted,
                FontId::proportional(11.0),
                hi,
            );
            let _ = ui.painter().text(
                rect.center() + vec2(0.0, 7.0),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(15.0),
                ink,
            );
        }
        let _ = ui
            .painter()
            .circle(center, radius + 2.0, BASE, Stroke::new(1.0, RIM));
        let _ = ui
            .painter()
            .circle_stroke(center, radius - 1.5, Stroke::new(1.5, BORDER));
        let _ = ui
            .painter()
            .circle_stroke(center, radius * 0.36, Stroke::new(2.0, BORDER));
        for (key, dir) in [
            (P::Up, Vec2::UP),
            (P::Down, Vec2::DOWN),
            (P::Left, Vec2::LEFT),
            (P::Right, Vec2::RIGHT),
        ] {
            let at = center + dir * (radius * 0.65);
            let size = Vec2::splat(radius * 0.53) + dir.rot90().abs() * (radius * 0.20);
            let rect = Rect::from_center_size(at, size);
            let ink = self.cap(ui, rect, key, &key.to_string(), false);
            let base = at - dir * 3.0;
            let span = dir.rot90() * 6.0;
            let _ = ui.painter().add(egui::Shape::line(
                vec![base + span, at + dir * 3.0, base - span],
                Stroke::new(2.2, ink),
            ));
        }
        let enter = Rect::from_center_size(center, Vec2::splat(radius * 0.68));
        let ink = self.cap(ui, enter, P::Enter, "Enter", true);
        let _ = ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            "ENT",
            FontId::proportional(13.0),
            ink,
        );
    }

    fn auxiliary(&mut self, ui: &mut Ui, area: Rect) {
        let home = self.view == View::Home && !self.state.locked && !self.state.scanning();
        let fm = if self.state.fm_mode {
            "FM off"
        } else {
            "FM on"
        };
        let card = if self.view == View::Editor {
            ("Cancel", "Discard the draft", Command::Cancel, true)
        } else {
            ("Remount", "Reinsert virtual card", Command::Remount, home)
        };
        let buttons = [
            ("Dial -", "One detent down", Command::Turn(-1), true),
            ("MONI", "Monitor", self.press(P::Monitor), true),
            ("Dial +", "One detent up", Command::Turn(1), true),
            (fm, "Change menu 700", Command::ToggleFm, home),
            ("Wait", "Advance 120 guest ticks", Command::Wait, true),
            card,
        ];
        let width = (area.width() - 12.0) / 3.0;
        for (commands, y) in buttons
            .as_chunks::<3>()
            .0
            .iter()
            .zip([area.top(), area.bottom() - 29.0])
        {
            for (col, &(label, tip, command, active)) in [0.0, 1.0, 2.0].into_iter().zip(commands) {
                let rect = Rect::from_min_size(
                    pos2(f32::mul_add(col, width + 6.0, area.left()), y),
                    vec2(width, 29.0),
                );
                if let Command::Tap(k) | Command::Hold(k) = command {
                    let ink = self.cap(ui, rect, k, label, false);
                    let _ = ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(14.0),
                        ink,
                    );
                    continue;
                }
                let key = match command {
                    Command::Cancel => "Esc",
                    _ => self.controls.shortcut(command),
                };
                if button(
                    ui,
                    rect,
                    label,
                    &format!("{tip} ({key})"),
                    active && self.enabled,
                ) {
                    self.action = Some(command);
                }
            }
        }
    }
}

pub(super) fn draw(
    ui: &mut Ui,
    screen: Option<&Screen>,
    area: Rect,
    busy: bool,
    state: KeyState,
    controls: &Controls,
) -> Option<Command> {
    let mut pad = Keypad {
        controls,
        screen,
        enabled: !busy && screen.is_some(),
        hold: ui.input(|input| input.modifiers.shift),
        state,
        view: screen.map_or(View::Home, |s| s.state),
        action: None,
    };
    let _ = ui.painter().text(
        area.min + vec2(0.0, 6.0),
        Align2::LEFT_TOP,
        heading(screen),
        FontId::proportional(19.0),
        TEXT,
    );
    if let Some(code) = screen.and_then(|s| s.code.as_deref()) {
        let _ = ui.painter().text(
            area.right_top() - vec2(56.0, -6.0),
            Align2::RIGHT_TOP,
            code,
            FontId::monospace(19.0),
            ACCENT,
        );
    }
    let strip = Rect::from_min_max(area.left_top() + vec2(0.0, 44.0), area.max);
    pad.auxiliary(ui, strip);
    let shell = strip.shrink2(vec2(0.0, 35.0));
    let _ = ui.painter().rect(
        shell,
        15,
        SHELL,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    let surface = shell.shrink(8.0);
    let height = (surface.height() * 0.38).clamp(100.0, 128.0);
    let (navigation, digits) = surface.split_top_bottom_at_y(surface.top() + height);
    pad.navigation(ui, navigation);
    pad.digits(
        ui,
        Rect::from_min_max(digits.min + vec2(0.0, 9.0), digits.max),
    );
    pad.action
}
