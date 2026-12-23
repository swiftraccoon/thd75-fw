// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Interactive virtual signals, menu lookup and execution controls.
//! Snapshots stay with Unicorn. The UI receives only the current readings.

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Button, Color32, RichText, Ui};
use thd75_emu::dsp::Probe;
use thd75_emu::{CatalogPatch, DspMode, GuestState, MenuEntry, Radio, Snapshot, View};

use crate::{App, Pending, Source};

mod audio;
mod files;
mod memories;
pub(super) mod receiver;
mod script;
mod signals;

const ACCENT: Color32 = Color32::from_rgb(110, 218, 203);
const PROBES: [Probe; 5] = [
    Probe::Startup,
    Probe::Handshake,
    Probe::Stream,
    Probe::Receive,
    Probe::Continuous,
];

const fn probe_button(probe: Probe) -> (&'static str, &'static str) {
    match probe {
        Probe::Startup => (
            "DSP startup report",
            "Inspect the loaded DSP image and startup trace.",
        ),
        Probe::Handshake => (
            "DSP handshake",
            "Trace three DSP messages and twelve ARM commands through Home on a fresh guest.",
        ),
        Probe::Stream => (
            "DSP stream",
            "Compare 12 tagged frames with a separate DSP loopback run. The first packet stays unread.",
        ),
        Probe::Receive => (
            "DSP receive",
            "Compare band A with and without Monitor, then trace a synthetic impulse in a fresh guest.",
        ),
        Probe::Continuous => (
            "DSP continuous",
            "Trace buffered band A audio as the carrier drops and returns in one uninterrupted guest run.",
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    Audio(audio::Action),
    Checkpoint,
    SaveReplay,
    Files(files::Action),
    Memories(memories::Action),
    Lab(signals::Action),
    Signal(u32, u8),
    Clear,
    Scan,
    Stop,
    Direction(bool),
    Snapshot,
    Rewind,
    Refresh,
    DspReport(Probe),
    DspReceiver(receiver::Action),
    CopyProfile,
    Catalog,
    Select([u8; 3]),
    Draft(String),
    PreparePf1,
}

pub(super) struct Readings {
    recording_error: Option<&'static str>,
    draft: Option<String>,
    limit: Option<usize>,
    cpu: GuestState,
    frequencies: [u32; 2],
    levels: [u8; 2],
    open: [bool; 2],
    modes: [u8; 2],
    priority: Option<u32>,
    watching: bool,
    band: char,
    signals: Vec<(u32, u8)>,
    clips: Vec<u32>,
    saved: bool,
}

impl Readings {
    pub(super) fn read(
        radio: &Radio,
        saved: bool,
        recording_error: Option<&'static str>,
    ) -> Result<Self> {
        Ok(Self {
            recording_error,
            draft: radio.text_draft()?,
            limit: radio.text_limit()?,
            cpu: radio.guest_state()?,
            frequencies: radio.receiver_frequencies()?,
            levels: radio.signal_levels()?,
            open: radio.squelch_open()?,
            modes: radio.scan_modes()?,
            priority: radio.priority_frequency_hz()?,
            watching: radio.priority_enabled()?,
            band: radio.active_band()?,
            signals: radio.signals().iter().map(|(&f, &s)| (f, s)).collect(),
            clips: radio.dsp_audio_sources().collect(),
            saved,
        })
    }
}

pub(super) enum Reply {
    Audio(Vec<i32>),
    SavedReplay(std::path::PathBuf),
    DspReport(Probe, String),
    DspReceiver(Option<receiver::History>),
    Files(files::Reply),
    Memories(memories::Reply),
    Lab(signals::Reply),
    Notice(&'static str),
    Titles(Vec<MenuEntry>),
    Selected,
}

impl Reply {
    // Invalid name attempts leave the guest untouched. An actual recall
    // or tune request can affect the guest even if V1.03 declines it.
    pub(super) const fn accepted(&self) -> bool {
        !matches!(self,Self::Memories(reply) if !reply.accepted)
    }

    // A request can run successfully on both CPUs while the two guests
    // make different decisions, for example when selecting a memory.
    pub(super) fn decision(&self) -> Option<&str> {
        match self {
            Self::Notice(text) => Some(text),
            Self::Memories(data) => Some(&data.status),
            Self::Selected => Some("accepted"),
            Self::Audio(_)
            | Self::SavedReplay(_)
            | Self::DspReport(..)
            | Self::DspReceiver(_)
            | Self::Titles(_)
            | Self::Files(_)
            | Self::Lab(_) => None,
        }
    }
}

#[derive(Debug)]
struct InvalidDraft;

impl std::fmt::Display for InvalidDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Use the characters available in this editor. Callsigns and codes require uppercase.",
        )
    }
}

