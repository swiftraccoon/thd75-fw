// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Browse the virtual SD card. The user chooses both host paths explicitly.
//! A file drop only fills the import form and never starts a transfer.

use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use eframe::egui::{self, Button, TextEdit, Ui};
use thd75_emu::{Radio, SdEntry, SdRestoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    List(String),
    Import {
        directory: String,
        source: PathBuf,
        name: String,
    },
    Export {
        file: String,
        destination: PathBuf,
    },
}

pub(crate) enum Reply {
    Listing {
        directory: String,
        entries: Vec<SdEntry>,
        imported: bool,
    },
    Exported,
}

fn child(directory: &str, name: &str) -> String {
    format!("{}/{name}", directory.trim_end_matches('/'))
}

fn parent(directory: &str) -> &str {
    match directory.rsplit_once('/') {
        Some((path, _)) if !path.is_empty() => path,
        _ => "/",
    }
}

impl Action {
    pub(super) fn recoverable(&self, error: &anyhow::Error) -> bool {
        !matches!(self, Self::Import { .. }) || !error.is::<SdRestoreError>()
    }

    pub(super) fn run(&self, radio: &mut Radio) -> Result<Reply> {
        let directory = match self {
            Self::List(path) => path,
            Self::Import {
                directory,
                source,
                name,
            } => {
                ensure!(
                    !name.contains('/'),
                    "Enter a file name within the current directory."
                );
                radio.sd_import_file(&child(directory, name), source)?;
                directory
            }
            Self::Export { file, destination } => {
                radio.sd_export_file(file, destination)?;
                return Ok(Reply::Exported);
            }
        };
        Ok(Reply::Listing {
            directory: directory.clone(),
            entries: radio.sd_entries(directory)?,
            imported: matches!(self, Self::Import { .. }),
        })
    }
}

#[derive(Default)]
pub(super) struct Manager {
    requested: bool,
    directory: String,
    entries: Vec<SdEntry>,
    selected: Option<String>,
    source: String,
    name: String,
    destination: String,
    notice: Option<&'static str>,
}

