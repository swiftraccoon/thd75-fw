// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Keep the guest LCD untouched. Place the controls and status outside its bezel.

use eframe::egui::{
    self, Align2, Button, Color32, Direction, FontId, Layout, Modifiers, Pos2, Rect, RichText,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use thd75_emu::{DspMode, Key, Screen, View};

use crate::{App, Command};

pub(super) const DEFAULT_SIZE: Vec2 = vec2(824.0, 545.0);
pub(super) const MIN_SIZE: Vec2 = vec2(640.0, 414.0);
const BASE: Color32 = Color32::from_rgb(17, 22, 30);
const TEXT: Color32 = Color32::from_rgb(237, 242, 248);
const MUTED: Color32 = Color32::from_rgb(161, 179, 196);
const BORDER: Color32 = Color32::from_rgb(54, 67, 82);
const ACCENT: Color32 = Color32::from_rgb(110, 218, 203);

fn keyboard(ui: &Ui, view: Option<View>) -> Option<Command> {
    use egui::Key as K;
    let back = if view == Some(View::Grid) {
        Key::Menu
    } else {
        Key::Left
    };
    ui.ctx().input_mut(|input| {
        if input.consume_key(Modifiers::NONE, K::F5) {
            return Some(Command::Restart);
        }
        if view == Some(View::Home) {
            if input.consume_key(Modifiers::NONE, K::F) {
                return Some(Command::ToggleFm);
            }
            if input.consume_key(Modifiers::NONE, K::R) {
                return Some(Command::Remount);
            }
        }
        [
            (K::M, Key::Menu),
            (K::ArrowUp, Key::Up),
            (K::ArrowDown, Key::Down),
            (K::ArrowLeft, Key::Left),
            (K::ArrowRight, Key::Right),
            (K::Escape, back),
            (K::Enter, Key::Enter),
        ]
        .into_iter()
        .find_map(|(key, action)| {
            input
                .consume_key(Modifiers::NONE, key)
                .then_some(Command::Press(action))
        })
    })
}

fn button(ui: &mut Ui, rect: Rect, label: &str, tip: &str, enabled: bool, primary: bool) -> bool {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(Direction::TopDown)),
    );
    // The default proportional font lacks arrow glyphs on some systems.
    let direction = match label {
        "Up" => Some(Vec2::UP),
        "Down" => Some(Vec2::DOWN),
        "Left" => Some(Vec2::LEFT),
        "Right" => Some(Vec2::RIGHT),
        _ => None,
    };
    let text = RichText::new(if direction.is_some() { "" } else { label }).size(15.0);
    let widget = if primary && enabled {
        Button::new(text.strong().color(BASE)).fill(ACCENT)
    } else {
        Button::new(text.color(TEXT))
    };
    let response = child
        .add_enabled(enabled, widget.corner_radius(9))
        .on_hover_text(tip)
        .on_disabled_hover_text(tip);
    if let Some(dir) = direction {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        let color = if enabled {
            TEXT
        } else {
            Color32::from_rgb(120, 134, 150)
        };
        let base = rect.center() - dir * 3.5;
        let tip = rect.center() + dir * 3.5;
        let side = dir.rot90() * 7.0;
        let _ = ui.painter().add(egui::Shape::line(
            vec![base - side, tip, base + side],
            Stroke::new(2.3, color),
        ));
    }
    if response.clicked() {
        response.surrender_focus();
        true
    } else {
        false
    }
}

fn caption(ui: &Ui, at: Pos2, text: &str) {
    let _ = ui.painter().text(
        at,
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(14.0),
        MUTED,
    );
}

