// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Host shortcuts shared across virtual radios. A key press is buffered
//! as a physical input until the preceding LCD response arrives.

use std::{
    collections::VecDeque,
    env, fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Button, Color32, Event, Key, Ui};
use thd75_emu::PanelKey;

use super::{Command, Input};

#[derive(Clone, Copy)]
struct Binding {
    title: &'static str,
    key: Key,
    action: Input,
}

const fn key(title: &'static str, key: Key, action: Input) -> Binding {
    Binding { title, key, action }
}

const fn switch(title: &'static str, host: Key, panel: PanelKey) -> Binding {
    key(title, host, Input::Switch(panel, false))
}

const DEFAULTS: [Binding; 18] = [
    switch("Menu", Key::M, PanelKey::Menu),
    switch("Mode", Key::D, PanelKey::Mode),
    switch("A/B", Key::A, PanelKey::Ab),
    switch("Function", Key::X, PanelKey::Function),
    switch("Monitor", Key::N, PanelKey::Monitor),
    switch("Enter", Key::Enter, PanelKey::Enter),
    switch("Left", Key::ArrowLeft, PanelKey::Left),
    switch("Right", Key::ArrowRight, PanelKey::Right),
    switch("Up", Key::ArrowUp, PanelKey::Up),
    switch("Down", Key::ArrowDown, PanelKey::Down),
    key("Dial up", Key::PageUp, Input::Shortcut(Command::Turn(1))),
    key(
        "Dial down",
        Key::PageDown,
        Input::Shortcut(Command::Turn(-1)),
    ),
    key("FM mode", Key::F, Input::Shortcut(Command::ToggleFm)),
    key("Remount", Key::R, Input::Shortcut(Command::Remount)),
    key("Wait", Key::Space, Input::Shortcut(Command::Wait)),
    key("Restart", Key::F5, Input::Shortcut(Command::Restart)),
    key("Power cycle", Key::F6, Input::Shortcut(Command::Power)),
    key("Pause", Key::F7, Input::Shortcut(Command::Pause)),
];

const VERSION: &str = "TH-D75 emulator keys v1";

fn path() -> Result<PathBuf> {
    Ok(env::home_dir()
        .context("Missing home directory")?
        .join(".thd75-fw")
        .join("keys.txt"))
}

fn allowed(key: Key) -> bool {
    let name = key.name();
    matches!(
        key,
        Key::ArrowDown
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::ArrowUp
            | Key::PageUp
            | Key::PageDown
            | Key::Enter
            | Key::Space
            | Key::Home
            | Key::End
            | Key::Insert
            | Key::Delete
            | Key::Backspace
    ) || (name.len() == 1 && name.starts_with(|c: char| c.is_ascii_alphabetic()))
        || name
            .strip_prefix('F')
            .is_some_and(|n| n.parse::<u8>().is_ok())
}

#[derive(Clone)]
struct Map([Binding; DEFAULTS.len()]);

impl Default for Map {
    fn default() -> Self {
        Self(DEFAULTS)
    }
}

impl Map {
    fn decode(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        ensure!(lines.next() == Some(VERSION), "Unrecognized shortcuts file");
        let mut map = Self::default();
        let mut used = std::collections::BTreeSet::new();
        for binding in &mut map.0 {
            let (title, name) = lines
                .next()
                .and_then(|line| line.split_once('='))
                .context("Missing shortcut")?;
            ensure!(
                title == binding.title,
                "Expected shortcut for {}",
                binding.title
            );
            let key = Key::from_name(name)
                .filter(|k| allowed(*k))
                .context("Unsupported key")?;
            ensure!(used.insert(key), "Duplicate shortcut for {name}");
            binding.key = key;
        }
        ensure!(lines.next().is_none(), "Unexpected extra shortcut");
        Ok(map)
    }

