// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Keep the guest LCD untouched. Place the controls and status outside its bezel.

use eframe::egui::{
    self, Align2, Button, Color32, Direction, FontId, Layout, Pos2, Rect, RichText, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use thd75_emu::{DspMode, Key, PanelKey, Screen, View};

use crate::{App, Command};

mod compare;
mod controls;
mod layout;
pub(super) use compare::Comparison;
pub(super) use layout::LayoutState;
mod keypad;

pub(super) use controls::Controls;

pub(super) const DEFAULT_SIZE: Vec2 = vec2(958.0, 650.0);
pub(super) const MIN_SIZE: Vec2 = vec2(800.0, 550.0);
const BASE: Color32 = Color32::from_rgb(17, 22, 30);
const TEXT: Color32 = Color32::from_rgb(237, 242, 248);
const MUTED: Color32 = Color32::from_rgb(161, 179, 196);
const BORDER: Color32 = Color32::from_rgb(54, 67, 82);
const ACCENT: Color32 = Color32::from_rgb(110, 218, 203);

// Enter and arrows select menu items through the checked browser. At Home
// the same physical keys tune the VFO and enter frequencies.
fn switch(view: View, key: PanelKey, hold: bool) -> Command {
    use PanelKey as P;
    if hold {
        return Command::Hold(key);
    }
    if view != View::Home && view != View::Panel {
        match key {
            P::Menu if view != View::Editor => return Command::Press(Key::Menu),
            P::Up => return Command::Press(Key::Up),
            P::Down => return Command::Press(Key::Down),
            P::Left => return Command::Press(Key::Left),
            P::Right if matches!(view, View::Editor | View::Grid) => {
                return Command::Press(Key::Right);
            }
            P::Enter => return Command::Press(Key::Enter),
            _ => {}
        }
    }
    Command::Tap(key)
}

// An emulated key can take several frames. Keep keystrokes in order and
// resolve their meaning against the LCD produced by the preceding key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    Switch(PanelKey, bool),
    Back,
    Shortcut(Command),
}

impl Input {
    pub(super) fn resolve(self, view: Option<View>) -> Option<Command> {
        match self {
            Self::Switch(key, hold) => Some(switch(view?, key, hold)),
            Self::Back => match view? {
                View::Home => None,
                View::Grid => Some(Command::Press(Key::Menu)),
                View::Editor => Some(Command::Cancel),
                _ => Some(Command::Press(Key::Left)),
            },
            Self::Shortcut(command) => Some(command),
        }
    }
}

fn button(ui: &mut Ui, rect: Rect, label: &str, tip: &str, enabled: bool) -> bool {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(Direction::TopDown)),
    );
    let text = RichText::new(label).size(15.0);
    let widget = Button::new(text.color(TEXT));
    let response = child
        .add_enabled(enabled, widget.corner_radius(9))
        .on_hover_text(tip)
        .on_disabled_hover_text(tip);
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

pub(super) fn lcd(
    ui: &mut Ui,
    area: Rect,
    texture: Option<&egui::TextureHandle>,
    error: Option<&str>,
) {
    // Reserve the LCD's 4:3 aspect ratio while the first texture is loading.
    let size = texture.map_or(vec2(4.0, 3.0), egui::TextureHandle::size_vec2);
    let scale = (area.width() / size.x).min(area.height() / size.y);
    let rect = Rect::from_center_size(area.center(), size * scale);
    // Recess the LCD inside a two-tone rim, preserving every guest pixel.
    let _rim = ui
        .painter()
        .rect_filled(rect.expand(14.0), 14, Color32::from_rgb(65, 77, 88));
    let _ = ui.painter().rect(
        rect.expand(12.0),
        13,
        Color32::BLACK,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    if let Some(texture) = texture {
        let _ = ui.painter().image(
            texture.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else if let Some(error) = error {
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
        Some(View::Editor) => "Edit setting",
        Some(View::Panel) => "Front panel",
        None => "Controls",
    }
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
            "Assign Screen Capture to Mic PF1 on the virtual radio".into(),
        ),
        _ if app.keys.assigned => ("Save BMP", "Return to a supported screen to capture".into()),
        _ => (
            "Assign Mic PF1",
            "Return Home to assign the simulated microphone key".into(),
        ),
    };
    let rect = capture_button(surface);
    let clicked = button(ui, rect, label, &tip, !app.working() && action.is_some());
    if clicked && ui.ctx().input(|i| i.pointer.primary_clicked()) {
        action
    } else {
        None
    }
}

fn title(app: &App, ui: &Ui, surface: Rect, bounds: Rect, top: f32, tools: Rect) {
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
        DspMode::Firmware => "DSP firmware",
        DspMode::Timeout => "DSP timeout",
    };
    let version = if app.source.compare {
        "Linked V1.03"
    } else if let Some(patch) = app.source.catalog {
        patch.name()
    } else if app.source.project.is_some() {
        "Project V1.03"
    } else if app.source.patched.is_some() {
        "V1.03 patched"
    } else {
        "V1.03"
    };
    let room = tools.left() - left - 141.0;
    let title = if room >= 320.0 {
        format!("{version}   /   {source}   /   {dsp}")
    } else if room >= 190.0 {
        format!("{version}   /   {dsp}")
    } else if app.source.dsp == DspMode::Firmware {
        dsp.to_owned()
    } else {
        version.to_owned()
    };
    caption(ui, pos2(left + 133.0, top + 1.0), &title);
    for y in [top + 32.0, bounds.bottom() - 22.0] {
        let _ = painter.line_segment(
            [pos2(left, y), pos2(bounds.right(), y)],
            Stroke::new(1.0, BORDER),
        );
    }
}

