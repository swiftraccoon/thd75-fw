// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Local firmware selection and virtual radio setup. The open radio stays
//! paused and owns its profile lock until the user actually switches.

use std::{
    env, fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Button, Color32, Context, RichText, Ui};
use thd75_emu::{CatalogPatch, DspMode, Radio};

use crate::{
    App, Source,
    browser::{Browser, Kind},
    capture,
};

mod backups;
mod projects;

const ACCENT: Color32 = Color32::from_rgb(110, 218, 203);
const INK: Color32 = Color32::from_rgb(17, 22, 30);

pub(super) fn restore(
    radio: &mut Radio,
    path: &Path,
    prepared: Option<&(thd75_emu::VirtualBackup, bool)>,
) -> Result<()> {
    if let Some((backup, verify)) = prepared {
        if *verify {
            ensure!(
                radio.check_config(backup.bytes())?.identical(),
                "Merged backup changed on re-export. Original settings preserved."
            );
        }
        return radio.import_config(backup.bytes());
    }
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut data = Vec::new();
    let _ = file
        .take(Radio::CONFIG_SIZE as u64 + 1)
        .read_to_end(&mut data)?;
    radio.import_config(&data)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Replay,
    Firmware,
    Profile,
    Output,
    Import,
    Patch,
    Boot,
}

