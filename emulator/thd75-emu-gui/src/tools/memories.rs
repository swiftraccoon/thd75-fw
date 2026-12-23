// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Read a channel list from the worker and send one front-panel action at
//! a time. Tuning and storing are separate so the actual guest frequency
//! is always visible before a write.

use super::{ACCENT, frequency, parse_mhz};
use anyhow::{Result, ensure};
use eframe::egui::{self, Button, DragValue, RichText, TextEdit, Ui};
use thd75_emu::{MemoryChannel, Radio};

#[derive(Default, PartialEq, Eq)]
enum Page {
    #[default]
    Channels,
    Program,
    Links,
}

#[derive(Default)]
pub(super) struct Manager {
    page: Page,
    last: Option<Reply>,
    confirm: Option<Action>,
    search: String,
    tuning: String,
    channel: u16,
    name: String,
    group: u8,
    pair: u8,
    slot: u8,
    link: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Read,
    Tune(u32),
    Store(u16),
    Recall(u16),
    Clear(u16),
    Rename(u16, String),
    Group(u16, u8),
    Lockout(u16, bool),
    Limit(u8, bool),
    Link(u8, Option<u8>),
    GroupScan,
    ProgramScan,
}

pub(crate) struct Reply {
    rows: Vec<MemoryChannel>,
    links: [Option<u8>; 30],
    limits: Vec<(Option<u32>, Option<u32>)>,
    band: char,
    hz: u32,
    recalled: Option<u16>,
    pub(super) status: String,
    pub(super) accepted: bool,
}

impl Action {
    pub(super) const fn recoverable(&self) -> bool {
        matches!(self, Self::Read)
    }

    pub(super) fn run(&self, radio: &mut Radio) -> Result<Reply> {
        let mut accepted = true;
        let status = match *self {
            Self::Read => String::new(),
            Self::Tune(khz) => {
                if radio.try_tune(khz)? {
                    "VFO tuned. Check the selected frequency before storing.".to_owned()
                } else {
                    "The guest selected a different frequency. Check the band and step.".to_owned()
                }
            }
            Self::Store(n) => {
                radio.store_memory(n)?;
                format!("Stored channel {n:03}.")
            }
            Self::Recall(n) => {
                if radio.try_recall_memory(n)? {
                    format!("Recalled channel {n:03}.")
                } else {
                    format!(
                        "Band {} declined channel {n:03}. Close Tools and press A/B to try the other band.",
                        radio.active_band()?
                    )
                }
            }
            Self::Clear(n) => {
                radio.clear_memory(n)?;
                format!("Cleared channel {n:03}.")
            }
            Self::Rename(n, ref name) => {
                if let Err(err) = radio.validate_memory_name(name) {
                    accepted = false;
                    format!("Cannot rename channel {n:03}. {err}")
                } else {
                    radio.rename_memory(n, name)?;
                    format!("Saved the name for channel {n:03}.")
                }
            }
            Self::Group(n, group) => {
                radio.set_memory_group(n, group)?;
                format!("Channel {n:03} belongs to group {group:02}.")
            }
            Self::Lockout(n, locked) => {
                radio.set_memory_lockout(n, locked)?;
                if locked {
                    format!("Scanning skips channel {n:03}.")
                } else {
                    format!("Scanning includes channel {n:03}.")
                }
            }
            Self::Limit(pair, upper) => {
                radio.store_program_limit(pair, upper)?;
                format!("Stored {}{pair}.", if upper { 'U' } else { 'L' })
            }
            Self::Link(slot, group) => {
                radio.set_group_link(slot, group)?;
                format!("Updated link slot {slot:02} in menu 203.")
            }
            Self::GroupScan => {
                if !radio.try_start_group_scan()? {
                    "Scan declined. Check for two unlocked channels in linked groups.".to_owned()
                } else if radio
                    .scan_modes()?
                    .into_iter()
                    .any(|mode| mode & !0x10 == 7)
                {
                    "Group link scan started. Use Signals to change direction or stop.".to_owned()
                } else {
                    "Ordinary memory scan started. Check the links in slots 0–28.".to_owned()
                }
            }
            Self::ProgramScan => {
                if !radio.try_start_scan()? {
                    "VFO scan declined.".to_owned()
                } else if radio
                    .scan_modes()?
                    .into_iter()
                    .any(|mode| mode & !0x10 == 2)
                {
                    "Program scan started. Use Signals to change direction or stop.".to_owned()
                } else {
                    "Band scan started. The firmware found no matching program.".to_owned()
                }
            }
        };
        Ok(Reply {
            accepted,
            rows: radio.memory_channels()?,
            links: radio.group_links()?,
            limits: (0..50)
                .map(|n| radio.program_limits(n))
                .collect::<Result<_>>()?,
            band: radio.active_band()?,
            hz: radio.frequency_hz()?,
            recalled: radio.memory_channel()?,
            status,
        })
    }