impl Action {
    // These failures leave the running guest usable. Execution and
    // context restoration errors must stop the worker before profile I/O.
    pub(super) fn recoverable(&self, error: &anyhow::Error) -> bool {
        match self {
            Self::Draft(_) => error.is::<InvalidDraft>(),
            Self::Files(a) => a.recoverable(error),
            Self::Memories(a) => a.recoverable(),
            Self::Lab(a) => a.recoverable(),
            Self::Audio(audio::Action::Listen) => false,
            Self::Audio(_)
            | Self::PreparePf1
            | Self::Catalog
            | Self::Snapshot
            | Self::Refresh
            | Self::CopyProfile => true,
            _ => false,
        }
    }

    pub(super) fn run(
        self,
        radio: &mut Radio,
        saved: &mut Option<Snapshot>,
        source: &Source,
        output: Option<&std::path::Path>,
    ) -> Result<Reply> {
        let message = match self {
            Self::SaveReplay | Self::Checkpoint | Self::DspReport(_) | Self::DspReceiver(_) => {
                anyhow::bail!("this action requires the session worker")
            }
            Self::Audio(action) => return action.run(radio, source),
            Self::Files(a) => return a.run(radio).map(Reply::Files),
            Self::Memories(a) => return a.run(radio).map(Reply::Memories),
            Self::Lab(a) => return a.run(radio).map(Reply::Lab),
            Self::Signal(hz, level) => {
                radio.set_signal(hz, level)?;
                if level == 0 {
                    "Signal removed."
                } else {
                    "Signal set. The firmware controls squelch."
                }
            }
            Self::Clear => {
                radio.clear_signals()?;
                "All virtual signals removed."
            }
            Self::Scan => {
                if radio.try_start_scan()? {
                    "Scan started. Close Tools to watch the LCD."
                } else {
                    "Scan did not start. Memory scan needs two eligible channels."
                }
            }
            Self::Direction(up) => {
                radio.scan_direction(up)?;
                "Scan direction changed."
            }
            Self::Stop => {
                radio.stop_scan()?;
                "Scan stopped."
            }
            Self::PreparePf1 => {
                ensure!(
                    source.compare
                        && source.has_patch(CatalogPatch::ScreenCapture)
                        && source
                            .project
                            .as_ref()
                            .is_none_or(|p| !p.keys.contains_key("940")),
                    "Use the PF capture comparison."
                );
                radio.preview_front_capture()?;
                "Both radios restarted. Close Tools and press 9 PF1 at Home. Check the comparison for an SD change."
            }
            Self::Snapshot => {
                *saved = Some(radio.snapshot()?);
                "Execution snapshot saved for this boot."
            }
            Self::Rewind => {
                radio.rewind(saved.as_ref().context("No snapshot for this boot.")?)?;
                "Snapshot restored."
            }
            Self::Refresh => {
                let edits = source
                    .patched
                    .as_deref()
                    .context("Choose edited sections in Setup.")?;
                let restart =
                    radio.refresh_edits(&source.directory, source.boot.as_deref(), edits)?;
                if restart {
                    "Edited firmware restarted at Home."
                } else {
                    "Labels updated. Reopen the menu to redraw."
                }
            }
            Self::CopyProfile => {
                radio.copy_profile(output.context("Choose a new radio name.")?)?;
                "Copy saved. Open it from Setup → Named radio. Your current session is unchanged."
            }
            Self::Catalog => return Ok(Reply::Titles(radio.menu_catalog()?)),
            Self::Draft(text) => {
                radio.validate_text_draft(&text).context(InvalidDraft)?;
                radio.set_text_draft(&text)?;
                return Ok(Reply::Selected);
            }
            Self::Select(code) => {
                radio.select_menu(std::str::from_utf8(&code)?)?;
                return Ok(Reply::Selected);
            }
        };
        Ok(Reply::Notice(message))
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Tab {
    #[default]
    Signals,
    Audio,
    Memories,
    Files,
    Lab,
    Menus,
    Profiles,
    Execution,
}

pub(super) struct Tools {
    pub(super) open: bool,
    tab: Tab,
    pub(super) audio: audio::Manager,
    memories: memories::Manager,
    files: files::Manager,
    lab: signals::Manager,
    readings: Option<Readings>,
    catalog: Vec<MenuEntry>,
    draft: String,
    query: String,
    name: String,
    frequency: String,
    strength: u8,
    saved_replay: Option<std::path::PathBuf>,
    dsp_report: Option<(Probe, String)>,
    dsp_receiver: Option<receiver::History>,
    message: Option<Result<&'static str>>,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            open: false,
            tab: Tab::Signals,
            audio: audio::Manager::default(),
            memories: memories::Manager::default(),
            files: files::Manager::default(),
            lab: signals::Manager::default(),
            readings: None,
            catalog: Vec::new(),
            draft: String::new(),
            query: String::new(),
            name: String::new(),
            frequency: "144.075".into(),
            strength: 128,
            saved_replay: None,
            dsp_report: None,
            dsp_receiver: None,
            message: None,
        }
    }
}

