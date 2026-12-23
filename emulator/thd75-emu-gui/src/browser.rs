// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Local setup picker. Return a path to the launcher without opening its
//! contents, changing the process working directory or starting a guest.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use eframe::egui::{self, Button, Color32, Key, RichText, ScrollArea, TextEdit, Ui, vec2};

const ACCENT: Color32 = Color32::from_rgb(110, 218, 203);

#[derive(Clone, Copy, Debug)]
pub(super) enum Kind {
    Replay,
    Firmware,
    Project,
    Artwork,
    Audio,
    Folder,
    Config,
    Boot,
}

impl Kind {
    const fn description(self) -> (&'static str, &'static str) {
        match self {
            Self::Audio => ("Choose station audio", "Open a mono 48 kHz PCM16 WAV."),
            Self::Artwork => (
                "Choose artwork",
                "Open a local PNG matching the selected slot.",
            ),
            Self::Project => (
                "Choose a project",
                "Open a local V1.03 display project (.toml).",
            ),
            Self::Replay => ("Choose a replay", "Open a local action file (.txt)."),
            Self::Firmware => (
                "Choose firmware",
                "Open a V1.03 updater (.exe) or select a folder of extracted sections.",
            ),
            Self::Folder => (
                "Choose a folder",
                "Open a folder to view it, then choose Use this folder.",
            ),
            Self::Config => (
                "Choose a configuration",
                "Open a TH-D75 configuration backup (.D75).",
            ),
            Self::Boot => (
                "Choose a Boot Program",
                "Open a V1.01.00 Boot Program (.bin).",
            ),
        }
    }

    fn accepts(self, file: &Path) -> bool {
        let extension = match self {
            Self::Replay => "txt",
            Self::Firmware => "exe",
            Self::Project => "toml",
            Self::Audio => "wav",
            Self::Artwork => "png",
            Self::Folder => return false,
            Self::Config => "d75",
            Self::Boot => "bin",
        };
        file.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
    }
}

struct Entry {
    path: PathBuf,
    folder: bool,
    name: String,
}

fn list(folder: &Path, kind: Kind, hidden: bool) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let folder = path.is_dir();
        if folder || (kind.accepts(&path) && path.is_file()) {
            entries.push(Entry { path, folder, name });
        }
    }
    entries.sort_by_cached_key(|e| (!e.folder, e.name.to_lowercase()));
    Ok(entries)
}

pub(super) struct Browser {
    kind: Kind,
    folder: PathBuf,
    location: String,
    entries: Vec<Entry>,
    hidden: bool,
    error: Option<String>,
}

impl Browser {
    pub(super) fn new(kind: Kind, initial: &Path) -> Self {
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let path = if initial.as_os_str().is_empty() {
            cwd.clone()
        } else {
            cwd.join(initial)
        };
        let folder = path
            .ancestors()
            .find(|dir| dir.is_dir())
            .unwrap_or(&cwd)
            .to_path_buf();
        let mut browser = Self {
            kind,
            location: folder.display().to_string(),
            folder,
            entries: Vec::new(),
            hidden: false,
            error: None,
        };
        browser.refresh();
        browser
    }