    fn prompt(&self) -> Option<String> {
        Some(match self {
            Self::Store(n) => format!("Replace channel {n:03} with the current tuning?"),
            Self::Clear(n) => format!("Clear channel {n:03} and its name?"),
            Self::Limit(n, upper) => format!(
                "Replace {}{n} with the current tuning?",
                if *upper { 'U' } else { 'L' }
            ),
            Self::Link(slot, Some(group)) => {
                format!("Replace slot {slot:02} with group {group:02}?")
            }
            Self::Link(slot, None) => format!("Remove the link in slot {slot:02}?"),
            _ => return None,
        })
    }
}

fn tuning_khz(text: &str) -> Result<u32> {
    let hz = parse_mhz(text)?;
    ensure!(
        hz.is_multiple_of(1000) && hz <= 999_999_000,
        "Enter whole kHz in MHz, e.g. 145.500."
    );
    Ok(hz / 1000)
}

fn channel_label(row: &MemoryChannel) -> String {
    format!(
        "{:03}    {} MHz    G{:02}    {:4}    {}",
        row.number,
        frequency(row.frequency_hz),
        row.group,
        if row.locked_out { "Skip" } else { "" },
        row.name
    )
}

fn row_for(rows: &[MemoryChannel], n: u16) -> Option<&MemoryChannel> {
    rows.binary_search_by_key(&n, |r| r.number)
        .ok()
        .and_then(|i| rows.get(i))
}

impl Manager {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn accept(&mut self, reply: Reply) {
        if self.last.is_none() {
            self.channel = reply.recalled.filter(|&n| n < 1000).unwrap_or_default();
        }
        self.tuning = format!("{}.{:03}", reply.hz / 1_000_000, reply.hz / 1000 % 1000);
        self.last = Some(reply);
        self.select(self.channel);
    }

    fn select(&mut self, channel: u16) {
        self.confirm = None;
        self.channel = channel;
        let row = self
            .last
            .as_ref()
            .and_then(|read| row_for(&read.rows, channel));
        self.group = row.map_or(0, |r| r.group);
        self.name = row.map_or_else(String::new, |r| r.name.clone());
    }

    fn list(&mut self, ui: &mut Ui) {
        let Some(data) = &self.last else { return };
        let _header = ui.horizontal(|ui| {
            let _count = ui.label(format!("{} programmed", data.rows.len()));
            let _filter = ui.add(
                TextEdit::singleline(&mut self.search)
                    .hint_text("Number, MHz, G02, Skip or name")
                    .desired_width(267.0),
            );
            if !self.search.is_empty() && ui.button("Show all").clicked() {
                self.search.clear();
            }
        });
        let filter = self.search.trim().to_ascii_lowercase();
        // Only lay out the visible rows, even with all 1,000 slots in use.
        let matches: Vec<_> = data
            .rows
            .iter()
            .filter(|row| {
                filter.is_empty() || channel_label(row).to_ascii_lowercase().contains(&filter)
            })
            .collect();
        if matches.is_empty() {
            let _hint = ui.weak(if data.rows.is_empty() {
                "Choose a channel below and store the current tuning."
            } else {
                "No matching channels."
            });
            return;
        }
        let selected = egui::ScrollArea::vertical()
            .id_salt("channels")
            .max_height(106.0)
            .auto_shrink([false, false])
            .show_rows(ui, 22.0, matches.len(), |ui, range| {
                for row in matches.get(range)? {
                    let button = Button::selectable(
                        row.number == self.channel,
                        RichText::new(channel_label(row)).monospace(),
                    );
                    if ui
                        .add_sized([ui.available_width(), 22.0], button.truncate())
                        .clicked()
                    {
                        return Some(row.number);
                    }
                }
                None
            })
            .inner;
        if let Some(n) = selected {
            self.select(n);
        }
    }