fn scan_description(active_mode: u8) -> String {
    let label = match active_mode & !0x10 {
        1 => "Band",
        2 => "Program",
        3 => "MHz",
        4 => "Memory",
        5 => "Call",
        7 => "Group link",
        _ => "Other",
    };
    let direction = if active_mode & 0x10 == 0 {
        "ascending"
    } else {
        "descending"
    };
    format!("{label} scan   {direction}")
}

fn frequency(hz: u32) -> String {
    format!("{}.{:06}", hz / 1_000_000, hz % 1_000_000)
}

// Keep the last Hz exact. A floating-point round trip can move the
// carrier one Hz away from the guest's selected channel.
fn parse_mhz(text: &str) -> Result<u32> {
    let text = text.trim();
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    ensure!(
        !whole.is_empty()
            && !text.ends_with('.')
            && part.len() <= 6
            && whole
                .bytes()
                .chain(part.bytes())
                .all(|b| b.is_ascii_digit()),
        "Enter MHz with up to six decimal places."
    );
    let hz = format!("{whole}{part:0<6}")
        .parse::<u32>()
        .context("Frequency out of range.")?;
    ensure!(hz > 0, "Enter a frequency above zero.");
    Ok(hz)
}

impl Tools {
    pub(super) fn live_audio(&self) -> bool {
        self.audio.enabled()
            && self
                .readings
                .as_ref()
                .is_some_and(|rx| !rx.clips.is_empty())
    }

    pub(super) fn playback_summary(&self) -> Option<String> {
        let data = self.readings.as_ref()?;
        let [a, b] = data.frequencies.map(frequency);
        let [av, bv] = data.levels;
        Some(format!("A  {a} MHz   ·   {av}      B  {b} MHz   ·   {bv}"))
    }