fn header(app: &mut App, ui: &mut Ui, surface: Rect, bounds: Rect, top: f32) -> Option<Command> {
    let offset: f32 = if app.source.capture.is_some() {
        326.0
    } else {
        176.0
    };
    let slot = |x: f32, w: f32| {
        Rect::from_center_size(surface.right_top() + vec2(-offset - x, 36.0), vec2(w, 32.0))
    };
    let setup = slot(0.0, 88.0);
    let keys = slot(88.0, 72.0);
    let tools = slot(170.0, 76.0);
    title(app, ui, surface, bounds, top, tools);
    let mut command = capture(app, ui, surface);
    if button(
        ui,
        keys,
        "Keys",
        "Customize keyboard shortcuts",
        !app.working(),
    ) {
        app.pending.clear();
        app.controls.open();
    }
    if button(
        ui,
        tools,
        "Tools",
        "Virtual signals and firmware tools",
        !app.working() && app.screen.is_some(),
    ) {
        command = Some(Command::Tools);
    }
    if button(
        ui,
        setup,
        "Setup",
        "Open another radio or change firmware and profiles",
        !app.working(),
    ) {
        command = Some(Command::Setup);
    }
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
        &format!(
            "Cold restart without saving current tuning ({})",
            app.controls.shortcut(Command::Restart)
        ),
        !app.working(),
    ) {
        command = Some(Command::Restart);
    }
    command
}

fn session_controls(app: &mut App, ui: &mut Ui, area: Rect) -> Option<Command> {
    let active = !app.working() && app.screen.is_some();
    let home = active && app.screen.as_ref().is_some_and(|s| s.state == View::Home);
    let backup = home
        && !app.keys.locked
        && !app.keys.scanning()
        && app.source.capture.is_some()
        && app.source.dsp != DspMode::Timeout;
    let mut selected = None;
    let mut x = area.left();
    let pause = format!(
        "Toggle automatic ticks ({}). Manual keys stay active.",
        app.controls.shortcut(Command::Pause)
    );
    let power = format!(
        "At Home, save both receivers with the firmware power key and restart ({}).",
        app.controls.shortcut(Command::Power)
    );
    for (label, w, command, enabled, tip) in [
        (
            if app.pace.paused { "Resume" } else { "Pause" },
            85.0,
            Command::Pause,
            active,
            pause.as_str(),
        ),
        ("Power cycle", 115.0, Command::Power, home, power.as_str()),
        (
            "Back up",
            90.0,
            Command::Backup,
            backup,
            "From Home, export .D75 via menu 800. Select an output folder and enable DSP service in Setup.",
        ),
    ] {
        let rect = Rect::from_min_size(pos2(x, area.top()), vec2(w, 31.0));
        if button(ui, rect, label, tip, enabled) {
            selected = Some(command);
        }
        x += w + 8.0;
    }
    let speed = format!("{}×", app.pace.speed());
    let rect = Rect::from_min_size(pos2(x, area.top()), vec2(54.0, 31.0));
    if button(
        ui,
        rect,
        &speed,
        "Cycle idle speed from 1× through 8×. The host can limit actual speed.",
        active,
    ) {
        app.pace.cycle_speed();
        ui.ctx().request_repaint();
    }
    if area.right() - rect.right() > 76.0
        && let Some(time) = app.clock.get(11..)
    {
        let _ = ui.painter().text(
            pos2(area.right(), area.top() + 15.0),
            Align2::RIGHT_CENTER,
            time,
            FontId::monospace(15.0),
            ACCENT,
        );
    }
    selected
}

