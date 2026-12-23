// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Preview menu 800 exports before a restore. A merge is assembled in
//! memory and verified by a disposable guest on the worker thread.

use super::{ACCENT, Browser, Color32, Kind, Path, PathBuf, Result, Setup, Ui, egui};
use anyhow::ensure;
use thd75_emu::{BackupSelection, MemoryChannel, VirtualBackup};

struct Input {
    path: PathBuf,
    data: VirtualBackup,
}

impl Input {
    fn read(path: &Path) -> Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            data: VirtualBackup::read(path)?,
        })
    }
    fn verify(&self) -> Result<()> {
        ensure!(
            VirtualBackup::read(&self.path)? == self.data,
            "Backup changed. Select {} again.",
            self.path.display()
        );
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Preview {
    base: Option<Result<Input>>,
    donor: Option<Result<Input>>,
    browser: Option<Browser>,
    choices: Choices,
}

#[derive(Default)]
struct Choices {
    selection: BackupSelection,
    query: String,
    difference: String,
}

fn row(c: &MemoryChannel) -> String {
    let mark = if c.locked_out { "Skip" } else { "" };
    format!(
        "{:03}    {}.{:06} MHz   G{:02}   {:4}  {}",
        c.number,
        c.frequency_hz / 1_000_000,
        c.frequency_hz % 1_000_000,
        c.group,
        mark,
        c.name
    )
}

impl Preview {
    pub(super) fn open(path: Option<&Path>) -> Self {
        Self {
            base: path.map(Input::read),
            ..Self::default()
        }
    }

    pub(super) fn browse(&mut self, ui: &mut Ui, consent: &mut bool) -> bool {
        let Some(browser) = &mut self.browser else {
            return false;
        };
        if let Some(choice) = browser.draw(ui) {
            self.browser = None;
            if let Some(path) = choice {
                self.compare(&path);
                *consent = false;
            }
        }
        true
    }

    fn compare(&mut self, path: &Path) {
        self.choices = Choices::default();
        self.donor = Some(Input::read(path));
        if let (Some(Ok(base)), Some(Ok(other))) = (&self.base, &self.donor) {
            let changed = base.data.changed_channels(&other.data);
            self.choices.difference = format!(
                "{} changed channels · {} changed settings pages",
                changed.len(),
                base.data.changed_pages(&other.data).count()
            );
        }
    }

    pub(super) fn selected(&self) -> Result<Option<(VirtualBackup, bool)>> {
        let Some(Ok(base)) = &self.base else {
            return Ok(None);
        };
        base.verify()?;
        let Some(other) = &self.donor else {
            return Ok(Some((base.data.clone(), false)));
        };
        let other = other.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
        other.verify()?;
        if self.choices.selection.channels.is_empty()
            && !self.choices.selection.message
            && !self.choices.selection.links
        {
            return Ok(Some((base.data.clone(), false)));
        }
        Ok(Some((
            base.data.merge(&other.data, &self.choices.selection)?,
            true,
        )))
    }

    fn draw(&mut self, ui: &mut Ui, consent: &mut bool, input: u8) {
        match &self.base {
            None => {}
            Some(Err(e)) => {
                let _error = ui.colored_label(
                    Color32::LIGHT_RED,
                    format!("Preview unavailable. Full restore uses the guest checks. {e:#}"),
                );
            }
            Some(Ok(base)) => {
                let inputs = base.data.matching_inputs();
                if !inputs.is_empty() && !inputs.contains(&input) {
                    let _hint = ui.colored_label(
                        ACCENT,
                        format!("This header matches inputs {inputs:?}. Input {input} may refuse the restore or produce a different export."),
                    );
                }
                let old = self.choices.selection.clone();
                let _section = ui.collapsing("Preview and combine backups", |ui| {
                    let _summary = ui.label(format!(
                        "Base    {} channels · Message {:?} · {} group links",
                        base.data.channels().len(),
                        base.data.message(),
                        base.data.links().flatten().count()
                    ));
                    let [a, b] = base.data.tuning_hz();
                    let _tuning = ui.label(format!("Saved tuning    A {a} Hz · B {b} Hz"));
                    if let Some(hz) = base.data.priority_frequency_hz() {
                        let _priority = ui.label(format!("Priority    {hz} Hz"));
                    }
                    for (slot, selection) in (1..).zip(base.data.dr_selections()) {
                        if let Some(dr) = selection {
                            let _dr = ui.label(format!(
                                "DR selection {slot}    {} · {} Hz · offset {} Hz",
                                dr.callsign, dr.frequency_hz, dr.offset_hz
                            ));
                        }
                    }
                    if !inputs.is_empty() {
                        let _inputs =
                            ui.weak(format!("Startup inputs with matching header {inputs:?}"));
                    }
                    let _buttons = ui.horizontal(|ui| {
                        if ui.button("Compare another backup…").clicked() {
                            self.browser = Some(Browser::new(Kind::Config, &base.path));
                        }
                        if self.donor.is_some() && ui.button("Use base alone").clicked() {
                            self.choices = Choices::default();
                            self.donor = None;
                            *consent = false;
                        }
                    });
                    self.choices.details(ui, base, self.donor.as_ref());
                });
                if old != self.choices.selection {
                    *consent = false;
                }
            }
        }
    }
}

impl Choices {
    fn channel_list(
        &mut self,
        ui: &mut Ui,
        base: &VirtualBackup,
        from: &VirtualBackup,
        compare: bool,
    ) {
        let _query = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Filter by channel, name, frequency or group"),
        );
        let query = self.query.to_lowercase();
        let _rows = egui::ScrollArea::vertical()
            .id_salt("backup-preview")
            .max_height(150.0)
            .show(ui, |ui| {
                for c in from.channels() {
                    let caption = row(c);
                    if !caption.to_lowercase().contains(&query) {
                        continue;
                    }
                    if compare {
                        let previous = base
                            .channels()
                            .binary_search_by_key(&c.number, |o| o.number)
                            .ok()
                            .and_then(|i| base.channels().get(i));
                        let status = previous
                            .map_or_else(|| "New".to_owned(), |o| format!("Replaces {}", row(o)));
                        let mut selected = self.selection.channels.contains(&c.number);
                        if ui
                            .checkbox(&mut selected, format!("{caption}    {status}"))
                            .changed()
                        {
                            self.selection.replace = false;
                            if selected {
                                let _ = self.selection.channels.insert(c.number);
                            } else {
                                let _ = self.selection.channels.remove(&c.number);
                            }
                        }
                    } else {
                        let _line = ui.monospace(caption);
                    }
                }
            });
    }

    fn details(&mut self, ui: &mut Ui, base: &Input, other: Option<&Result<Input>>) {
        match other {
            None => self.channel_list(ui, &base.data, &base.data, false),
            Some(Err(e)) => {
                let _error = ui.colored_label(Color32::LIGHT_RED, format!("{e:#}"));
            }
            Some(Ok(donor)) => {
                let _label = ui.label(format!(
                    "From {} · {}",
                    donor.path.display(),
                    self.difference
                ));
                let _hint = ui.weak(
                    "Select channels and settings to copy. The base supplies everything else.",
                );
                self.channel_list(ui, &base.data, &donor.data, true);
                let _message = ui.checkbox(
                    &mut self.selection.message,
                    format!("Power-on message {:?}", donor.data.message()),
                );
                let links = donor
                    .data
                    .links()
                    .enumerate()
                    .filter_map(|(slot, g)| Some(format!("{slot:02} → G{:02}", g?)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _links = ui
                    .checkbox(&mut self.selection.links, "Replace all group links")
                    .on_hover_text(if links.is_empty() {
                        "No links in this backup".to_owned()
                    } else {
                        links
                    });
                let occupied = base
                    .data
                    .channels()
                    .iter()
                    .filter(|c| self.selection.channels.contains(&c.number))
                    .count();
                if occupied > 0 {
                    let _confirm = ui.checkbox(
                        &mut self.selection.replace,
                        format!("Replace {occupied} occupied channels in the merged copy"),
                    );
                }
                let _status = ui.colored_label(
                    ACCENT,
                    format!(
                        "{} channels selected. Both files stay intact.",
                        self.selection.channels.len()
                    ),
                );
            }
        }
    }
}

impl Setup {
    pub(super) fn preview_backup(&mut self, ui: &mut Ui) {
        self.backups
            .draw(ui, &mut self.replace, self.draft.boot_input);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::Directory;
    use anyhow::Context as _;
    use thd75_emu::Radio;

    #[test]
    fn preview_checks_for_changes_and_protects_occupied_slots()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = Directory::temporary()?;
        let path = temp.0.join("base.d75");
        let second = temp.0.join("other.d75");
        let mut data = vec![0xff; Radio::CONFIG_SIZE];
        for (dest, src) in data
            .iter_mut()
            .zip(b"TH-D75\xff\xffV1.03\xff\xff\xffTH-D75")
        {
            *dest = *src;
        }
        let set = |data: &mut [u8], start: usize, bytes: &[u8]| -> Result<()> {
            data.get_mut(start..start + bytes.len())
                .ok_or_else(|| anyhow::anyhow!("test field"))?
                .copy_from_slice(bytes);
            Ok(())
        };
        set(&mut data, 0x11c0, b"Base\0")?;
        set(&mut data, 0x2100, &[0, 0, 0, 0xff])?;
        set(&mut data, 0x4100, &144_000_000u32.to_le_bytes())?;
        set(&mut data, 0x10100, b"Old\0")?;
        std::fs::write(&path, &data)?;
        set(&mut data, 0x10100, b"New\0")?;
        set(&mut data, 0x11c0, b"From\0")?;
        std::fs::write(&second, &data)?;
        let mut preview = Preview::open(Some(&path));
        preview.compare(&second);
        assert!(preview.choices.difference.starts_with("1 changed"));
        assert!(preview.choices.selection.channels.insert(0));
        assert!(preview.selected().is_err(), "occupied slot was overwritten");
        preview.choices.selection.replace = true;
        let (merged, verify) = preview.selected()?.context("missing preview")?;
        assert!(verify, "merge omitted disposable check");
        assert_eq!(merged.message(), "Base");
        assert_eq!(
            merged.channels().first().map(|c| c.name.as_str()),
            Some("New")
        );
        std::fs::write(second, [])?;
        assert!(preview.selected().is_err(), "changed file accepted");
        Ok(())
    }
}