    pub(super) fn recording_error(&self) -> Option<&'static str> {
        self.readings.as_ref().and_then(|rx| rx.recording_error)
    }

    pub(super) fn accept(&mut self, readings: Readings, result: Option<Result<Reply>>) {
        // A restart, reload or unrelated reply invalidates both the
        // loaded image's report and the temporary receiver.
        self.dsp_report = None;
        self.dsp_receiver = None;
        if self
            .readings
            .as_ref()
            .and_then(|previous| previous.draft.as_ref())
            != readings.draft.as_ref()
        {
            self.draft = readings.draft.clone().unwrap_or_default();
        }
        self.readings = Some(readings);
        if let Some(result) = result {
            self.message = match result {
                Ok(Reply::Audio(samples)) => {
                    self.audio.listen(&samples);
                    Some(Ok("Advanced two seconds of guest time."))
                }
                Ok(Reply::Memories(reply)) => {
                    self.memories.accept(reply);
                    None
                }
                Ok(Reply::Files(reply)) => {
                    self.files.accept(reply);
                    None
                }
                Ok(Reply::Lab(reply)) => {
                    self.lab.accept(reply);
                    None
                }
                Ok(Reply::SavedReplay(path)) => {
                    self.saved_replay = Some(path);
                    Some(Ok("Replay saved."))
                }
                Ok(Reply::DspReport(probe, text)) => {
                    self.dsp_report = Some((probe, text));
                    None
                }
                Ok(Reply::DspReceiver(history)) => {
                    self.dsp_receiver = history;
                    None
                }
                Ok(Reply::Titles(list)) => {
                    self.catalog = list;
                    None
                }
                Ok(Reply::Selected) => {
                    self.open = false;
                    None
                }
                Ok(Reply::Notice(message)) => {
                    self.reset_lists();
                    Some(Ok(message))
                }
                Err(error) => Some(Err(error)),
            };
        }
    }
    fn reset_lists(&mut self) {
        self.audio.cancel_picker();
        self.dsp_report = None;
        self.dsp_receiver = None;
        self.catalog.clear();
        self.memories.reset();
        self.files.reset();
        self.lab.reset();
    }

    fn close(&mut self) {
        self.open = false;
        self.audio.cancel_picker();
        self.dsp_report = None;
        self.dsp_receiver = None;
    }

    fn footer(&self, ui: &mut Ui, pending: Pending) {
        let _separator = ui.separator();
        if pending != Pending::None {
            let _spinner = ui.spinner();
        } else if let Some(result) = &self.message {
            let _message = match result {
                Ok(msg) => ui.colored_label(ACCENT, *msg),
                Err(error) => ui.colored_label(Color32::LIGHT_RED, format!("{error:#}")),
            };
        } else {
            let _weak = ui.weak("Automatic ticks pause while Tools is open.");
        }
    }

    pub(super) fn editing_text(&self) -> bool {
        self.readings.as_ref().is_some_and(|rx| rx.draft.is_some())
    }

    pub(super) fn show(&mut self) {
        self.open = true;
        self.message = None;
        self.reset_lists();
        if let Some(text) = self.readings.as_ref().and_then(|rx| rx.draft.as_ref()) {
            self.tab = Tab::Menus;
            self.draft.clone_from(text);
        } else {
            self.tab = Tab::Signals;
        }
    }
    fn receiver(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        let mut next = None;
        let Some(rx) = &self.readings else {
            return None;
        };
        for (i, band) in ['A', 'B'].into_iter().enumerate() {
            let hz = *rx.frequencies.get(i)?;
            let mode = *rx.modes.get(i)?;
            let level = rx.levels.get(i)?;
            let squelch = if *rx.open.get(i)? { "OPEN" } else { "closed" };
            let active = rx.band == band;
            let _horizontal = ui.horizontal(|ui| {
                let _label = ui.label(
                    RichText::new(format!("{band}   {} MHz", frequency(hz)))
                        .monospace()
                        .color(if active { ACCENT } else { Color32::LIGHT_GRAY })
                        .size(16.0),
                );
                let _label = ui.label(format!("Level {level:3}     Squelch {squelch}"));
                if ui.button("Use frequency").clicked() {
                    self.frequency = frequency(hz);
                }
                if active
                    && ui
                        .add_enabled(
                            home,
                            Button::new(if mode == 0 { "Start scan" } else { "Stop scan" }),
                        )
                        .clicked()
                {
                    next = Some(if mode == 0 {
                        Action::Scan
                    } else {
                        Action::Stop
                    });
                }
            });
        }
        let [a, b] = rx.modes;
        let active_mode = if rx.band == 'A' { a } else { b };
        if active_mode != 0 {
            let _row = ui.horizontal(|ui| {
                let _text = ui.label(scan_description(active_mode));
                for (up, label) in [(false, "Down"), (true, "Up")] {
                    if ui.add_enabled(home, Button::new(label)).clicked() {
                        next = Some(Action::Direction(up));
                    }
                }
            });
        }
        if let Some(hz) = rx.priority {
            let _weak = ui.weak(format!(
                "Priority channel   {} MHz    {}",
                frequency(hz),
                if rx.watching { "Watching" } else { "Off" }
            ));
        }
        let _separator = ui.separator();
        let _horizontal = ui.horizontal(|ui| {
            let _label = ui.label("MHz");
            let _add = ui.add(egui::TextEdit::singleline(&mut self.frequency).desired_width(115.0));
            let _add = ui.add(egui::Slider::new(&mut self.strength, 1..=255).text("Level"));
            if ui.button("Set signal").clicked() {
                match parse_mhz(&self.frequency) {
                    Ok(hz) => next = Some(Action::Signal(hz, self.strength)),
                    Err(error) => self.message = Some(Err(error)),
                }
            }
            if ui
                .add_enabled(!rx.signals.is_empty(), Button::new("Clear all"))
                .clicked()
            {
                next = Some(Action::Clear);
            }
        });
        let _scroll = egui::ScrollArea::vertical()
            .max_height(99.0)
            .show(ui, |ui| {
                for &(hz, level) in &rx.signals {
                    let _horizontal = ui.horizontal(|ui| {
                        let _monospace =
                            ui.monospace(format!("{} MHz    {level:3}", frequency(hz)));
                        if ui.button("Edit").clicked() {
                            self.frequency = frequency(hz);
                            self.strength = level;
                        }
                        if ui.button("Remove").clicked() {
                            next = Some(Action::Signal(hz, 0));
                        }
                    });
                }
            });
        let _weak = ui.weak(
            "Levels are synthetic. Scan from an unlocked Home screen. Menu 130 sets resume behavior.",
        );
        next
    }

    fn menus(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        if let Some(rx) = &self.readings
            && let (Some(original), Some(limit)) = (&rx.draft, rx.limit)
        {
            let _title = ui.strong("Edit text");
            let _hint = ui.label(format!("Type up to {limit} keypad characters. After applying, press Enter to confirm or Esc to cancel."));
            let _entry = ui.add(
                egui::TextEdit::singleline(&mut self.draft)
                    .char_limit(limit)
                    .desired_width(560.0)
                    .hint_text("Enter text for this field"),
            );
            if ui
                .add_enabled(&self.draft != original, Button::new("Apply draft"))
                .clicked()
            {
                return Some(Action::Draft(self.draft.clone()));
            }
            return None;
        }
        let mut next = None;
        let _add = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Find a number, group or title")
                .desired_width(380.0),
        );
        if self.catalog.is_empty() {
            if self.message.is_none() || ui.button("Read menu list").clicked() {
                return Some(Action::Catalog);
            }
            return None;
        }
        let needle = self.query.trim().to_ascii_lowercase();
        let _weak =
            ui.weak("Select a visible title at Home. Some actions require the front-panel keys.");
        let _scroll = egui::ScrollArea::vertical()
            .max_height(238.0)
            .show(ui, |ui| {
                for item in &self.catalog {
                    let text = format!(
                        "{}    {}   /   {}   /   {}",
                        item.code, item.category, item.group, item.label
                    );
                    if !text.to_ascii_lowercase().contains(&needle) {
                        continue;
                    }
                    let text = if item.visible {
                        text
                    } else {
                        format!("{text}    (hidden)")
                    };
                    if ui
                        .add_enabled(item.visible && home, Button::new(text).frame(false))
                        .on_disabled_hover_text(if item.visible {
                            "Return to unlocked Home and stop scanning to select a menu."
                        } else {
                            match item.code.as_str() {
                                "710" => "Enable FM Radio Mode at Home.",
                                "105" | "136" | "946" => {
                                    "Start a temporary radio with input 8, 10 or 12 in Setup."
                                }
                                _ => "Start a temporary radio with input 9, 11, 13 or 15 in Setup.",
                            }
                        })
                        .clicked()
                        && let Ok(code) = item.code.as_bytes().try_into()
                    {
                        next = Some(Action::Select(code));
                    }
                }
            });
        next
    }

    pub(super) fn copy_path(&self) -> Result<std::path::PathBuf> {
        crate::desktop::named_profile(&self.name)
    }

    fn profiles(&mut self, ui: &mut Ui, source: &Source) -> Option<Action> {
        let _heading = ui.strong("Save an independent virtual radio");
        let _source = ui.label(source.profile.as_deref().map_or_else(
            || "Current radio is temporary.".to_owned(),
            |p| format!("Current radio   {}", p.display()),
        ));
        let _label = ui.label(
            "Copy committed settings, channels and the entire virtual SD card. Power cycle before copying to keep your latest tuning.",
        );
        let mut next = None;
        let _row = ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .hint_text("New radio name")
                    .desired_width(260.0),
            );
            if edit.changed() {
                self.message = None;
            }
            if ui
                .add_enabled(self.copy_path().is_ok(), Button::new("Save a copy"))
                .clicked()
            {
                next = Some(Action::CopyProfile);
            }
        });
        if !self.name.is_empty() {
            match self.copy_path() {
                Ok(path) => {
                    let _path = ui.monospace(path.display().to_string());
                }
                Err(error) => {
                    let _label = ui.colored_label(Color32::LIGHT_RED, error.to_string());
                }
            }
        }
        let _hint = ui.weak(
            "Existing radios stay intact. Use the same firmware and startup input to reopen a copy. Signals and snapshots stay in this session.",
        );
        next
    }

    fn execution(&mut self, ui: &mut Ui, source: &Source, ready: bool) -> Option<Action> {
        if let Some(history) = &self.dsp_receiver {
            return history.draw(ui).map(Action::DspReceiver);
        }
        let Some((probe, report)) = &self.dsp_report else {
            let inspect = ui.horizontal_wrapped(|ui| {
                let mut action = None;
                for probe in PROBES {
                    let (label, help) = probe_button(probe);
                    if ui.button(label).on_hover_text(help).clicked() {
                        action = Some(Action::DspReport(probe));
                    }
                }
                if let Some(start) = receiver::start_button(ui, source) {
                    action = Some(Action::DspReceiver(start));
                }
                action
            });
            return self.execution_controls(ui, source, ready).or(inspect.inner);
        };
        let (title, _) = probe_button(*probe);
        let mut back = false;
        let mut next = None;
        let _buttons = ui.horizontal_wrapped(|ui| {
            let _title = ui.strong(title);
            if ui.button("Copy report").clicked() {
                ui.ctx().copy_text(report.clone());
            }
            if ui.button("Refresh report").clicked() {
                next = Some(Action::DspReport(*probe));
            }
            back = ui.button("Back to execution").clicked();
        });
        let _scroll = egui::ScrollArea::both()
            .id_salt(title)
            .max_height(276.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let _label = ui.add(
                    egui::Label::new(RichText::new(report).monospace())
                        .extend()
                        .selectable(true),
                );
            });
        if back {
            self.dsp_report = None;
        }
        next
    }

    fn execution_controls(&self, ui: &mut Ui, source: &Source, ready: bool) -> Option<Action> {
        let mut next = None;
        let rx = self.readings.as_ref()?;
        let s = &rx.cpu;
        let _monospace = ui.monospace(format!(
            "PC  {:#010x}   SP  {:#010x}   CPSR  {:#010x}",
            s.pc, s.sp, s.cpsr
        ));
        let _monospace = ui.monospace(format!(
            "Task {}    Panel event {}    Settings programs {}    Startup input {}",
            s.task, s.event, s.transactions, source.boot_input
        ));
        let _separator = ui.separator();
        if source.record && rx.recording_error.is_none() {
            if let Some(file) = &self.saved_replay {
                let _label = ui.label(format!("Last saved {}", file.display()));
            }
            let _controls = ui.horizontal(|ui| {
                if ui.button("Add replay checks").clicked() {
                    next = Some(Action::Checkpoint);
                }
                if ui
                    .add_enabled(source.capture.is_some(), Button::new("Save replay"))
                    .clicked()
                {
                    next = Some(Action::SaveReplay);
                }
                if source.capture.is_none() {
                    let _hint = ui.weak("Set a folder in Setup to save a local .txt file.");
                }
            });
            let _hint=ui.weak(
                "Recording includes text and locations. Save before importing an SD file or reloading edits.",
            );
        }
        if source.profile.is_some() {
            let _label = ui.label(
                "Use a temporary radio to rewind or load edits. Saved radios keep committed changes.",
            );
            return None;
        }
        let _horizontal = ui.horizontal(|ui| {
            if ui
                .button(if rx.saved {
                    "Replace snapshot"
                } else {
                    "Save snapshot"
                })
                .clicked()
            {
                next = Some(Action::Snapshot);
            }
            if ui.add_enabled(rx.saved, Button::new("Rewind")).clicked() {
                next = Some(Action::Rewind);
            }
        });
        let _weak = ui.weak(
            "One in-memory snapshot per boot (about 100 MiB). Rewind leaves host exports intact.",
        );
        let _separator = ui.separator();
        if source.compare {
            let _note =
                ui.weak("Both radios save and rewind together. Reopen Setup to load new edits.");
            if source
                .project
                .as_ref()
                .is_some_and(|p| p.keys.contains_key("940"))
            {
                let _note = ui.weak("This project assigns PF1 at launch. Leave it at Factory to prepare both radios here.");
            } else if source.has_patch(CatalogPatch::ScreenCapture) {
                let _note = ui.label("Simulate a front PF1 assignment via virtual backup and restore. Both radios restart, losing unsaved tuning and snapshots.");
                if ui
                    .add_enabled(
                        ready && source.dsp != DspMode::Timeout,
                        Button::new("Prepare PF1 and restart"),
                    )
                    .clicked()
                {
                    next = Some(Action::PreparePf1);
                }
            }
        } else if let Some(dir) = &source.patched {
            let _label = ui.label(dir.display().to_string());
            let _label = ui.label(
                "Menu titles update live. Other edits restart from saved settings. Both clear the snapshot.",
            );
            if ui.button("Reload edits").clicked() {
                next = Some(Action::Refresh);
            }
        } else {
            let _weak = ui.weak(
                "To reload changes, choose Edited sections in Setup when starting this radio.",
            );
        }
        next
    }
}