    fn channel_controls(&mut self, ui: &mut Ui, ready: bool) -> Option<Action> {
        let mut next = None;
        self.list(ui);
        let _channel = ui.horizontal(|ui| {
            let _label = ui.label("Channel");
            if ui
                .add(DragValue::new(&mut self.channel).range(0..=999))
                .changed()
            {
                self.select(self.channel);
            }
            let n = self.channel;
            let stored = self
                .last
                .as_ref()
                .and_then(|r| row_for(&r.rows, n))
                .is_some();
            if ui
                .add_enabled(ready, Button::new("Store current"))
                .clicked()
            {
                if stored {
                    self.confirm = Some(Action::Store(n));
                } else {
                    next = Some(Action::Store(n));
                }
            }
            if ui
                .add_enabled(ready && stored, Button::new("Recall"))
                .clicked()
            {
                next = Some(Action::Recall(n));
            }
            if ui
                .add_enabled(ready && stored, Button::new("Clear…"))
                .clicked()
            {
                self.confirm = Some(Action::Clear(n));
            }
            let _info = ui.weak(if stored { "Programmed" } else { "Empty" });
        });
        if let Some(row) = self
            .last
            .as_ref()
            .and_then(|r| row_for(&r.rows, self.channel))
        {
            let _edit = ui.add_enabled_ui(ready, |ui| {
                let _row = ui.horizontal(|ui| {
                    let _text = ui.add(
                        TextEdit::singleline(&mut self.name)
                            .hint_text("Name")
                            .desired_width(150.0)
                            .char_limit(16),
                    );
                    if ui
                        .add_enabled(self.name != row.name, Button::new("Rename"))
                        .clicked()
                    {
                        next = Some(Action::Rename(row.number, self.name.clone()));
                    }
                    let _label = ui.label("Group");
                    let _group = ui.add(DragValue::new(&mut self.group).range(0..=29));
                    if ui
                        .add_enabled(self.group != row.group, Button::new("Set group"))
                        .clicked()
                    {
                        next = Some(Action::Group(row.number, self.group));
                    }
                    if ui
                        .button(if row.locked_out {
                            "Include in scan"
                        } else {
                            "Lock out"
                        })
                        .clicked()
                    {
                        next = Some(Action::Lockout(row.number, !row.locked_out));
                    }
                });
            });
        }
        next
    }

    fn program(&mut self, ui: &mut Ui, ready: bool) -> Option<Action> {
        let data = self.last.as_ref()?;
        let mut next = None;
        let _pair = ui.horizontal(|ui| {
            let _label = ui.label("Pair");
            let _pair = ui.add(DragValue::new(&mut self.pair).range(0..=49));
            if ui
                .add_enabled(
                    ready && data.recalled.is_none(),
                    Button::new("Start VFO scan"),
                )
                .clicked()
            {
                next = Some(Action::ProgramScan);
            }
        });
        let &(lower, upper) = data.limits.get(usize::from(self.pair))?;
        for (title, hz, high) in [("Lower", lower, false), ("Upper", upper, true)] {
            let _row = ui.horizontal(|ui| {
                let side = if high { 'U' } else { 'L' };
                let _name = ui.monospace(format!(
                    "{title}  {side}{:2}  {:14}",
                    self.pair,
                    hz.map_or_else(
                        || "Empty".to_owned(),
                        |value| format!("{} MHz", frequency(value))
                    )
                ));
                if ui
                    .add_enabled(
                        ready,
                        Button::new(format!("Store current as {side}{}", self.pair)),
                    )
                    .clicked()
                {
                    let action = Action::Limit(self.pair, high);
                    if hz.is_some() {
                        self.confirm = Some(action);
                    } else {
                        next = Some(action);
                    }
                }
            });
        }
        let _hint = ui.weak(
            "Tune between the limits and start a VFO scan. Outside all pairs the guest starts a band scan.",
        );
        next
    }

    fn links(&mut self, ui: &mut Ui, ready: bool) -> Option<Action> {
        let data = self.last.as_ref()?;
        let mut next = None;
        let _links = ui.horizontal_wrapped(|ui| {
            for (slot, group) in (0u8..).zip(data.links) {
                if let Some(group) = group
                    && ui
                        .selectable_label(slot == self.slot, format!("{slot:02} → G{group:02}"))
                        .clicked()
                {
                    self.slot = slot;
                    self.link = group;
                }
            }
        });
        let _edit = ui.horizontal(|ui| {
            let _label = ui.label("Link slot");
            let _slot = ui.add(DragValue::new(&mut self.slot).range(0..=29));
            let old = data.links.get(usize::from(self.slot)).copied().flatten();
            let _label = ui.label("Group");
            let _group = ui.add(DragValue::new(&mut self.link).range(0..=29));
            if ui
                .add_enabled(ready && old != Some(self.link), Button::new("Set link"))
                .clicked()
            {
                let action = Action::Link(self.slot, Some(self.link));
                if old.is_some() {
                    self.confirm = Some(action);
                } else {
                    next = Some(action);
                }
            }
            if ui
                .add_enabled(ready && old.is_some(), Button::new("Unlink…"))
                .clicked()
            {
                self.confirm = Some(Action::Link(self.slot, None));
            }
            if ui
                .add_enabled(
                    ready && data.recalled.is_some(),
                    Button::new("Start group scan"),
                )
                .clicked()
            {
                next = Some(Action::GroupScan);
            }
        });
        let _hint = ui.weak(
            "Recall a channel, then scan linked groups. Empty links select ordinary memory scan.",
        );
        next
    }