impl Field {
    const fn kind(self) -> Kind {
        match self {
            Self::Replay => Kind::Replay,
            Self::Firmware => Kind::Firmware,
            Self::Import => Kind::Config,
            Self::Boot => Kind::Boot,
            Self::Profile | Self::Output | Self::Patch => Kind::Folder,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Replay => "Replay file",
            Self::Firmware => "Firmware",
            Self::Profile => "Profile folder",
            Self::Output => "Save files to",
            Self::Import => "Restore .D75",
            Self::Boot => "Boot Program",
            Self::Patch => "Edited sections",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Storage {
    Temporary,
    Named,
    Directory,
}

struct Setup {
    backups: backups::Preview,
    editor: Option<projects::Editor>,
    draft: Source,
    browser: Option<(Field, Browser)>,
    storage: Storage,
    name: String,
    names: Vec<String>,
    error: Option<String>,
    replace: bool,
    initial_output: Option<PathBuf>,
    initial_pair: bool,
}

fn named_root() -> Result<PathBuf> {
    Ok(env::home_dir()
        .context("No home directory. Choose a profile folder.")?
        .join(".thd75-fw"))
}

pub(super) fn named_profile(name: &str) -> Result<PathBuf> {
    let name = name.trim();
    ensure!(
        matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        ) && !name.contains(['/', '\\', ':'])
            && !name.starts_with('.')
            && !name.chars().any(char::is_control),
        "Choose a profile name without dots at the start or path separators."
    );
    Ok(named_root()?.join(name))
}

fn profiles() -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(root) = named_root()
        && let Ok(entries) = root.read_dir()
    {
        for entry in entries.flatten() {
            if entry.path().join("radio.profile").is_file()
                && let Ok(name) = entry.file_name().into_string()
                && named_profile(&name).is_ok()
            {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

impl Setup {
    fn new(source: Option<Source>) -> Self {
        let draft = source.unwrap_or_else(|| Source {
            directory: ["../ref/extracted", "ref/extracted"]
                .into_iter()
                .map(PathBuf::from)
                .find(|p| p.join("FIRMWARE_0x00200000.bin").is_file())
                .unwrap_or_default(),
            guide: None,
            boot_input: 0,
            record: false,
            profile: None,
            capture: None,
            import: None,
            prepared: None,
            boot: None,
            patched: None,
            catalog: None,
            project: None,
            compare: false,
            paused: false,
            dsp: DspMode::default(),
        });
        let mut name = String::new();
        let storage = draft.profile.as_ref().map_or(Storage::Temporary, |path| {
            if let Some(label) = path.file_name().and_then(|s| s.to_str())
                && named_profile(label).as_deref().ok() == Some(path.as_path())
            {
                label.clone_into(&mut name);
                Storage::Named
            } else {
                Storage::Directory
            }
        });
        Self {
            editor: None,
            backups: backups::Preview::open(draft.import.as_deref()),
            initial_output: draft.capture.clone(),
            initial_pair: draft.compare,
            draft,
            browser: None,
            storage,
            name,
            names: profiles(),
            error: None,
            replace: false,
        }
    }

    fn select(&mut self, field: Field, path: Option<PathBuf>) {
        self.error = None;
        self.replace = false;
        match field {
            Field::Replay => {
                self.draft.guide = match path.map(crate::playback::Guide::read).transpose() {
                    Ok(guide) => guide,
                    Err(e) => {
                        self.error = Some(format!("{e:#}"));
                        None
                    }
                };
            }
            Field::Firmware => self.draft.directory = path.unwrap_or_default(),
            Field::Profile => self.draft.profile = path,
            Field::Output => self.draft.capture = path,
            Field::Import => {
                self.backups = backups::Preview::open(path.as_deref());
                self.draft.import = path;
            }
            Field::Patch => {
                self.draft.patched = path;
                if self.draft.patched.is_some() {
                    self.draft.catalog = None;
                    self.draft.project = None;
                } else if self.draft.catalog.is_none() && self.draft.project.is_none() {
                    self.draft.compare = false;
                }
            }
            Field::Boot => self.draft.boot = path,
        }
    }

    fn row(&mut self, ui: &mut Ui, field: Field) {
        let path = match field {
            Field::Replay => self
                .draft
                .guide
                .as_ref()
                .and_then(|guide| guide.file.as_ref()),
            Field::Firmware => Some(&self.draft.directory).filter(|p| !p.as_os_str().is_empty()),
            Field::Profile => self.draft.profile.as_ref(),
            Field::Output => self.draft.capture.as_ref(),
            Field::Import => self.draft.import.as_ref(),
            Field::Patch => self.draft.patched.as_ref(),
            Field::Boot => self.draft.boot.as_ref(),
        };
        let hint = match field {
            Field::Replay => "Browse a recording or drop a .txt file",
            Field::Firmware => "Select the updater or extracted sections",
            Field::Output => "Choose a folder for backups and screenshots",
            Field::Profile => "Select an existing directory",
            Field::Import => "Optional configuration backup",
            Field::Patch => "Optional local directory (replaces preview)",
            Field::Boot => "Start at application reset",
        };
        let value = path.map_or_else(|| hint.to_owned(), |p| p.display().to_string());
        let (browse, clear) = ui
            .horizontal(|ui| {
                let _add_sized = ui.add_sized([112.0, 30.0], egui::Label::new(field.label()));
                let width = ui.available_width() - 146.0;
                let choose = ui
                    .add_sized([width, 30.0], Button::new(&value).truncate())
                    .on_hover_text(&value)
                    .clicked();
                let open = ui.add_sized([74.0, 30.0], Button::new("Browse")).clicked();
                let clear = path.is_some() && ui.button("Clear").clicked();
                (choose || open, clear)
            })
            .inner;
        if browse {
            self.browser = Some((
                field,
                Browser::new(
                    field.kind(),
                    path.map_or_else(|| Path::new(""), PathBuf::as_path),
                ),
            ));
        } else if clear {
            self.select(field, None);
        }
    }

    fn storage(&mut self, ui: &mut Ui) {
        let old = self.storage;
        let _horizontal = ui.horizontal(|ui| {
            for (mode, title) in [
                (Storage::Temporary, "Temporary"),
                (Storage::Named, "Named radio"),
                (Storage::Directory, "Profile folder"),
            ] {
                let _selectable_value = ui.selectable_value(&mut self.storage, mode, title);
            }
        });
        if old != self.storage {
            self.replace = false;
        }
        match self.storage {
            Storage::Temporary => {
                let _weak =
                    ui.weak("Closing this radio discards its virtual settings, channels and card.");
            }
            Storage::Directory => self.row(ui, Field::Profile),
            Storage::Named => {
                let before = self.name.clone();
                let _horizontal = ui.horizontal(|ui| {
                    let _add = ui.add(
                        egui::TextEdit::singleline(&mut self.name)
                            .hint_text("New or existing name")
                            .desired_width(225.0)
                            .margin(6),
                    );
                    let _profiles = egui::ComboBox::from_id_salt("profiles")
                        .selected_text("Open saved radio")
                        .show_ui(ui, |ui| {
                            if self.names.is_empty() {
                                let _weak = ui.weak("No saved radios yet");
                            }
                            for option in &self.names {
                                let _selectable_value =
                                    ui.selectable_value(&mut self.name, option.clone(), option);
                            }
                        });
                });
                if self.name != before {
                    self.replace = false;
                }
                if let Ok(path) = named_profile(&self.name) {
                    let _weak = ui.weak(path.display().to_string());
                }
            }
        }
    }

    fn source(&self) -> Result<Source> {
        let mut source = self.draft.clone();
        ensure!(
            source.directory.is_file() || source.directory.is_dir(),
            "Select a local V1.03 updater or sections folder."
        );
        if let Some(guide) = &source.guide {
            if guide.file.is_none() {
                source.boot_input = 0;
                source.dsp = guide.default_dsp();
                source.project = None;
                source.catalog = None;
                source.patched = None;
            }
            guide.validate_dsp(source.dsp)?;
            source.compare = false;
            source.record = false;
            source.profile = None;
            source.import = None;
            source.prepared = None;
            source.capture = None;
            source.paused = true;
            return Ok(source);
        }
        if source.compare {
            ensure!(
                source.patched.is_some() || source.catalog.is_some() || source.project.is_some(),
                "Choose edited firmware for comparison."
            );
            source.profile = None;
            source.record = false;
            source.import = None;
            source.prepared = None;
            source.capture = None;
            source.paused = true;
            return Ok(source);
        }
        source.profile = match self.storage {
            Storage::Temporary => None,
            Storage::Named => Some(named_profile(&self.name)?),
            Storage::Directory => Some(source.profile.context("Select a profile folder.")?),
        };
        source.record &= source.profile.is_none() && source.import.is_none();
        if let Some(path) = source.capture.as_mut() {
            *path = capture::directory(path, false)?;
        }
        if let Some(import) = &source.import {
            ensure!(
                self.replace,
                "Confirm the settings restore before starting."
            );
            ensure!(
                source.dsp != DspMode::Timeout,
                "Restoring settings requires DSP firmware or DSP reply."
            );
            ensure!(import.is_file(), "Choose a local .D75 file.");
            source.prepared = self.backups.selected()?;
        }
        Ok(source)
    }

    fn draw(&mut self, ui: &mut Ui, current: bool) -> Option<Choice> {
        if self.editor.is_some() {
            self.edit_project(ui);
            return None;
        }
        if self.backups.browse(ui, &mut self.replace) {
            return None;
        }
        if let Some((field, browser)) = &mut self.browser {
            if let Some(choice) = browser.draw(ui) {
                let field = *field;
                self.browser = None;
                if let Some(path) = choice {
                    self.select(field, Some(path));
                }
            }
            return None;
        }
        if let Some(path) = ui.input(|i| {
            i.raw
                .dropped_files
                .first()
                .map(|file| file.path().to_path_buf())
        }) {
            if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("toml"))
            {
                let mut editor = projects::Editor::new(&self.draft);
                editor.open_project(&path);
                self.editor = Some(editor);
                return None;
            }
            let field = if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("d75"))
            {
                Field::Import
            } else if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("txt"))
            {
                Field::Replay
            } else {
                Field::Firmware
            };
            self.select(field, Some(path));
        }
        let _ = ui.painter().rect_filled(ui.max_rect(), 0, INK);
        egui::ScrollArea::vertical()
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(26)
                    .show(ui, |ui| self.form(ui, current))
                    .inner
            })
            .inner
    }