fn lcd(app: &App, ui: &mut Ui, area: Rect) {
    // Reserve the LCD's 4:3 aspect ratio while the first texture is loading.
    let size = app
        .texture
        .as_ref()
        .map_or(vec2(4.0, 3.0), egui::TextureHandle::size_vec2);
    let scale = (area.width() / size.x).min(area.height() / size.y);
    let rect = Rect::from_center_size(area.center(), size * scale);
    let _ = ui.painter().rect(
        rect.expand(12.0),
        13,
        Color32::BLACK,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    if let Some(texture) = &app.texture {
        let _ = ui.painter().image(
            texture.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else if let Some(error) = &app.error {
        let mut message = ui.new_child(UiBuilder::new().max_rect(rect.shrink(18.0)));
        let _panel = egui::ScrollArea::vertical().show(&mut message, |ui| {
            let _heading = ui.heading("Emulator stopped");
            ui.add_space(12.0);
            let _message = ui.label(RichText::new(error).color(TEXT));
        });
    } else {
        let center = rect.center();
        let _spinner = ui.place(
            Rect::from_center_size(center - vec2(0.0, 20.0), Vec2::splat(26.0)),
            egui::Spinner::new().color(ACCENT),
        );
        let _ = ui.painter().text(
            center + vec2(0.0, 18.0),
            Align2::CENTER_CENTER,
            "Starting firmware…",
            FontId::proportional(16.0),
            TEXT,
        );
    }
}

fn heading(screen: Option<&Screen>) -> &'static str {
    match screen.map(|s| s.state) {
        Some(View::Home) => "Home",
        Some(View::Grid) => "Menu",
        Some(View::Group) => "Category",
        Some(View::Item) => "Menu item",
        None => "Controls",
    }
}

/// The home shortcuts occupy the same panel as the navigation pad.
fn home_controls(ui: &mut Ui, menu: Rect, busy: bool, fm_mode: bool) -> Option<Command> {
    let mut action = None;
    let fm = if fm_mode {
        "Turn FM mode off"
    } else {
        "Turn FM mode on"
    };
    let step = menu.height() + 12.0;
    for (row, label, tip, command) in [
        (0.0, "Menu", "Open the menu (M)", Command::Press(Key::Menu)),
        (
            1.0,
            fm,
            "Change menu 700 in this session (F)",
            Command::ToggleFm,
        ),
        (
            2.0,
            "Remount card",
            "Unmount and reinsert the virtual SD card (R)",
            Command::Remount,
        ),
    ] {
        let rect = menu.translate(vec2(0.0, row * step));
        if button(ui, rect, label, tip, !busy, row == 0.0) {
            action = Some(command);
        }
    }
    caption(
        ui,
        pos2(menu.left(), 3.0_f32.mul_add(step, menu.top()) + 5.0),
        if fm_mode {
            "FM Radio Mode is on"
        } else {
            "FM Radio Mode is off"
        },
    );
    action
}

fn controls(
    ui: &mut Ui,
    screen: Option<&Screen>,
    area: Rect,
    busy: bool,
    fm_mode: bool,
) -> Option<Command> {
    const GAP: f32 = 8.0;
    let height = ((area.height() - 84.0) / 4.0).min(58.0);
    let stack_height = 4.0_f32.mul_add(height, 84.0);
    let start = pos2(area.left(), area.center().y - stack_height / 2.0);
    let _ = ui.painter().text(
        start,
        Align2::LEFT_TOP,
        heading(screen),
        FontId::proportional(20.0),
        TEXT,
    );
    if let Some(code) = screen.and_then(|s| s.code.as_deref()) {
        let _ = ui.painter().text(
            pos2(area.right(), start.y),
            Align2::RIGHT_TOP,
            code,
            FontId::monospace(19.0),
            ACCENT,
        );
    }
    let menu = Rect::from_min_size(start + vec2(0.0, 39.0), vec2(area.width(), height));
    let view = screen.map(|s| s.state);
    if view == Some(View::Home) {
        return home_controls(ui, menu, busy, fm_mode);
    }
    let width = (area.width() - GAP - GAP) / 3.0;
    let pad = menu.left_bottom() + vec2(0.0, 16.0);
    let cell = |col: f32, row: f32| {
        Rect::from_min_size(
            pad + vec2(col * (width + GAP), row * (height + GAP)),
            vec2(width, height),
        )
    };
    let list = matches!(view, Some(View::Group | View::Item));
    let mut clicked = None;
    for (key, rect, label, tip) in [
        (
            Key::Menu,
            menu,
            if view == Some(View::Grid) {
                "Close menu"
            } else {
                "Menu"
            },
            "M",
        ),
        (Key::Up, cell(1.0, 0.0), "Up", "Up arrow"),
        (
            Key::Left,
            cell(0.0, 1.0),
            if list { "Back" } else { "Left" },
            "Left arrow",
        ),
        (Key::Enter, cell(1.0, 1.0), "Enter", "Open selection"),
        (Key::Right, cell(2.0, 1.0), "Right", "Right arrow"),
        (Key::Down, cell(1.0, 2.0), "Down", "Down arrow"),
    ] {
        let enabled = !busy && screen.is_some_and(|s| s.allows(key));
        let primary = key == Key::Enter;
        if button(ui, rect, label, tip, enabled, primary) {
            clicked = Some(Command::Press(key));
        }
    }
    clicked
}

pub(super) fn capture_button(surface: Rect) -> Rect {
    Rect::from_center_size(surface.right_top() + vec2(-202.0, 36.0), vec2(144.0, 32.0))
}

fn capture(app: &App, ui: &mut Ui, surface: Rect) -> Option<Command> {
    let directory = app.source.capture.as_ref()?;
    let action = app.capture_action();
    let (label, tip) = match action {
        Some(Command::Save) => (
            "Save BMP",
            format!("Save the simulated LCD in {}", directory.display()),
        ),
        Some(Command::Assign) => (
            "Assign Mic PF1",
            "Assign Screen Capture in the simulated radio for this session".into(),
        ),
        _ => (
            "Assign Mic PF1",
            "Return Home to assign the simulated microphone key".into(),
        ),
    };
    let rect = capture_button(surface);
    let clicked = button(ui, rect, label, &tip, !app.busy && action.is_some(), false);
    if clicked && ui.ctx().input(|i| i.pointer.primary_clicked()) {
        action
    } else {
        None
    }
}

fn header(app: &App, ui: &mut Ui, surface: Rect, bounds: Rect, top: f32) -> Option<Command> {
    let left = bounds.left();
    let painter = ui.painter().clone();
    let _ = painter.rect_filled(surface, 0, BASE);
    for (offset, rise) in [
        (2.0, 8.0),
        (7.0, 17.0),
        (12.0, 26.0),
        (17.0, 14.0),
        (22.0, 6.0),
    ] {
        let _ = painter.rect_filled(
            Rect::from_center_size(pos2(left + offset, top), vec2(3.0, rise)),
            2,
            ACCENT,
        );
    }
    let _ = painter.text(
        pos2(left + 36.0, top),
        Align2::LEFT_CENTER,
        "TH-D75",
        FontId::proportional(23.0),
        TEXT,
    );
    let source = if app.source.boot.is_some() {
        "Boot Program"
    } else {
        "Application reset"
    };
    let dsp = match app.source.dsp {
        DspMode::Reply => "DSP reply",
        DspMode::Timeout => "DSP timeout",
    };
    let title = if app.source.capture.is_some() && surface.width() < 748.0 {
        format!("V1.03   /   {dsp}")
    } else {
        format!("V1.03   /   {source}   /   {dsp}")
    };
    caption(ui, pos2(left + 135.0, top + 1.0), &title);
    let mut command = capture(app, ui, surface);
    let restart = Rect::from_center_size(pos2(bounds.right() - 46.0, top), vec2(92.0, 32.0));
    let label = if app.error.is_some() {
        "Retry"
    } else {
        "Restart"
    };
    if button(
        ui,
        restart,
        label,
        "Restart the emulated radio (F5)",
        !app.busy,
        false,
    ) {
        command = Some(Command::Restart);
    }
    for y in [top + 32.0, bounds.bottom() - 22.0] {
        let _ = painter.line_segment(
            [pos2(left, y), pos2(bounds.right(), y)],
            Stroke::new(1.0, BORDER),
        );
    }
    command
}

pub(super) fn draw(app: &App, ui: &mut Ui) -> Option<Command> {
    let screen = app.screen.as_ref();
    let keyboard_action = keyboard(ui, screen.map(|s| s.state));
    let surface = ui.max_rect();
    let bounds = surface.shrink(24.0);
    let top = bounds.top() + 12.0;
    let toolbar = header(app, ui, surface, bounds, top);
    let body = Rect::from_min_max(
        pos2(bounds.left(), top + 55.0),
        bounds.right_bottom() - vec2(0.0, 46.0),
    );
    let divider = body.right() - (body.width() * 0.29).clamp(198.0, 276.0);
    lcd(
        app,
        ui,
        Rect::from_min_max(body.min, pos2(divider - 28.0, body.bottom())).shrink(12.0),
    );
    let keys = Rect::from_min_max(pos2(divider, body.top()), body.max);
    let command = controls(ui, screen, keys, app.busy, app.fm_mode);
    footer(app, ui, bounds);
    command.or(toolbar).or(keyboard_action)
}

fn footer(app: &App, ui: &Ui, bounds: Rect) {
    let footer = bounds.left_bottom() + vec2(0.0, 2.0);
    let help = match app.screen.as_ref() {
        Some(s) if s.code.as_deref() == Some("71-") && !s.can_enter => {
            "Return Home and press F to turn on FM Radio Mode."
        }
        Some(s) if s.state == View::Item => "Up / Down   Browse items      Esc   Back",
        Some(s) if s.state == View::Group => "Up / Down   Browse      Enter   Open      Esc   Back",
        Some(s) if s.state == View::Grid => {
            "Arrows   Navigate      Enter   Open      Esc   Close menu"
        }
        Some(_) => "M   Menu      F   FM mode      R   Remount card",
        None => "Local firmware emulator",
    };
    caption(ui, footer, help);
    let status = if app.busy {
        "Working…"
    } else if app.error.is_some() {
        "Stopped"
    } else if app.assigned {
        "Mic PF1 assigned"
    } else if app.source.capture.is_some() {
        "Capture available"
    } else {
        "Virtual radio"
    };
    let mut note = status.to_owned();
    let mut color = ACCENT;
    let mut detail = None;
    if !app.busy && app.error.is_none() {
        match &app.export {
            Some(Ok(path)) => {
                if let Some(name) = path.file_name() {
                    note = format!("Saved {}", name.to_string_lossy());
                    detail = Some(path.display().to_string());
                }
            }
            Some(Err(error)) => {
                note = "Save failed".into();
                color = Color32::from_rgb(255, 166, 121);
                detail = Some(format!("{error:#}"));
            }
            None => {}
        }
    }
    let message = ui.painter().text(
        pos2(bounds.right(), footer.y),
        Align2::RIGHT_CENTER,
        note,
        FontId::proportional(14.0),
        color,
    );
    if let Some(tip) = detail {
        let _tooltip = ui
            .interact(message, ui.scope_id().with("export"), egui::Sense::hover())
            .on_hover_text(tip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(state: View, can_enter: bool, busy: bool, pos: Pos2) -> Option<Command> {
        let screen = Screen {
            state,
            can_enter,
            code: None,
            rgb: Vec::new(),
        };
        let ctx = egui::Context::default();
        let keys = Rect::from_min_size(Pos2::ZERO, vec2(220.0, 320.0));
        let mut action = None;
        for press in [None, Some(true), Some(false)] {
            let mut input = egui::RawInput {
                screen_rect: Some(keys),
                ..egui::RawInput::default()
            };
            input.events.push(egui::Event::PointerMoved(pos));
            if let Some(pressed) = press {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            ctx.run_ui(input, |ui| {
                action = controls(ui, Some(&screen), keys, busy, false).or(action);
            })
            .drop_without_applying_deltas();
        }
        action
    }

    #[test]
    fn pointer_respects_the_firmware_navigation_state() {
        let menu = pos2(110.0, 70.0);
        let enter = pos2(110.0, 210.0);
        assert!(matches!(
            click(View::Home, false, false, menu),
            Some(Command::Press(Key::Menu))
        ));
        assert!(matches!(
            click(View::Group, true, false, enter),
            Some(Command::Press(Key::Enter))
        ));
        assert!(click(View::Group, false, false, enter).is_none());
        assert!(click(View::Item, false, false, enter).is_none());
        assert!(click(View::Home, false, true, menu).is_none());
        assert_eq!(
            click(View::Home, false, false, pos2(110.0, 140.0)),
            Some(Command::ToggleFm)
        );
        assert_eq!(
            click(View::Home, false, false, pos2(110.0, 210.0)),
            Some(Command::Remount)
        );
    }
}
