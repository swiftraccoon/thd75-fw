// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Build a portable recipe, preview it on a verified base and return to
//! Setup. Edits stay local to this screen until the user chooses Apply.

use super::{ACCENT, Browser, CatalogPatch, Color32, Kind, Path, PathBuf, Setup, Source, Ui, egui};
use anyhow::{Result, ensure};
use thd75_emu::{Images, Project};

mod studio;

fn hex([red, green, blue]: [u8; 3]) -> String {
    format!("#{red:02X}{green:02X}{blue:02X}")
}

pub(super) fn summary(project: &Project) -> String {
    let mut parts = Vec::new();
    if let Some(theme) = project.theme {
        parts.push(format!("Menu 906   {}", hex(theme)));
    }
    if let Some(icons) = project.icons {
        parts.push(format!("Icons   {}", hex(icons)));
    }
    if project.logo.is_some() {
        parts.push("Startup logo".into());
    }
    if project.capture {
        parts.push("PF screen capture".into());
    }
    if !project.titles.is_empty() {
        parts.push(format!("Menu title edits   {}", project.titles.len()));
    }
    for (name, count) in [
        ("Graphics", project.artwork.len()),
        ("Glyphs", project.glyphs.len()),
        ("Keys", project.keys.len()),
    ] {
        if count > 0 {
            parts.push(format!("{name}   {count}"));
        }
    }
    parts.join("     ·     ")
}

struct Samples {
    stock: Images,
    strip: egui::TextureHandle,
    accent: [u8; 3],
}

#[derive(Default)]
pub(super) struct Editor {
    draft: Project,
    studio: studio::Studio,
    samples: Option<Samples>,
    logo_picker: bool,
    browser: Option<(Kind, Browser)>,
    location: String,
    titles: Vec<(Vec<String>, String)>,
    filter: String,
    edited_only: bool,
    error: Option<String>,
    notice: Option<String>,
}

impl Editor {
    pub(super) fn new(source: &Source) -> Self {
        Self {
            draft: source.project.clone().unwrap_or_else(|| Project {
                theme: (source.catalog == Some(CatalogPatch::Orange)).then_some(Project::ORANGE),
                capture: source.has_patch(CatalogPatch::ScreenCapture),
                ..Project::default()
            }),
            ..Self::default()
        }
    }

    pub(super) fn open_project(&mut self, path: &Path) {
        self.error = None;
        self.notice = None;
        match Project::read(path) {
            Ok(recipe) => {
                self.draft = recipe;
                self.samples = None;
                self.studio = studio::Studio::default();
                self.location = path.display().to_string();
                self.filter.clear();
                self.edited_only = false;
                self.notice = Some("Loaded. Use a new filename to save your changes.".into());
            }
            Err(e) => self.error = Some(format!("Cannot open {}. {e:#}", path.display())),
        }
    }

    fn browse(&mut self, ui: &mut Ui) -> bool {
        if let Some((kind, browser)) = &mut self.browser {
            if let Some(choice) = browser.draw(ui) {
                let kind = *kind;
                self.browser = None;
                if let Some(path) = choice {
                    if matches!(kind, Kind::Project) {
                        self.open_project(&path);
                    } else if matches!(kind, Kind::Artwork) {
                        self.import_artwork(&path, self.logo_picker);
                    } else {
                        let filename = Path::new(&self.location)
                            .file_name()
                            .unwrap_or_else(|| "display.toml".as_ref());
                        self.location = path.join(filename).display().to_string();
                    }
                }
            }
            return true;
        }
        if let Some(path) = ui.input(|i| {
            i.raw
                .dropped_files
                .first()
                .map(|file| file.path().to_path_buf())
        }) {
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            {
                self.import_artwork(&path, false);
            } else {
                self.open_project(&path);
            }
        }
        false
    }