impl App {
    pub(super) fn draw_tools(&mut self, ui: &Ui) -> Option<Action> {
        let home = self.screen.as_ref().is_some_and(|s| s.state == View::Home) && !self.keys.locked;
        let mut next = None;
        let mut close = false;
        let receiver_open = self.tools.dsp_receiver.is_some();
        let response = egui::Modal::new(egui::Id::unique("thd75-tools"))
            .frame(
                egui::Frame::popup(ui.style())
                    .inner_margin(18)
                    .corner_radius(12),
            )
            .show(ui.ctx(), |ui| {
                // A running transfer or linked restart may return a recoverable
                // notice. Keep its tab visible until the reply arrives.
                ui.set_width(704.0);
                if self.request != Pending::None {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing = egui::vec2(9.0, 9.0);
                let _horizontal = ui.horizontal(|ui| {
                    for (tab, label) in [
                        (Tab::Signals, "Signals"),
                        (Tab::Audio, "Audio"),
                        (Tab::Memories, "Memories"),
                        (Tab::Files, "SD card"),
                        (Tab::Lab, "Lab"),
                        (Tab::Menus, "Menus"),
                        (Tab::Profiles, "Profiles"),
                        (Tab::Execution, "Execution"),
                    ] {
                        if ui
                            .selectable_value(&mut self.tools.tab, tab, label)
                            .clicked()
                        {
                            self.tools.message = None;
                            self.tools.reset_lists();
                        }
                    }
                    if ui.button("Done").clicked() {
                        close = true;
                    }
                });
                if let Some(reason) = self.tools.recording_error() {
                    let _error = ui.colored_label(Color32::LIGHT_RED, reason);
                }
                let _separator = ui.separator();
                let _add_enabled_ui = ui.add_enabled_ui(self.request == Pending::None, |ui| {
                    let ready = home && !self.keys.scanning();
                    let receiving = self.source.dsp != DspMode::Timeout;
                    next = match self.tools.tab {
                        Tab::Profiles | Tab::Files if self.source.compare => {
                            let _note = ui.label("Use a single radio to manage files or profiles.");
                            None
                        }
                        Tab::Memories => self
                            .tools
                            .memories
                            .draw(ui, ready && receiving)
                            .map(Action::Memories),
                        Tab::Files => self.tools.files.draw(ui, ready).map(Action::Files),
                        Tab::Lab if receiving => self.tools.lab.draw(ui, home).map(Action::Lab),
                        Tab::Execution => self.tools.execution(ui, &self.source, ready),
                        Tab::Profiles => self.tools.profiles(ui, &self.source),
                        Tab::Menus => self.tools.menus(ui, home && !self.keys.scanning()),
                        Tab::Audio => {
                            self.tools
                                .audio
                                .draw(ui, &self.source, self.tools.readings.as_ref())
                        }
                        Tab::Signals if receiving => self.tools.receiver(ui, home),
                        Tab::Signals | Tab::Lab => {
                            let _status = ui.label("DSP startup timed out without a reply.");
                            let _label = ui.label(
                                "Choose DSP reply or DSP firmware in Setup for receiver controls.",
                            );
                            None
                        }
                    };
                });
                self.tools.footer(ui, self.request);
            });
        if self.request != Pending::None {
            return None;
        }
        if close || response.should_close() {
            self.tools.close();
            self.pace.reset();
            ui.ctx().request_repaint();
            next = None;
        }
        // A tab switch can issue a new request of its own. Otherwise
        // explicitly release the temporary CPUs on the worker thread.
        let release = receiver_open && self.tools.dsp_receiver.is_none();
        next.or_else(|| release.then_some(Action::DspReceiver(receiver::Action::Stop)))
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

    #[test]
    fn dsp_report_fits_tools_and_only_runs_on_request() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let (source, _) = crate::parse(["stock".into()].into_iter())?;
        let mut tools = Tools {
            dsp_report: Some((
                Probe::Startup,
                format!("{}\n", "1234567890".repeat(20)).repeat(200),
            )),
            ..Tools::default()
        };
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(704.0);
                ui.spacing_mut().item_spacing = egui::vec2(9.0, 9.0);
                assert_eq!(tools.execution(ui, &source, true), None);
                let size = ui.min_rect().size();
                assert!(
                    size.x <= 705.0 && size.y <= 385.0,
                    "report exceeds Tools {size:?}"
                );
            })
            .drop_without_applying_deltas();
        }
        for probe in PROBES {
            assert_eq!(Action::DspReport(probe).script().as_deref(), Some(""));
        }
        tools.reset_lists();
        assert!(
            tools.dsp_report.is_none(),
            "stale report after changing tabs"
        );
        Ok(())
    }

    #[test]
    fn dsp_buttons_wrap_into_a_narrow_execution_panel() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let (source, _) = crate::parse(["stock".into()].into_iter())?;
        let mut tools = Tools::default();
        for width in [704.0, 240.0] {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = egui::vec2(9.0, 9.0);
                assert_eq!(tools.execution(ui, &source, true), None);
                assert!(
                    ui.min_rect().width() <= width + 1.0,
                    "buttons exceed {width}"
                );
            });
            for probe in PROBES {
                let label = probe_button(probe).0;
                assert!(
                    output.shapes.iter().any(|shape| {
                        matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
                    }),
                    "missing {label} at {width}"
                );
            }
            assert!(
                output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Start DSP receiver")
                }),
                "missing receiver start at {width}"
            );
            output.drop_without_applying_deltas();
        }
        Ok(())
    }

    #[test]
    fn scan_label_preserves_mode_and_direction() -> Result<(), Box<dyn std::error::Error>> {
        check(
            scan_description(0x12) == "Program scan   descending",
            "wrong program scan label",
        )?;
        check(
            scan_description(7) == "Group link scan   ascending",
            "wrong group link scan label",
        )?;
        Ok(())
    }

    #[test]
    fn exact_frequency_entry() -> Result<(), Box<dyn std::error::Error>> {
        for hz in [1, 144_012_500, 433_500_000, u32::MAX] {
            assert_eq!(parse_mhz(&frequency(hz))?, hz);
        }
        assert_eq!(parse_mhz("144.075")?, 144_075_000);
        for invalid in ["0", "1.", "144.0750001", "12.34.5", "-1", "1e5", "4295"] {
            assert!(parse_mhz(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }
}