impl Manager {
    pub(super) fn accept(&mut self, reply: Reply) {
        match reply {
            Reply::Listing {
                directory,
                entries,
                imported,
            } => {
                self.directory = directory;
                self.entries = entries;
                self.selected = None;
                self.destination.clear();
                self.notice = imported.then_some("Imported and remounted the card.");
                if imported {
                    self.source.clear();
                    self.name.clear();
                }
            }
            Reply::Exported => {
                self.destination.clear();
                self.notice = Some("Exported to a new local file.");
            }
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    fn listing(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut next = None;
        let _header = ui.horizontal(|ui| {
            if ui
                .add_enabled(self.directory != "/", Button::new("Up"))
                .clicked()
            {
                next = Some(Action::List(parent(&self.directory).to_owned()));
            }
            if ui.button("Refresh").clicked() {
                next = Some(Action::List(self.directory.clone()));
            }
            let _path = ui
                .add(egui::Label::new(&self.directory).truncate())
                .on_hover_text(&self.directory);
        });
        let _list = egui::ScrollArea::vertical()
            .id_salt(&self.directory)
            .max_height(154.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.entries.is_empty() {
                    let _label = ui.weak("Empty directory");
                }
                for entry in &self.entries {
                    let selected = self.selected.as_ref() == Some(&entry.name);
                    let label = if entry.directory {
                        format!("{}/", entry.name)
                    } else {
                        format!("{}    ·    {} bytes", entry.name, entry.size)
                    };
                    let response = ui
                        .add(
                            Button::new(label)
                                .frame(false)
                                .selected(selected)
                                .truncate(),
                        )
                        .on_hover_text(format!("{}   ({})", entry.name, entry.alias));
                    if response.clicked() {
                        self.notice = None;
                        if entry.directory {
                            next = Some(Action::List(child(&self.directory, &entry.name)));
                        } else {
                            self.selected = (!selected).then(|| entry.name.clone());
                            self.destination.clear();
                        }
                    }
                }
            });
        next
    }

    fn import(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        if !home {
            let _hint = ui.weak("Return to unlocked Home and stop scanning to import.");
            return None;
        }
        let _hint = ui.weak("Select a file above to export, or import into this directory. Existing files stay unchanged.");
        let mut next = None;
        let _source = ui.horizontal(|ui| {
            let _label = ui.label("Local file");
            if ui
                .add(
                    TextEdit::singleline(&mut self.source)
                        .hint_text("Drop a file or enter its path")
                        .desired_width(536.0),
                )
                .changed()
            {
                self.fill_name();
            }
        });
        let _name = ui.horizontal(|ui| {
            let _label = ui.label("New SD name");
            let _entry = ui.add(
                TextEdit::singleline(&mut self.name)
                    .hint_text("ASCII file name")
                    .desired_width(400.0),
            );
            let ready = !self.source.is_empty() && !self.name.is_empty();
            if ui
                .add_enabled(ready, Button::new("Import and remount"))
                .clicked()
            {
                next = Some(Action::Import {
                    directory: self.directory.clone(),
                    source: self.source.clone().into(),
                    name: self.name.clone(),
                });
            }
        });
        next
    }

    fn fill_name(&mut self) {
        self.name = Path::new(&self.source)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned();
        self.notice = None;
        self.selected = None;
    }

    fn export(&mut self, ui: &mut Ui, file: &str) -> Option<Action> {
        let _label = ui.add(egui::Label::new(format!("Export {file}")).truncate());
        let mut next = None;
        let _row = ui.horizontal(|ui| {
            let _label = ui.label("New local file");
            let _input = ui.add(
                TextEdit::singleline(&mut self.destination)
                    .hint_text("Enter a new path including file name")
                    .desired_width(390.0),
            );
            if ui
                .add_enabled(!self.destination.is_empty(), Button::new("Export"))
                .clicked()
            {
                next = Some(Action::Export {
                    file: child(&self.directory, file),
                    destination: self.destination.clone().into(),
                });
            }
            if ui.button("Cancel").clicked() {
                self.selected = None;
                self.notice = None;
            }
        });
        next
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        if self.directory.is_empty() {
            if ui.is_enabled() && (!self.requested || ui.button("Read card").clicked()) {
                self.requested = true;
                return Some(Action::List("/".to_owned()));
            }
            return None;
        }
        if ui.is_enabled()
            && home
            && let Some(path) = ui.input(|i| {
                i.raw
                    .dropped_files
                    .first()
                    .and_then(|file| file.path().to_str().map(str::to_owned))
            })
        {
            self.source = path;
            self.fill_name();
        }
        let next = self.listing(ui);
        let _separator = ui.separator();
        let transfer = if let Some(file) = self.selected.clone() {
            self.export(ui, &file)
        } else {
            self.import(ui, home)
        };
        if let Some(action) = next.or(transfer) {
            self.notice = None;
            return Some(action);
        }
        if let Some(message) = self.notice {
            let _label = ui.weak(message);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Pos2, RawInput, Rect, vec2};

    fn draw(
        ctx: &Context,
        manager: &mut Manager,
        events: Vec<Event>,
    ) -> (egui::FullOutput, Option<Action>) {
        let mut action = None;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(704.0, 385.0))),
            events,
            ..RawInput::default()
        };
        let output = ctx.run_ui(input, |ui| {
            ui.spacing_mut().item_spacing = vec2(9.0, 9.0);
            if let Some(request) = manager.draw(ui, true) {
                action = Some(request);
            }
            assert!(ui.min_rect().height() <= 385.0, "SD manager is too tall");
            assert!(ui.min_rect().width() <= 704.0, "SD manager is too wide");
        });
        (output, action)
    }

    fn click(ctx: &Context, manager: &mut Manager, label: &str) -> Result<Option<Action>> {
        use anyhow::Context as _;
        let (output, _) = draw(ctx, manager, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(t) = &shape.shape
                    && t.galley.text() == label
                {
                    Some(t.visual_bounding_rect().center())
                } else {
                    None
                }
            })
            .with_context(|| format!("missing button {label}"))?;
        output.drop_without_applying_deltas();
        let mut result = None;
        for pressed in [true, false] {
            let events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let (out, next) = draw(ctx, manager, events);
            out.drop_without_applying_deltas();
            result = next.or(result);
        }
        Ok(result)
    }

    #[test]
    fn browser_only_transfers_on_explicit_click() -> Result<()> {
        let ctx = Context::default();
        let mut manager = Manager::default();
        for expected in [Some(Action::List("/".to_owned())), None] {
            let (output, request) = draw(&ctx, &mut manager, vec![]);
            output.drop_without_applying_deltas();
            assert_eq!(request, expected);
        }
        let mut item = SdEntry {
            name: "KENWOOD".into(),
            alias: "KENWOOD".into(),
            size: 0,
            directory: true,
        };
        manager.accept(Reply::Listing {
            directory: "/".into(),
            entries: vec![item.clone()],
            imported: false,
        });
        assert_eq!(
            click(&ctx, &mut manager, "KENWOOD/")?,
            Some(Action::List("/KENWOOD".into()))
        );
        item.directory = false;
        item.name = "Demo".into();
        manager.accept(Reply::Listing {
            directory: "/KENWOOD".into(),
            entries: vec![item],
            imported: false,
        });
        assert_eq!(click(&ctx, &mut manager, "Demo    ·    0 bytes")?, None);
        manager.destination = "/tmp/out".into();
        assert_eq!(
            click(&ctx, &mut manager, "Export")?,
            Some(Action::Export {
                file: "/KENWOOD/Demo".into(),
                destination: "/tmp/out".into()
            })
        );
        manager.source = "/tmp/input.txt".into();
        manager.fill_name();
        assert_eq!(
            click(&ctx, &mut manager, "Import and remount")?,
            Some(Action::Import {
                directory: "/KENWOOD".into(),
                source: "/tmp/input.txt".into(),
                name: "input.txt".into()
            })
        );
        assert_eq!(
            click(&ctx, &mut manager, "Up")?,
            Some(Action::List("/".into()))
        );
        Ok(())
    }
}