pub(super) fn draw(app: &mut App, ui: &mut Ui) -> Option<Command> {
    let surface = ui.max_rect();
    let bounds = surface.shrink(24.0);
    let top = bounds.top() + 12.0;
    let toolbar = header(app, ui, surface, bounds, top);
    let body = Rect::from_min_max(
        pos2(bounds.left(), top + 55.0),
        bounds.right_bottom() - vec2(0.0, 46.0),
    );
    let divider = app.layout.divider(ui, body);
    compare::draw(
        app,
        ui,
        Rect::from_min_max(body.min, pos2(divider - 28.0, body.bottom() - 83.0)).shrink(12.0),
    );
    let session = session_controls(
        app,
        ui,
        Rect::from_min_max(
            body.left_bottom() - vec2(0.0, 68.0),
            pos2(divider - 28.0, body.bottom()),
        ),
    );
    let stats = &app.activity;
    let [uart0, uart1] = stats.uart_transfers;
    let blocks = app
        .dsp_blocks
        .map_or_else(String::new, |n| format!("{n} blocks   "));
    caption(
        ui,
        body.left_bottom() - vec2(0.0, 12.0),
        &format!(
            "{} ticks   DSP {blocks}TX {}  RX {}   UART {uart0}/{uart1}",
            stats.ticks, stats.dsp_sent, stats.dsp_replies,
        ),
    );
    let keys = Rect::from_min_max(pos2(divider, body.top()), body.max);
    // Do not count the period of a physical press twice. The guest
    // advances by the measured duration when the user releases the key.
    if ui.input(|i| {
        i.pointer.primary_down() && i.pointer.press_origin().is_some_and(|at| keys.contains(at))
    }) {
        app.pace.reset();
    }
    let dial = app.layout.dial(ui, keys, app.screen.is_some());
    let command = keypad::draw(
        ui,
        app.screen.as_ref(),
        keys,
        app.working(),
        app.keys,
        &app.controls,
    );
    let wheel = ui.input(|input| {
        let vertical: f32 = input
            .raw
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::MouseWheel { delta, .. } => Some(delta.y),
                _ => None,
            })
            .sum();
        (input
            .pointer
            .hover_pos()
            .is_some_and(|pos| body.contains(pos))
            && vertical != 0.0)
            .then_some(Command::Turn(if vertical > 0.0 { 1 } else { -1 }))
    });
    footer(app, ui, bounds);
    if app.controls.editing() {
        app.controls.draw(ui);
        if !app.controls.editing() {
            app.pace.reset();
            ui.ctx().request_repaint();
        }
        return None;
    }
    command.or(toolbar).or(session).or(dial).or(wheel)
}