    // Cache the listing between frames. A failed Go leaves the previous
    // directory available for recovery, with the edited path still visible.
    fn refresh(&mut self) {
        match list(&self.folder, self.kind, self.hidden) {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
            }
            Err(error) => {
                self.entries.clear();
                self.error = Some(error.to_string());
            }
        }
    }

    fn open(&mut self, path: PathBuf) -> Option<PathBuf> {
        if path.is_dir() {
            self.location = path.display().to_string();
            self.folder = path;
            self.refresh();
        } else if self.kind.accepts(&path) && path.is_file() {
            return Some(path);
        } else {
            self.error = Some(if matches!(self.kind, Kind::Folder) {
                "Choose an existing folder.".into()
            } else {
                "Choose an existing folder or a file of the requested type.".into()
            });
        }
        None
    }

    fn target(&self) -> PathBuf {
        if self.location == self.folder.to_string_lossy() {
            return self.folder.clone();
        }
        let path = Path::new(&self.location);
        let target = match (path.strip_prefix("~"), env::home_dir()) {
            (Ok(rest), Some(home)) => home.join(rest),
            _ => self.folder.join(path),
        };
        target.canonicalize().unwrap_or(target)
    }

    fn go(&mut self) -> Option<PathBuf> {
        self.open(self.target())
    }

    fn navigation(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let parent = self.folder.parent();
        if ui
            .add_enabled(parent.is_some(), Button::new("Up"))
            .clicked()
        {
            return self.open(parent?.to_path_buf());
        }
        let home = env::home_dir();
        if ui
            .add_enabled(home.is_some(), Button::new("Home"))
            .clicked()
        {
            return self.open(home?);
        }
        let field = TextEdit::singleline(&mut self.location)
            .hint_text("Folder path")
            .desired_width(ui.available_width() - 76.0)
            .margin(6);
        let path = ui.add(field);
        if ui.button("Go").clicked()
            || (path.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
        {
            return self.go();
        }
        None
    }

    fn rows(&self, ui: &mut Ui) -> Option<PathBuf> {
        if self.entries.is_empty() {
            ui.set_min_height(ui.available_height());
            let _weak = ui.weak("No matching items in this folder.");
            return None;
        }
        ScrollArea::vertical()
            .id_salt(&self.folder)
            .auto_shrink([false, false])
            .show_rows(ui, 30.0, self.entries.len(), |ui, range| {
                for entry in self.entries.get(range)? {
                    let name = RichText::new(&entry.name).size(15.0);
                    let button = if entry.folder {
                        Button::selectable(false, name)
                            .right_text(RichText::new("Folder  >").weak())
                    } else {
                        Button::selectable(false, name.color(ACCENT)).right_text("Open")
                    };
                    if ui
                        .add_sized([ui.available_width(), 30.0], button.truncate())
                        .on_hover_text(entry.path.display().to_string())
                        .clicked()
                    {
                        return Some(entry.path.clone());
                    }
                }
                None
            })
            .inner
    }

    #[expect(
        clippy::option_option,
        reason = "Distinguish browsing, cancellation and a selected path"
    )]
    pub(super) fn draw(&mut self, ui: &mut Ui) -> Option<Option<PathBuf>> {
        if ui.input_mut(|state| state.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            return Some(None);
        }
        egui::Frame::NONE
            .inner_margin(18)
            .show(ui, |ui| {
                ui.spacing_mut().interact_size.y = 28.0;
                let (title, hint) = self.kind.description();
                let _heading = ui.heading(title);
                let _label = ui.label(hint);
                ui.add_space(8.0);
                if let Some(file) = ui.horizontal(|ui| self.navigation(ui)).inner {
                    return Some(Some(file));
                }
                if let Some(message) = &self.error {
                    let _colored_label = ui.colored_label(Color32::LIGHT_RED, message);
                }
                let _separator = ui.separator();
                let size = vec2(
                    ui.available_width(),
                    (ui.available_height() - 55.0).max(80.0),
                );
                let clicked = ui.allocate_ui(size, |ui| self.rows(ui)).inner;
                if let Some(path) = clicked
                    && let Some(file) = self.open(path)
                {
                    return Some(Some(file));
                }
                let _separator = ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        return Some(None);
                    }
                    if ui.checkbox(&mut self.hidden, "Show hidden items").changed() {
                        self.refresh();
                    }
                    if matches!(self.kind, Kind::Folder | Kind::Firmware) {
                        let button = Button::new(
                            RichText::new("Use this folder")
                                .color(Color32::BLACK)
                                .strong(),
                        )
                        .fill(ACCENT)
                        .min_size(vec2(144.0, 32.0));
                        ui.add_space((ui.available_width() - 158.0).max(0.0));
                        if ui.add(button).clicked() {
                            let path = self.target();
                            if path.is_dir() && path.read_dir().is_ok() {
                                return Some(Some(path));
                            }
                            self.error = Some("Choose an existing, readable folder.".into());
                        }
                    }
                    None
                })
                .inner
            })
            .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Pos2, RawInput, Rect};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Directory(PathBuf);

    impl Drop for Directory {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    fn fixture(name: &str) -> io::Result<Directory> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "thd75-browser-{name}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        let dir = Directory(path);
        for name in [
            "Radio.EXE",
            "test.bin",
            "Backup.D75",
            "Station.WAV",
            "ignored.txt",
            ".hidden.exe",
        ] {
            drop(fs::File::create_new(dir.0.join(name))?);
        }
        fs::create_dir(dir.0.join("sections"))?;
        Ok(dir)
    }

    #[test]
    fn list_by_kind_and_navigate_relative_to_current_folder()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = fixture("listing")?;
        for (kind, file) in [
            (Kind::Firmware, Some("Radio.EXE")),
            (Kind::Boot, Some("test.bin")),
            (Kind::Config, Some("Backup.D75")),
            (Kind::Audio, Some("Station.WAV")),
            (Kind::Folder, None),
        ] {
            let initial = dir.0.join(file.unwrap_or("a missing folder"));
            let mut browser = Browser::new(kind, &initial);
            assert_eq!(browser.folder, dir.0);
            assert_eq!(
                browser
                    .entries
                    .iter()
                    .map(|entry| entry.name.as_str())
                    .collect::<Vec<_>>(),
                std::iter::once("sections").chain(file).collect::<Vec<_>>()
            );
            browser.location = "ignored.txt".into();
            assert_eq!(browser.go(), None);
            assert!(browser.error.is_some());
            browser.location = "sections".into();
            assert_eq!(browser.go(), None);
            assert_eq!(browser.folder, dir.0.join("sections").canonicalize()?);
            assert_eq!(browser.error, None);
            if let Some(name) = file {
                browser.location = format!("../{name}");
                assert_eq!(browser.go(), Some(initial.canonicalize()?));
            }
        }
        assert_eq!(list(&dir.0, Kind::Firmware, true)?.len(), 3);
        assert_eq!(
            Browser::new(Kind::Folder, Path::new("")).folder,
            env::current_dir()?
        );
        Ok(())
    }

    #[test]
    fn pointer_can_select_a_file_or_directory_and_cancel() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = fixture("pointer")?;
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(730.0, 455.0));
        for (label, expected) in [
            ("Radio.EXE", Some(dir.0.join("Radio.EXE"))),
            ("Use this folder", Some(dir.0.clone())),
            ("Cancel", None),
        ] {
            let mut browser = Browser::new(Kind::Firmware, &dir.0);
            let ctx = Context::default();
            let mut result = None;
            let mut draw = |events| {
                let input = RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..RawInput::default()
                };
                ctx.run_ui(input, |ui| {
                    result = browser.draw(ui).or_else(|| result.take());
                })
            };
            let out = draw(Vec::new());
            let pos = out.shapes.iter().find_map(|graphic| {
                if let egui::Shape::Text(text) = &graphic.shape
                    && text.galley.text() == label
                {
                    return Some(text.visual_bounding_rect().center());
                }
                None
            });
            out.drop_without_applying_deltas();
            let pos = pos.ok_or_else(|| io::Error::other(format!("missing {label}")))?;
            assert!(screen.contains(pos), "{label} outside browser");
            for pressed in [true, false] {
                draw(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ])
                .drop_without_applying_deltas();
            }
            assert_eq!(result, Some(expected), "{label}");
        }
        Ok(())
    }
}