    fn files(&mut self, ui: &mut Ui, stock: &Path) {
        let _row = ui.horizontal(|ui| {
            if ui.button("Open project").clicked() {
                self.browser = Some((
                    Kind::Project,
                    Browser::new(Kind::Project, Path::new(&self.location)),
                ));
            }
            let _path = ui.add(
                egui::TextEdit::singleline(&mut self.location)
                    .hint_text("Save as a new .toml file")
                    .desired_width((ui.available_width() - 270.0).max(80.0)),
            );
            if ui.button("Folder…").clicked() {
                self.browser = Some((
                    Kind::Folder,
                    Browser::new(Kind::Folder, Path::new(&self.location)),
                ));
            }
            if ui.button("Save as").clicked() {
                self.error = None;
                self.notice = None;
                match self.save(stock, false) {
                    Ok(()) => self.notice = Some(format!("Saved a copy to {}", self.location)),
                    Err(e) => self.error = Some(format!("Cannot save. {e:#}")),
                }
            }
            if ui
                .button("Export patch")
                .on_hover_text("Private TOML patch with expected stock bytes. Use Save as for a portable project.")
                .clicked()
            {
                self.error = None;
                self.notice = None;
                match self.save(stock, true) {
                    Ok(()) => self.notice = Some(format!(
                        "Saved a private patch to {}. It contains expected stock bytes.",
                        self.location
                    )),
                    Err(e) => self.error = Some(format!("Cannot export. {e:#}")),
                }
            }
        });
    }

    fn save(&self, stock: &Path, manifest: bool) -> Result<()> {
        let path = PathBuf::from(&self.location);
        ensure!(
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("toml")),
            "Choose a new .toml file."
        );
        ensure!(!path.exists(), "File exists. Choose a new name.");
        if manifest {
            return self.draft.export_patch(stock, &path);
        }
        drop(self.draft.load(stock, None)?);
        self.draft.save(&path)
    }

    fn show_icons(&mut self, ui: &mut Ui, stock: &Path) -> Result<()> {
        let Some(accent) = self.draft.icons.or(self.draft.theme) else {
            self.samples = None;
            return Ok(());
        };
        let image = |images: &Images| -> Result<egui::ColorImage> {
            Ok(egui::ColorImage::from_rgb(
                [192, 24],
                &self.draft.icon_samples(images)?,
            ))
        };
        if let Some(preview) = &mut self.samples {
            if preview.accent != accent {
                preview
                    .strip
                    .set(image(&preview.stock)?, egui::TextureOptions::NEAREST);
                preview.accent = accent;
            }
            let close = ui
                .horizontal(|ui| {
                    let _image = ui.image((preview.strip.id(), egui::vec2(384.0, 48.0)));
                    ui.button("Hide icons").clicked()
                })
                .inner;
            if close {
                self.samples = None;
            }
        } else if ui.button("Preview icons").clicked() {
            let stock = Images::load(stock, None)?;
            let strip =
                ui.ctx()
                    .load_texture("V1.03 icons", image(&stock)?, egui::TextureOptions::NEAREST);
            self.samples = Some(Samples {
                stock,
                strip,
                accent,
            });
        }
        Ok(())
    }

    fn patches(&mut self, ui: &mut Ui) {
        let _row = ui.horizontal(|ui| {
            let mut themed = self.draft.theme.is_some();
            if ui.checkbox(&mut themed, "Theme on black").changed() {
                self.draft.theme = themed.then_some(Project::ORANGE);
                self.draft.icons = None;
            }
            if let Some(accent) = &mut self.draft.theme {
                let _swatch = ui.color_edit_button_srgb(accent);
                let _hex = ui.monospace(hex(*accent));
                for (name, rgb) in [
                    ("Orange", Project::ORANGE),
                    ("Ocean", [8, 194, 234]),
                    ("Mint", [92, 235, 155]),
                ] {
                    if ui.button(name).clicked() {
                        *accent = rgb;
                    }
                }
            }
        });
        if let Some(theme) = self.draft.theme {
            let _row = ui.horizontal(|ui| {
                let mut split = self.draft.icons.is_some();
                if ui.checkbox(&mut split, "Separate icon color").changed() {
                    self.draft.icons = split.then_some(theme);
                }
                if let Some(icons) = &mut self.draft.icons {
                    let _swatch = ui.color_edit_button_srgb(icons);
                    let _hex = ui.monospace(hex(*icons));
                }
                let _help = ui.weak("Select the second choice in menu 906 to see this theme.");
            });
        }
        let _row = ui.horizontal(|ui| {
            let _capture = ui.checkbox(&mut self.draft.capture, "PF screen capture");
            let _note = ui.weak("Use PF assignments for a shortcut or compare with factory keys.");
        });
    }

    fn titles(&mut self, ui: &mut Ui, stock: &Path) {
        let _row = ui.horizontal(|ui| {
            let _heading = ui.strong("English menu titles");
            if self.titles.is_empty() {
                if ui.button("Read titles").clicked() {
                    self.error = None;
                    match Project::menu_titles(stock) {
                        Ok(titles) => self.titles = titles,
                        Err(e) => {
                            self.error =
                                Some(format!("Cannot read the selected V1.03 files. {e:#}"));
                        }
                    }
                }
            } else {
                let _search = ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .desired_width(210.0)
                        .hint_text("Search by code or name"),
                );
                let _edited = ui.checkbox(&mut self.edited_only, "Edited only");
            }
            let _count = ui.weak(format!("{} edits", self.draft.titles.len()));
        });
        if self.titles.is_empty() {
            return;
        }
        let _note =
            ui.weak("Up to 19 printable ASCII characters. Codes on the same row share a title.");
        let needle = self.filter.trim().to_ascii_lowercase();
        let _rows = egui::ScrollArea::vertical()
            .id_salt("titles")
            .max_height(166.0)
            .show(ui, |ui| {
                for (codes, original) in &self.titles {
                    let Some(primary) = codes.first() else {
                        continue;
                    };
                    let active = codes.iter().find_map(|c| self.draft.titles.get(c));
                    let edited = active.is_some();
                    let value = active.unwrap_or(original);
                    let list = codes.join(" / ");
                    if (self.edited_only && !edited)
                        || !format!("{list} {original} {value}")
                            .to_ascii_lowercase()
                            .contains(&needle)
                    {
                        continue;
                    }
                    let mut title = value.clone();
                    let _row = ui.horizontal(|ui| {
                        let names = if primary == "410" {
                            format!("{list}    {original} + group 41-")
                        } else {
                            format!("{list}    {original}")
                        };
                        let _names = ui.add_sized([260.0, 26.0], egui::Label::new(names).wrap());
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut title)
                                .id_salt(("label", primary))
                                .desired_width(215.0)
                                .char_limit(19),
                        );
                        let reset = ui.add_enabled(edited, egui::Button::new("Reset")).clicked();
                        if response.changed() || reset {
                            for code in codes {
                                drop(self.draft.titles.remove(code));
                            }
                            if !reset && title != *original {
                                drop(self.draft.titles.insert(primary.clone(), title));
                            }
                        }
                    });
                }
            });
    }
}