fn footer(app: &App, ui: &Ui, bounds: Rect) {
    let footer = bounds.left_bottom() + vec2(0.0, 2.0);
    let text;
    let binding = |k| app.controls.panel_key(k);
    let help = match app.screen.as_ref() {
        Some(_) if app.keys.locked => {
            text = format!(
                "Keypad locked. Shift-click F or press Shift+{} to unlock.",
                binding(PanelKey::Function)
            );
            text.as_str()
        }
        Some(_) if app.keys.scanning() => {
            "Scan active. Use Tools to adjust signals or stop scanning."
        }
        Some(s)
            if s.state == View::Editor
                && matches!(
                    s.code.as_deref(),
                    Some("181" | "406" | "509" | "551" | "631" | "911" | "960")
                ) =>
        {
            "ENT   Toggle      A/B   Save list      Esc   Cancel"
        }
        Some(s) if !s.can_enter && matches!(s.state, View::Item | View::Group) => s
            .enter_hint()
            .unwrap_or("Editing unavailable. Press Esc to go back."),
        Some(s) if s.state == View::Item => {
            "ENT   Edit      Esc   Back      Shift-click   Hold key"
        }
        Some(_) if app.tools.editing_text() => {
            "Tools   Type text      ENT   Confirm      Esc   Cancel"
        }
        Some(s) if s.state == View::Editor => {
            "ENT   Confirm field      Esc   Cancel      Shift-click   Hold key"
        }
        Some(s) if s.state == View::Panel => "Follow the LCD      Shift-click   Hold key",
        Some(s) if s.state == View::Group => "Up / Down   Browse      ENT   Open      Esc   Back",
        Some(s) if s.state == View::Grid => {
            "Arrows   Navigate      ENT   Open      Esc   Close menu"
        }
        Some(_) => {
            text = format!(
                "{}   Menu      {}   Function      {}   A/B      Hold or right-click a key",
                binding(PanelKey::Menu),
                binding(PanelKey::Function),
                binding(PanelKey::Ab)
            );
            text.as_str()
        }
        None => "Local firmware emulator",
    };
    caption(ui, footer, help);
    status(app, ui, bounds.right(), footer.y);
}