    fn tune(&mut self, ui: &mut Ui, ready: bool) -> Option<Action> {
        let data = self.last.as_ref()?;
        let mut next = None;
        let _row = ui.horizontal(|ui| {
            let mode = data
                .recalled
                .map_or_else(|| "VFO".to_owned(), |n| format!("MR {n:03}"));
            let _label = ui.colored_label(
                ACCENT,
                format!("{}   {} MHz   {mode}", data.band, frequency(data.hz)),
            );
            let _input = ui.add(
                TextEdit::singleline(&mut self.tuning)
                    .desired_width(86.0)
                    .char_limit(7),
            );
            let _unit = ui.label("MHz");
            let target = tuning_khz(&self.tuning);
            if ui
                .add_enabled(ready && target.is_ok(), Button::new("Tune VFO"))
                .clicked()
            {
                next = target.ok().map(Action::Tune);
            } else if let Err(error) = target {
                let _hint = ui.weak(error.to_string());
            }
        });
        next
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        if self.last.is_none() {
            let _hint =
                ui.weak("Read channels, group links and program limits from the virtual radio.");
            return ui.button("Read channels").clicked().then_some(Action::Read);
        }
        if let Some(prompt) = self.confirm.as_ref().and_then(Action::prompt) {
            let _label = ui.label(prompt);
            let mut next = None;
            let _buttons = ui.horizontal(|ui| {
                if ui.add_enabled(home, Button::new("Confirm")).clicked() {
                    next = self.confirm.take();
                }
                if ui.button("Cancel").clicked() {
                    self.confirm = None;
                }
            });
            return next;
        }
        let mut next = None;
        let _nav = ui.horizontal(|ui| {
            let _channels = ui.selectable_value(&mut self.page, Page::Channels, "Channels");
            let _program = ui.selectable_value(&mut self.page, Page::Program, "Program scan");
            let _links = ui.selectable_value(&mut self.page, Page::Links, "Group links");
            if ui.button("Refresh").clicked() {
                next = Some(Action::Read);
            }
        });
        let tune = self.tune(ui, home);
        let action = match self.page {
            Page::Channels => self.channel_controls(ui, home),
            Page::Program => self.program(ui, home),
            Page::Links => self.links(ui, home),
        };
        if let Some(data) = &self.last
            && !data.status.is_empty()
        {
            let _status = ui.label(&data.status);
        }
        if !home {
            let _hint = ui.weak(
                "Editing requires unlocked Home, DSP reply or DSP firmware and both scans stopped.",
            );
        }
        next.or(tune).or(action)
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
    fn keypad_tuning_keeps_whole_khz() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(tuning_khz("145.5")?, 145_500);
        assert_eq!(tuning_khz("430.125")?, 430_125);
        for text in ["144.0125", "0", "1000", "-1", "144."] {
            assert!(tuning_khz(text).is_err(), "accepted {text}");
        }
        Ok(())
    }

    #[test]
    fn choosing_an_empty_slot_disarms_prior_confirmation() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut manager = Manager::default();
        let row = MemoryChannel {
            number: 12,
            frequency_hz: 144_012_500,
            group: 2,
            locked_out: true,
            name: "Local".to_owned(),
        };
        check(
            channel_label(&row).contains("G02    Skip"),
            "scan status missing",
        )?;
        manager.accept(Reply {
            accepted: true,
            rows: vec![row],
            links: [None; 30],
            limits: vec![(None, None); 50],
            band: 'A',
            hz: 144_012_500,
            recalled: Some(12),
            status: String::new(),
        });
        check(manager.channel == 12, "wrong channel")?;
        check(manager.group == 2, "wrong group")?;
        check(manager.name == "Local", "wrong name")?;
        manager.confirm = Some(Action::Clear(12));
        manager.select(13);
        check(manager.confirm.is_none(), "clear still armed")?;
        check(manager.name.is_empty(), "name copied to empty channel")?;
        manager.reset();
        check(manager.last.is_none(), "stale radio state retained")?;
        Ok(())
    }
}