    fn read(path: &Path) -> Result<Self> {
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
            Ok(meta) => ensure!(meta.is_file() && meta.len() <= 4096, "Invalid key file"),
        }
        let mut text = String::new();
        let _ = fs::File::open(path)?.take(4097).read_to_string(&mut text)?;
        Self::decode(&text)
    }

    // An explicitly saved mapping is shared by subsequent sessions. Replace
    // the previous valid document atomically, preserving it on write errors.
    fn save(&self, path: &Path) -> Result<()> {
        let _previous = Self::read(path)?;
        let mut parent = fs::DirBuilder::new();
        let mut file = fs::File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            let _ = parent.mode(0o700);
            let _ = file.mode(0o600);
        }
        parent
            .recursive(true)
            .create(path.parent().context("Missing parent")?)?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut output = file.create_new(true).write(true).open(&temp)?;
        let write = || -> Result<()> {
            writeln!(output, "{VERSION}")?;
            for binding in &self.0 {
                writeln!(output, "{}={}", binding.title, binding.key.name())?;
            }
            output.sync_all()?;
            drop(output);
            fs::rename(&temp, path)?;
            Ok(())
        };
        if let Err(error) = write() {
            drop(fs::remove_file(&temp));
            return Err(error);
        }
        Ok(())
    }

    fn read_input(&self, event: &Event) -> Option<Input> {
        if let Event::Text(text) = event {
            return match text.as_str() {
                "*" => Some(Input::Switch(PanelKey::Star, false)),
                "#" => Some(Input::Switch(PanelKey::Hash, false)),
                _ => None,
            };
        }
        let Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        if modifiers.command || modifiers.ctrl || modifiers.alt {
            return None;
        }
        if *key == Key::Escape {
            return Some(Input::Back);
        }
        if let Some(binding) = self.0.iter().find(|b| b.key == *key) {
            return Some(match binding.action {
                Input::Switch(panel, _) => Input::Switch(panel, modifiers.shift),
                other => other,
            });
        }
        // Shift+number produces a text event on many layouts (e.g. '#').
        if modifiers.shift {
            return None;
        }
        let digit = key.name().parse::<u8>().ok().filter(|d| *d <= 9)?;
        Some(Input::Switch(PanelKey::Digit(digit), false))
    }

    fn name(&self, action: Input) -> &'static str {
        self.0
            .iter()
            .find(|b| b.action == action)
            .map_or("", |b| b.key.name())
    }
}

#[derive(Default)]
struct Editor {
    draft: Map,
    selected: Option<&'static str>,
    message: Option<String>,
}

impl Editor {
    fn assign(&mut self, key: Key) {
        let Some(title) = self.selected else { return };
        self.message = None;
        if !allowed(key) {
            self.message =
                Some("Choose a letter, function key, Space, Enter or navigation key.".into());
            return;
        }
        if let Some(taken) = self
            .draft
            .0
            .iter()
            .find(|b| b.key == key && b.title != title)
        {
            self.message = Some(format!(
                "{} is already assigned to {}.",
                key.name(),
                taken.title
            ));
            return;
        }
        if let Some(binding) = self.draft.0.iter_mut().find(|b| b.title == title) {
            binding.key = key;
        }
        self.selected = None;
    }

    fn capture(&mut self, ui: &Ui) {
        if self.selected.is_none() {
            return;
        }
        ui.input_mut(|state| {
            state.events.retain(|event| {
                if let Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                {
                    if *key == Key::Escape {
                        self.selected = None;
                        self.message = None;
                    } else if modifiers.is_none() {
                        self.assign(*key);
                    } else {
                        self.message = Some("Press a key without modifiers.".into());
                    }
                    return false;
                }
                !matches!(event, Event::Text(_))
            });
        });
    }

    fn form(&mut self, ui: &mut Ui) -> bool {
        ui.set_width(526.0);
        let _label = ui.heading("Keyboard shortcuts");
        let _note =
            ui.label("Select a shortcut and press its new key. Shift holds a front-panel switch.");
        let _label = ui.weak("0–9, * and # stay on the number pad. Escape cancels.");
        ui.add_space(10.0);
        ui.columns(2, |columns| {
            for (column, items) in columns.iter_mut().zip(self.draft.0.chunks(9)) {
                let _grid = egui::Grid::new(
                    column
                        .scope_id()
                        .with(items.first().map(|entry| entry.title)),
                )
                .spacing([12.0, 5.0])
                .min_col_width(104.0)
                .show(column, |ui| {
                    for item in items {
                        let _label = ui.label(item.title);
                        let selected = self.selected == Some(item.title);
                        let label = if selected {
                            "Press a key…"
                        } else {
                            item.key.name()
                        };
                        let response =
                            ui.add_sized([112.0, 25.0], Button::new(label).selected(selected));
                        if response.clicked() {
                            response.surrender_focus();
                            self.selected = (!selected).then_some(item.title);
                            self.message = None;
                        }
                        ui.end_row();
                    }
                });
            }
        });
        ui.add_space(8.0);
        if let Some(error) = &self.message {
            let _label = ui.colored_label(Color32::LIGHT_RED, error);
        } else {
            let _label = ui.weak("Saved shortcuts apply to all your local virtual radios.");
        }
        let _label = ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Restore defaults").clicked() {
                *self = Self::default();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(self.selected.is_none(), Button::new("Save shortcuts"))
                    .clicked()
                {
                    return true;
                }
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
                false
            })
            .inner
        })
        .inner
    }
}

#[derive(Default)]
pub(crate) struct Controls {
    map: Map,
    editor: Option<Editor>,
    warning: Option<String>,
}

impl Controls {
    pub(crate) fn load() -> Self {
        match path().and_then(|p| Map::read(&p)) {
            Ok(map) => Self {
                map,
                ..Self::default()
            },
            Err(error) => Self {
                warning: Some(format!(
                    "Use defaults until ~/.thd75-fw/keys.txt is repaired. {error}"
                )),
                ..Self::default()
            },
        }
    }