fn status(app: &App, ui: &Ui, right: f32, y: f32) {
    let status = if app.working() {
        "Working…"
    } else if app.error.is_some() {
        "Stopped"
    } else if app.source.compare {
        "Two temporary radios"
    } else if app.tools.recording_error().is_some() {
        "Recording stopped"
    } else if app.source.record {
        "Recording replay"
    } else if app.source.profile.is_some() {
        "Profile active"
    } else if app.keys.assigned {
        "Mic PF1 assigned"
    } else if app.source.capture.is_some() {
        "Capture available"
    } else {
        "Virtual radio"
    };
    let mut note = status.to_owned();
    let mut color = ACCENT;
    let mut detail = app
        .source
        .profile
        .as_ref()
        .map(|path| path.display().to_string());
    if !app.working() && app.error.is_none() {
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
        pos2(right, y),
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

    fn click(state: View, can_enter: bool, busy: bool, pos: Pos2) -> Option<Command> {
        press(state, can_enter, busy, pos, 0.05)
    }

    fn press(state: View, can_enter: bool, busy: bool, pos: Pos2, seconds: f64) -> Option<Command> {
        let screen = Screen {
            state,
            can_enter,
            code: None,
            rgb: Vec::new(),
        };
        let ctx = egui::Context::default();
        let keys = Rect::from_min_size(Pos2::ZERO, vec2(282.0, 444.0));
        let mut action = None;
        for (press, time) in [(None, 0.0), (Some(true), 1.0), (Some(false), 1.0 + seconds)] {
            let mut input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(keys),
                ..egui::RawInput::default()
            };
            input.events.push(egui::Event::PointerMoved(pos));
            if let Some(pressed) = press {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            ctx.run_ui(input, |ui| {
                action = keypad::draw(
                    ui,
                    Some(&screen),
                    keys,
                    busy,
                    crate::KeyState::default(),
                    &Controls::default(),
                )
                .or(action);
            })
            .drop_without_applying_deltas();
        }
        action
    }

    #[test]
    fn pointer_hold_uses_elapsed_time_once_and_caps_guest_ticks()
    -> Result<(), Box<dyn std::error::Error>> {
        let key = pos2(45.0, 241.0);
        check(
            press(View::Home, false, false, key, 0.05) == Some(Command::Tap(PanelKey::Digit(1))),
            "short press must tap",
        )?;
        check(
            press(View::Home, false, false, key, 1.25)
                == Some(Command::TimedHold(PanelKey::Digit(1), 125)),
            "long press must hold",
        )?;
        check(
            press(View::Home, false, false, key, 9.0)
                == Some(Command::TimedHold(PanelKey::Digit(1), 500)),
            "hold must cap",
        )?;
        check(
            press(View::Home, false, true, key, 1.25).is_none(),
            "busy keypad must ignore press",
        )?;
        Ok(())
    }

    #[test]
    fn right_click_sends_one_pair_on_selection() -> Result<(), Box<dyn std::error::Error>> {
        use anyhow::Context as _;
        let screen = Screen {
            state: View::Home,
            can_enter: false,
            code: None,
            rgb: Vec::new(),
        };
        let ctx = egui::Context::default();
        let keys = Rect::from_min_size(Pos2::ZERO, vec2(282.0, 444.0));
        let mut action = None;
        let mut draw = |pos: Pos2, button, down: Option<bool>| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, DEFAULT_SIZE)),
                ..egui::RawInput::default()
            };
            input.events.push(egui::Event::PointerMoved(pos));
            if let Some(pressed) = down {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            ctx.run_ui(input, |ui| {
                if let Some(command) = keypad::draw(
                    ui,
                    Some(&screen),
                    keys,
                    false,
                    crate::KeyState::default(),
                    &Controls::default(),
                ) {
                    assert_eq!(action.replace(command), None);
                }
            })
        };
        let key = pos2(45.0, 241.0);
        for down in [None, Some(true), Some(false)] {
            draw(key, egui::PointerButton::Secondary, down).drop_without_applying_deltas();
        }
        let output = draw(key, egui::PointerButton::Secondary, None);
        let center = output.shapes.iter().find_map(|shape| {
            if let egui::Shape::Text(text) = &shape.shape
                && text.galley.text() == "UP"
            {
                Some(text.visual_bounding_rect().center())
            } else {
                None
            }
        });
        output.drop_without_applying_deltas();
        let button = center.context("missing second key")?;
        for down in [None, Some(true), Some(false)] {
            draw(button, egui::PointerButton::Primary, down).drop_without_applying_deltas();
        }
        check(
            action == Some(Command::Chord(PanelKey::Digit(1), PanelKey::Up, 0)),
            "wrong chord",
        )?;
        Ok(())
    }

    #[test]
    fn rapid_input_keeps_order_and_uses_the_latest_screen() -> Result<(), Box<dyn std::error::Error>>
    {
        use egui::Key as K;
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        for key in [K::M, K::Num1, K::Num0, K::Num1, K::Escape, K::Enter] {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let mut pending = std::collections::VecDeque::new();
        ctx.run_ui(input, |ui| Controls::default().keyboard(ui, &mut pending))
            .drop_without_applying_deltas();
        check(pending.len() == 6, "wrong pending count")?;
        for (state, command) in [
            (View::Home, Command::Tap(PanelKey::Menu)),
            (View::Grid, Command::Tap(PanelKey::Digit(1))),
            (View::Group, Command::Tap(PanelKey::Digit(0))),
            (View::Item, Command::Tap(PanelKey::Digit(1))),
            (View::Editor, Command::Cancel),
            (View::Item, Command::Press(Key::Enter)),
        ] {
            check(
                pending
                    .pop_front()
                    .and_then(|input| input.resolve(Some(state)))
                    == Some(command),
                "wrong pending command",
            )?;
        }
        Ok(())
    }

    #[test]
    fn pointer_respects_the_firmware_navigation_state() -> Result<(), Box<dyn std::error::Error>> {
        check(
            click(View::Home, false, false, pos2(45.0, 241.0))
                == Some(Command::Tap(PanelKey::Digit(1))),
            "digit key",
        )?;
        check(
            click(View::Editor, true, false, pos2(237.0, 425.0)) == Some(Command::Cancel),
            "cancel key",
        )?;
        check(
            click(View::Home, false, false, pos2(237.0, 58.0)) == Some(Command::Turn(1)),
            "dial turn",
        )?;
        let menu = pos2(43.0, 178.0);
        let enter = pos2(141.0, 149.0);
        check(
            matches!(
                click(View::Home, false, false, menu),
                Some(Command::Tap(PanelKey::Menu))
            ),
            "menu key",
        )?;
        check(
            matches!(
                click(View::Group, true, false, enter),
                Some(Command::Press(Key::Enter))
            ),
            "enter key",
        )?;
        check(
            click(View::Group, false, false, enter).is_none(),
            "enter must require can_enter",
        )?;
        check(
            click(View::Item, false, false, enter).is_none(),
            "item enter must require can_enter",
        )?;
        check(
            click(View::Home, false, true, menu).is_none(),
            "busy keypad must ignore menu",
        )?;
        check(
            click(View::Home, false, false, pos2(45.0, 425.0)) == Some(Command::ToggleFm),
            "FM toggle",
        )?;
        check(
            click(View::Home, false, false, pos2(237.0, 425.0)) == Some(Command::Remount),
            "remount",
        )?;
        Ok(())
    }
}