enum Action {
    Apply,
    Cancel,
}

impl Editor {
    fn form(&mut self, ui: &mut Ui, stock: &Path) -> Option<Action> {
        ui.set_max_width(880.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        let _title = ui.heading("Display project");
        let _help =
            ui.weak("Start from verified V1.03. Save only the recipe. Changes run in memory.");
        self.files(ui, stock);
        let _line = ui.separator();
        if let Err(e) = self.customize(ui, stock) {
            self.error = Some(format!("Cannot preview. {e:#}"));
        }
        let _line = ui.separator();
        if let Some(message) = &self.error {
            let _error = ui.colored_label(Color32::LIGHT_RED, message);
        } else if let Some(message) = &self.notice {
            let _notice = ui.colored_label(ACCENT, message);
        }
        ui.horizontal(|ui| {
            if ui.button("Apply to setup").clicked() {
                match self.draft.load(stock, None) {
                    Ok(_) => return Some(Action::Apply),
                    Err(e) => self.error = Some(format!("Cannot preview. {e:#}")),
                }
            }
            if ui.button("Cancel").clicked() {
                return Some(Action::Cancel);
            }
            None
        })
        .inner
    }
}

impl Setup {
    pub(super) fn edit_project(&mut self, ui: &mut Ui) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if editor.browse(ui) {
            return;
        }
        let _ = ui.painter().rect_filled(ui.max_rect(), 0, super::INK);
        let action = egui::ScrollArea::vertical()
            .id_salt("project")
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(22)
                    .show(ui, |ui| editor.form(ui, &self.draft.directory))
                    .inner
            })
            .inner;
        if let Some(action) = action {
            if matches!(action, Action::Apply) {
                self.draft.project = Some(editor.draft.clone());
                self.draft.catalog = None;
                self.draft.patched = None;
                self.replace = false;
                self.error = None;
            }
            self.editor = None;
        }
    }
}