    pub(crate) const fn editing(&self) -> bool {
        self.editor.is_some()
    }

    pub(crate) fn keyboard(&mut self, ui: &Ui, pending: &mut VecDeque<Input>) {
        // Escape should close an open key pairing menu without also
        // cancelling the guest's editor.
        if ui.ctx().current_pass_index() != 0 || egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        if let Some(editor) = &mut self.editor {
            editor.capture(ui);
            return;
        }
        ui.input_mut(|state| {
            state.events.retain(|event| {
                let Some(input) = self.map.read_input(event) else {
                    return true;
                };
                if pending.len() < 32 {
                    pending.push_back(input);
                }
                false
            });
        });
    }

    pub(super) fn panel_key(&self, panel: PanelKey) -> &'static str {
        self.map.name(Input::Switch(panel, false))
    }

    pub(super) fn shortcut(&self, command: Command) -> &'static str {
        self.map.name(Input::Shortcut(command))
    }

    pub(super) fn open(&mut self) {
        self.editor = Some(Editor {
            draft: self.map.clone(),
            message: self.warning.clone(),
            selected: None,
        });
    }

    pub(super) fn draw(&mut self, ui: &Ui) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let response = egui::Modal::new(egui::Id::unique("thd75-bindings"))
            .frame(
                egui::Frame::popup(ui.style())
                    .inner_margin(18)
                    .corner_radius(12),
            )
            .show(ui.ctx(), |ui| editor.form(ui));
        if response.inner {
            match path().and_then(|p| editor.draft.save(&p)) {
                Ok(()) => {
                    self.map = editor.draft.clone();
                    self.editor = None;
                    self.warning = None;
                }
                Err(error) => editor.message = Some(format!("Could not save shortcuts. {error}")),
            }
        } else if response.should_close() {
            self.editor = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn press(key: Key, modifiers: egui::Modifiers) -> Event {
        Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        }
    }

    #[test]
    fn remap_and_save_require_explicit_commit() -> Result<(), Box<dyn std::error::Error>> {
        let temp = env::temp_dir().join(format!(
            "thd75-keys-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
        let file = temp.join("keys.txt");
        let mut draft = Editor {
            selected: Some("Menu"),
            ..Editor::default()
        };
        for key in [Key::F6, Key::Num5, Key::Escape, Key::Tab] {
            draft.assign(key);
            assert!(
                draft.message.is_some(),
                "accepted reserved or duplicate shortcut {key:?}"
            );
            assert_eq!(draft.selected, Some("Menu"));
        }
        draft.assign(Key::B);
        assert!(!temp.exists(), "remapping created files without Save");
        assert!(draft.selected.is_none(), "valid key rejected");
        draft.draft.save(&file)?;
        let map = Map::read(&file)?;
        assert!(
            map.read_input(&press(Key::M, egui::Modifiers::NONE))
                .is_none(),
            "old binding active"
        );
        assert!(
            map.read_input(&press(Key::B, egui::Modifiers::COMMAND))
                .is_none(),
            "system shortcut intercepted"
        );
        assert!(matches!(
            map.read_input(&press(Key::B, egui::Modifiers::SHIFT)),
            Some(Input::Switch(PanelKey::Menu, true))
        ));
        Map::default().save(&file)?;
        let defaults = fs::read_to_string(&file)?;
        assert!(
            Map::decode(&defaults.replace("Menu=M", "Menu=F6")).is_err(),
            "duplicate saved key"
        );
        fs::write(&file, "Other data")?;
        assert!(map.save(&file).is_err(), "replaced unrecognized file");
        assert_eq!(fs::read_to_string(&file)?, "Other data");
        fs::remove_dir_all(&temp)?;
        Ok(())
    }

    #[test]
    fn modal_captures_keys_and_escape_discards_draft() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let mut bindings = Controls::default();
        bindings.open();
        bindings.editor.as_mut().context("missing editor")?.selected = Some("Menu");
        let mut pending = VecDeque::new();
        for key in [None, Some(Key::B), Some(Key::Escape)] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    crate::panel::MIN_SIZE,
                )),
                events: key
                    .map(|k| press(k, egui::Modifiers::NONE))
                    .into_iter()
                    .collect(),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                bindings.keyboard(ui, &mut pending);
                bindings.draw(ui);
            })
            .drop_without_applying_deltas();
            if key == Some(Key::B) {
                let draft = &bindings.editor.as_ref().context("lost draft")?.draft;
                assert_eq!(draft.name(Input::Switch(PanelKey::Menu, false)), "B");
            }
            assert!(pending.is_empty(), "editor forwarded a key to the radio");
        }
        assert!(!bindings.editing(), "Escape left editor open");
        assert_eq!(bindings.panel_key(PanelKey::Menu), "M");
        Ok(())
    }
}