    fn previews(&mut self, ui: &mut Ui) {
        let _row = ui.horizontal(|ui| {
            let _label = ui.add_sized([112.0, 30.0], egui::Label::new("Build"));
            let local = self.draft.patched.is_some();
            let custom = self.draft.project.is_some();
            let label = if custom {
                "Display project"
            } else if local {
                "Edited sections"
            } else {
                self.draft.catalog.map_or("Stock V1.03", CatalogPatch::name)
            };
            let _choice = egui::ComboBox::from_id_salt("preview")
                .width(194.0)
                .selected_text(label)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(
                            !local && !custom && self.draft.catalog.is_none(),
                            "Stock V1.03",
                        )
                        .clicked()
                    {
                        self.draft.catalog = None;
                        self.draft.project = None;
                        self.select(Field::Patch, None);
                    }
                    for patch in CatalogPatch::ALL {
                        if ui
                            .selectable_label(self.draft.catalog == Some(patch), patch.name())
                            .clicked()
                        {
                            self.replace = false;
                            self.draft.catalog = Some(patch);
                            self.draft.project = None;
                            self.draft.patched = None;
                        }
                    }
                    if ui.selectable_label(local, "Edited sections…").clicked() {
                        self.browser = Some((
                            Field::Patch,
                            Browser::new(
                                Kind::Folder,
                                self.draft
                                    .patched
                                    .as_deref()
                                    .unwrap_or_else(|| Path::new("")),
                            ),
                        ));
                    }
                });
            if ui
                .button("Customize")
                .on_hover_text("Combine patches, edit menu titles or open a saved project.")
                .clicked()
            {
                self.editor = Some(projects::Editor::new(&self.draft));
            }
            if self.draft.guide.is_some() {
                return;
            }
            let enabled = local || custom || self.draft.catalog.is_some();
            if ui
                .add_enabled(
                    enabled,
                    egui::Checkbox::new(&mut self.draft.compare, "Compare with stock"),
                )
                .changed()
            {
                self.replace = false;
            }
        });
        if let Some(project) = &self.draft.project {
            let _note = ui.weak(projects::summary(project));
        } else if self.draft.catalog == Some(CatalogPatch::Orange) {
            let _tip = ui.weak(
                "In Tools → Menus, open 906. Press Enter, Down, Enter, then Menu to see the theme.",
            );
        } else if self.draft.catalog == Some(CatalogPatch::ScreenCapture)
            && self.draft.guide.is_none()
        {
            let _tip = ui.weak("To test PF1, compare with stock and use Tools → Execution → Prepare PF1 and restart.");
        }
    }

    fn advanced(&mut self, ui: &mut Ui) {
        if self.built_in_guide() {
            let _boot = ui.collapsing("Optional boot program", |ui| self.row(ui, Field::Boot));
            return;
        }
        let _collapsing = ui.collapsing("Edited firmware, boot and timing", |ui| {
            self.row(ui, Field::Patch);
            self.row(ui, Field::Boot);
            if ui
                .add(egui::Slider::new(&mut self.draft.boot_input, 0..=15).text("Startup input"))
                .on_hover_text(
                    "Try 12 or 15 for additional menu titles. Use a separate profile for each input.",
                ).changed() { self.replace=false; }
            let _horizontal = ui.horizontal_wrapped(|ui| {
                let _selectable_value =
                    ui.selectable_value(&mut self.draft.dsp, DspMode::Reply, "DSP reply");
                let _firmware = ui.selectable_value(&mut self.draft.dsp, DspMode::Firmware, "DSP firmware");
                let _selectable_value =
                    ui.selectable_value(&mut self.draft.dsp, DspMode::Timeout, "DSP timeout");
                if !self.draft.compare && self.draft.guide.is_none() {
                    let _checkbox = ui.checkbox(&mut self.draft.paused, "Pause automatic ticks");
                }
            });
            if self.draft.dsp == DspMode::Firmware {
                let _note = ui.weak(
                    "The ARM and DSP run together. Unsupported commands stop execution. Select DSP reply to inject decoded reports.",
                );
            }
            let _note = ui.weak(
                "Use trusted, same-length V1.03 edits. Choose a separate profile for each build.",
            );
        });
    }

    fn guides(&mut self, ui: &mut Ui) {
        use crate::playback::{DEMOS, Guide};
        let _row = ui.horizontal(|ui| {
            let _label = ui.strong("Learn");
            let selected = self.draft.guide.as_ref().map(|g| g.title.clone());
            let _demo = egui::ComboBox::from_id_salt("guide")
                .width(172.0)
                .selected_text(selected.as_deref().unwrap_or("Free play"))
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(selected.is_none(), "Free play")
                        .clicked()
                    {
                        self.draft.guide = None;
                    }
                    for &(id, title, _) in DEMOS {
                        if ui
                            .selectable_label(selected.as_deref() == Some(title), title)
                            .clicked()
                        {
                            match Guide::demo(id) {
                                Ok(guide) => {
                                    self.error = None;
                                    self.draft.guide = Some(guide);
                                }
                                Err(error) => self.error = Some(format!("{error:#}")),
                            }
                        }
                    }
                });
            if ui.button("Open replay…").clicked() {
                let path = self
                    .draft
                    .guide
                    .as_ref()
                    .and_then(|guide| guide.file.as_deref())
                    .unwrap_or_else(|| Path::new(""));
                self.browser = Some((Field::Replay, Browser::new(Kind::Replay, path)));
            }
            if selected.is_some() {
                if ui.button("Clear guide").clicked() {
                    self.draft.guide = None;
                }
            } else {
                let _hint = ui.weak("Choose a tutorial or drop a .txt recording.");
            }
        });
    }

    fn built_in_guide(&self) -> bool {
        self.draft
            .guide
            .as_ref()
            .is_some_and(|guide| guide.file.is_none())
    }

    fn session_options(&mut self, ui: &mut Ui) {
        if !self.built_in_guide() {
            self.previews(ui);
        }
        if let Some(guide) = &self.draft.guide {
            if let Some(path) = &guide.file {
                let _file = ui.label(path.display().to_string());
            } else {
                let _mode = ui.weak(if guide.default_dsp() == DspMode::Reply {
                    "This guide uses stock settings, input 0 and simulated DSP reports."
                } else {
                    "This guide uses stock settings, input 0 and DSP firmware."
                });
            }
            let _note = ui.colored_label(
                ACCENT,
                "Playback uses one temporary radio. Profiles, restores and exports stay off.",
            );
        } else if self.draft.compare {
            let _note = ui.colored_label(ACCENT, "Two temporary radios start paused. Each key goes to both. Profiles and exports are disabled.");
        } else {
            self.storage(ui);
            let _separator = ui.separator();
            self.row(ui, Field::Output);
            self.row(ui, Field::Import);
            let can_record = self.storage == Storage::Temporary && self.draft.import.is_none();
            if !can_record {
                self.draft.record = false;
            }
            let _record = ui
                .add_enabled(can_record, egui::Checkbox::new(&mut self.draft.record, "Record a replay"))
                .on_hover_text(
                    "Use a fresh temporary radio. Keys, text, coordinates and ticks stay in memory until you save in Tools → Execution.",
                );
            if self.draft.import.is_some() {
                self.preview_backup(ui);
                let _confirm = ui.checkbox(
                    &mut self.replace,
                    "Replace all settings and channels with the base backup plus any selected changes.",
                );
            }
        }
    }

    fn form(&mut self, ui: &mut Ui, current: bool) -> Option<Choice> {
        ui.set_max_width(880.0);
        ui.spacing_mut().item_spacing.y = 9.0;
        let _label = ui.label(
            RichText::new("TH-D75    /    OFFLINE EMULATOR")
                .color(ACCENT)
                .size(14.0)
                .strong(),
        );
        let _heading = ui.heading(RichText::new("Open a virtual radio").size(27.0));
        let _intro = ui.label(
            "Drop TH-D75_V103_e.exe or an extracted folder here. All firmware stays on this computer.",
        );
        self.row(ui, Field::Firmware);
        let _separator = ui.separator();
        self.guides(ui);
        self.session_options(ui);
        self.advanced(ui);
        if let Some(error) = &self.error {
            let _colored_label = ui.colored_label(Color32::LIGHT_RED, error);
        }
        if current {
            let _weak = ui.weak(
                "Opening another radio closes the current session and discards unsaved changes.",
            );
        }
        ui.horizontal(|ui| {
            if ui
                .add_sized(
                    [152.0, 38.0],
                    Button::new(
                        RichText::new(if self.draft.guide.is_some() {
                            "Open guide"
                        } else if self.draft.compare {
                            "Compare builds"
                        } else {
                            "Start radio"
                        })
                        .color(INK)
                        .strong(),
                    )
                    .fill(ACCENT),
                )
                .clicked()
            {
                match self.source() {
                    Ok(source) => return Some(Choice::Start(Box::new(source))),
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
            if current && ui.button("Resume current radio").clicked() {
                return Some(Choice::Resume);
            }
            if current
                && !self.initial_pair
                && self.draft.guide.is_none()
                && !self.draft.compare
                && self.draft.capture != self.initial_output
                && ui
                    .button("Apply folder and resume")
                    .on_hover_text("Change only the output folder for the running radio.")
                    .clicked()
            {
                match self
                    .draft
                    .capture
                    .as_deref()
                    .map(|path| capture::directory(path, false))
                    .transpose()
                {
                    Ok(output) => return Some(Choice::Output(output)),
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
            None
        })
        .inner
    }
}

enum Choice {
    Start(Box<Source>),
    Resume,
    Output(Option<PathBuf>),
}

pub(super) struct Desktop {
    app: Option<App>,
    setup: Option<Setup>,
}

impl Desktop {
    pub(super) fn new(source: Option<Source>, ctx: &Context) -> Result<Self> {
        ctx.set_theme(egui::Theme::Dark);
        let app = source.map(|s| App::new(s, ctx)).transpose()?;
        let setup = app.is_none().then(|| Setup::new(None));
        Ok(Self { app, setup })
    }

    fn draw(&mut self, ui: &mut Ui) {
        if let Some(setup) = &mut self.setup {
            match setup.draw(ui, self.app.is_some()) {
                Some(choice @ (Choice::Resume | Choice::Output(_))) => {
                    if let Some(app) = &mut self.app {
                        if let Choice::Output(path) = choice {
                            app.source.capture = path;
                            app.export = None;
                        }
                        app.setup = false;
                        app.pace.reset();
                    }
                    self.setup = None;
                }
                Some(Choice::Start(source)) => {
                    // Release the old lock before re-opening the same profile.
                    drop(self.app.take());
                    match App::new(*source, ui.ctx()) {
                        Ok(app) => {
                            self.app = Some(app);
                            self.setup = None;
                        }
                        Err(error) => setup.error = Some(format!("{error:#}")),
                    }
                }
                None => return,
            }
            ui.ctx().request_repaint();
        } else if let Some(app) = &mut self.app {
            app.draw(ui);
            if app.setup {
                let mut draft = app.source.clone();
                draft.paused = app.pace.paused;
                self.setup = Some(Setup::new(Some(draft)));
                ui.ctx().request_repaint();
            }
        }
    }
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui);
    }
}

#[cfg(test)]
mod tests;
