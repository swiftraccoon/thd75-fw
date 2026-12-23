// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Graphics, bitmap fonts and per-project virtual key assignments.

use super::{Browser, Color32, Editor, Images, Kind, Path, Project, Ui, egui};
use anyhow::{Context, Result};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    Display,
    Artwork,
    Font,
    Keys,
}

pub(super) struct Studio {
    tab: Tab,
    source: Option<Images>,
    index: usize,
    preview: Option<Preview>,
    startup: Option<std::thread::JoinHandle<Result<Vec<u8>>>>,
    glyph: u8,
    large: bool,
}

struct Preview {
    index: usize,
    stock: egui::TextureHandle,
    draft: egui::TextureHandle,
    capacity: usize,
    lcd: Option<egui::TextureHandle>,
}

impl Default for Studio {
    fn default() -> Self {
        Self {
            tab: Tab::Display,
            source: None,
            index: 592,
            preview: None,
            startup: None,
            glyph: b'B',
            large: true,
        }
    }
}

fn label(index: usize) -> String {
    match index {
        592 => "592   Startup".into(),
        593 => "593   Satellite".into(),
        508..=543 => {
            let scheme = if index < 526 {
                "Black"
            } else {
                "White / theme"
            };
            let state = if (index - 508) % 18 < 9 {
                ""
            } else {
                "  selected"
            };
            let tile = (index - 508) % 9 + 1;
            format!("{index}   {scheme}   tile {tile}{state}")
        }
        _ => format!("{index}   Status icon"),
    }
}

impl Editor {
    pub(super) fn customize(&mut self, ui: &mut Ui, path: &Path) -> Result<()> {
        self.studio.poll_startup(ui)?;
        let busy = self.studio.startup.is_some();
        let _tabs = ui.horizontal(|ui| {
            if busy {
                ui.disable();
            }
            for (tab, title) in [
                (Tab::Display, "Display and titles"),
                (Tab::Artwork, "Artwork"),
                (Tab::Font, "Font"),
                (Tab::Keys, "PF assignments"),
            ] {
                if ui
                    .selectable_value(&mut self.studio.tab, tab, title)
                    .clicked()
                {
                    self.error = None;
                    self.notice = None;
                    self.studio.preview = None;
                }
            }
        });
        if matches!(self.studio.tab, Tab::Artwork | Tab::Font) && self.studio.source.is_none() {
            self.studio.source = Some(Images::load(path, None)?);
        }
        match self.studio.tab {
            Tab::Display => {
                self.patches(ui);
                self.show_icons(ui, path)?;
                let _line = ui.separator();
                self.titles(ui, path);
            }
            Tab::Artwork => self.artwork(ui, path)?,
            Tab::Font => self.font(ui)?,
            Tab::Keys => self.keys(ui),
        }
        Ok(())
    }

    pub(super) fn import_artwork(&mut self, path: &Path, logo: bool) {
        self.error = None;
        self.notice = None;
        if self.studio.startup.is_some() {
            self.error = Some("Wait for startup to finish before importing artwork.".into());
            return;
        }
        let index = self.studio.index;
        let result = self
            .studio
            .source
            .as_ref()
            .filter(|_| self.studio.tab == Tab::Artwork)
            .context("Select the Artwork tab and choose a slot before dropping a PNG.")
            .and_then(|source| {
                if logo {
                    self.draft.import_logo(source, path)
                } else {
                    self.draft.import_png(source, index, path)
                }
            });
        match result {
            Ok(()) => {
                self.studio.preview = None;
                self.samples = None;
                self.notice = Some(if logo {
                    "Added a logo. Use X and Y to position it.".into()
                } else {
                    format!("Replaced slot {index}. The project saves only your pixels.")
                });
            }
            Err(e) => self.error = Some(format!("Cannot import. {e:#}")),
        }
    }

    fn choose_slot(&mut self, ui: &mut Ui) {
        let busy = self.studio.startup.is_some();
        let index = &mut self.studio.index;
        let _row = ui.horizontal(|ui| {
            if busy {
                ui.disable();
            }
            let _choice = egui::ComboBox::from_id_salt("slot")
                .selected_text(label(*index))
                .width(272.0)
                .show_ui(ui, |ui| {
                    for (slot, _) in Project::artwork_slots() {
                        let suffix = if self.draft.artwork.contains_key(&slot.to_string()) {
                            "  •"
                        } else {
                            ""
                        };
                        let _pick =
                            ui.selectable_value(index, slot, format!("{}{suffix}", label(slot)));
                    }
                });
            if ui.button("Startup").clicked() {
                *index = 592;
            }
            if ui.button("First menu tile").clicked() {
                *index = 517;
            }
            if ui.button("Small icon").clicked() {
                *index = 732;
            }
            let _count = ui.weak(format!("{} replacements", self.draft.artwork.len()));
        });
    }

    fn artwork(&mut self, ui: &mut Ui, path: &Path) -> Result<()> {
        self.choose_slot(ui);
        let busy = self.studio.startup.is_some();
        let index = self.studio.index;
        let key = index.to_string();
        let run = ui
            .horizontal(|ui| {
                if busy {
                    ui.disable();
                }
                let import = ui.button("Import PNG").clicked();
                let logo = index == 592 && ui.button("Add logo").clicked();
                if import || logo {
                    self.logo_picker = logo;
                    self.browser = Some((
                        Kind::Artwork,
                        Browser::new(Kind::Artwork, Path::new(&self.location)),
                    ));
                }
                let ocean = ui.button("Ocean drawing").clicked();
                let reset = ui
                    .add_enabled(
                        self.draft.artwork.contains_key(&key),
                        egui::Button::new("Reset slot"),
                    )
                    .clicked();
                if ocean || reset {
                    if ocean {
                        drop(self.draft.artwork.insert(key, "ocean".into()));
                    } else {
                        drop(self.draft.artwork.remove(&key));
                        if index == 592 {
                            self.draft.logo = None;
                        }
                    }
                    self.studio.preview = None;
                    self.samples = None;
                    self.error = None;
                    self.notice = None;
                }
                if busy {
                    let _spinner = ui.spinner();
                    let _info = ui.weak("Running V1.03…");
                    false
                } else {
                    index == 592 && ui.button("Run startup").clicked()
                }
            })
            .inner;
        if run {
            let project = self.draft.clone();
            let stock = path.to_path_buf();
            let ctx = ui.ctx().clone();
            self.error = None;
            self.notice = None;
            self.studio.startup = Some(
                std::thread::Builder::new()
                    .name("startup-lcd".into())
                    .spawn(move || {
                        let result = project.startup_picture(&stock);
                        ctx.request_repaint();
                        result
                    })?,
            );
        }
        if self.studio.index == 592 {
            self.position_logo(ui);
        }
        self.studio.preview_artwork(ui, &self.draft)?;
        let _tip = ui.weak(match index {
            508..=543 => "Tiles run left to right. Edit both states and give the selection a visible border.",
            592 => "Run startup to see the guest LCD with the factory greeting. Keep the lower right clear for text.",
            593 => "V1.03 contains this picture. Its activation in the guest remains unverified.",
            _ => "The override uses its own colors. Other states and themes can use other icons.",
        });
        Ok(())
    }

    fn position_logo(&mut self, ui: &mut Ui) {
        let Some(logo) = &mut self.draft.logo else {
            return;
        };
        let mut remove = false;
        let _controls = ui.horizontal(|ui| {
            if self.studio.startup.is_some() {
                ui.disable();
            }
            let [width, height] = logo.size();
            let _label = ui.label(format!("Logo    {width} × {height}"));
            let x = ui.add(egui::Slider::new(&mut logo.x, 0..=240 - width).text("X"));
            let y = ui.add(egui::Slider::new(&mut logo.y, 0..=180 - height).text("Y"));
            remove = ui.button("Remove logo").clicked();
            if x.changed() || y.changed() || remove {
                self.studio.preview = None;
                self.error = None;
                self.notice = None;
            }
        });
        if remove {
            self.draft.logo = None;
        }
    }

    fn font(&mut self, ui: &mut Ui) -> Result<()> {
        let source = self.studio.source.as_ref().context("select V1.03")?;
        let _row = ui.horizontal(|ui| {
            let _size = ui.selectable_value(&mut self.studio.large, false, "8 × 16");
            let _size = ui.selectable_value(&mut self.studio.large, true, "12 × 24");
            let _picker = egui::ComboBox::from_id_salt("glyph")
                .selected_text(format!(
                    "{}   ASCII {}",
                    char::from(self.studio.glyph),
                    self.studio.glyph
                ))
                .show_ui(ui, |ui| {
                    for ch in (b'!'..=b'~').filter(|v| *v != b'0') {
                        let _value = ui.selectable_value(
                            &mut self.studio.glyph,
                            ch,
                            format!("{}   ASCII {ch}", char::from(ch)),
                        );
                    }
                });
            let _count = ui.weak(format!("{} edited glyphs", self.draft.glyphs.len()));
        });
        let width: u16 = if self.studio.large { 12 } else { 8 };
        let key = format!("{width}_{}", self.studio.glyph);
        let cells = self.draft.glyph(source, &key)?;
        let _heading = ui.label(
            "Click a pixel to toggle it. This changes the character wherever V1.03 draws it at this size.",
        );
        ui.horizontal(|ui| -> Result<()> {
            let side = 12.0;
            let extent = egui::vec2(f32::from(width), f32::from(width * 2));
            let (box_rect, response) = ui.allocate_exact_size(extent * side, egui::Sense::click());
            let _gap = ui.separator();
            let (proof, _response) = ui.allocate_exact_size(extent * 3.0, egui::Sense::hover());
            let mut target = None;
            for (i, &on) in cells.iter().enumerate() {
                let col = u16::try_from(i)? % width;
                let row = u16::try_from(i)? / width;
                let offset = egui::vec2(f32::from(col), f32::from(row));
                let rect = egui::Rect::from_min_size(
                    box_rect.min + offset * side,
                    egui::Vec2::splat(side),
                );
                let fill = if on { Color32::WHITE } else { Color32::BLACK };
                let _grid = ui.painter().rect_filled(rect.shrink(0.5), 0, fill);
                let _proof = ui.painter().rect_filled(
                    egui::Rect::from_min_size(proof.min + offset * 3.0, egui::Vec2::splat(3.0)),
                    0,
                    fill,
                );
                if response.clicked()
                    && response
                        .interact_pointer_pos()
                        .is_some_and(|p| rect.contains(p))
                {
                    target = Some((usize::from(col), usize::from(row)));
                }
            }
            if let Some((x, y)) = target {
                self.draft.toggle_glyph(&key, x, y)?;
                ui.ctx().request_repaint();
            }
            if ui
                .add_enabled(
                    self.draft.glyphs.contains_key(&key),
                    egui::Button::new("Reset glyph"),
                )
                .clicked()
            {
                drop(self.draft.glyphs.remove(&key));
            }
            Ok(())
        })
        .inner?;
        Ok(())
    }

    fn keys(&mut self, ui: &mut Ui) {
        let _tip = ui.label(
            "Use a temporary radio with DSP service. Keys are set by virtual backup and restore at launch.",
        );
        let _capture = ui.checkbox(&mut self.draft.capture, "PF screen capture");
        let _tip = ui.weak("Enable this patch to assign Screen Capture to a front key.");
        let mut choice = None;
        let _table = egui::Grid::new("project-keys")
            .spacing([22.0, 8.0])
            .show(ui, |ui| {
                for (i, name) in ["Front PF1", "Front PF2", "Mic PF1", "Mic PF2", "Mic PF3"]
                    .into_iter()
                    .enumerate()
                {
                    let code = format!("94{i}");
                    let _id = ui.monospace(&code);
                    let _name = ui.label(name);
                    let current = self.draft.keys.get(&code).map_or("Factory", String::as_str);
                    let _choice = egui::ComboBox::from_id_salt(("assign", i))
                        .selected_text(current)
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for value in std::iter::once("Factory").chain(Project::KEY_CHOICES) {
                                if i < 2
                                    && (matches!(value, "MENU" | "UP" | "DOWN")
                                        || (value == "Screen Capture" && !self.draft.capture))
                                {
                                    continue;
                                }
                                if ui.selectable_label(current == value, value).clicked() {
                                    choice = Some((code.clone(), value));
                                }
                            }
                        });
                    ui.end_row();
                }
            });
        if let Some((code, value)) = choice {
            if value == "Factory" {
                drop(self.draft.keys.remove(&code));
            } else {
                drop(self.draft.keys.insert(code, value.to_owned()));
            }
        }
        if ui.button("Clear assignments").clicked() {
            self.draft.keys.clear();
        }
    }
}

impl Studio {
    fn poll_startup(&mut self, ui: &Ui) -> Result<()> {
        if self
            .startup
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
        {
            let pixels = self
                .startup
                .take()
                .context("missing worker")?
                .join()
                .map_err(|_| anyhow::anyhow!("startup worker stopped"))??;
            if let Some(preview) = self.preview.as_mut().filter(|p| p.index == 592) {
                preview.lcd = Some(ui.ctx().load_texture(
                    "Firmware startup",
                    egui::ColorImage::from_rgb([240, 180], &pixels),
                    egui::TextureOptions::NEAREST,
                ));
            }
        } else if self.startup.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        Ok(())
    }

    fn preview_artwork(&mut self, ui: &mut Ui, project: &Project) -> Result<()> {
        let [w, h] = Project::artwork_slots()
            .find_map(|(n, size)| (n == self.index).then_some(size))
            .context("unknown slot")?;
        if self.preview.as_ref().is_none_or(|p| p.index != self.index) {
            let source = self.source.as_ref().context("select V1.03")?;
            let (stock, capacity) = Project::default().artwork_preview(source, self.index)?;
            let (draft, _capacity) = project.artwork_preview(source, self.index)?;
            let texture = |name, data: &[u8]| {
                ui.ctx().load_texture(
                    name,
                    egui::ColorImage::from_rgb([w, h], data),
                    egui::TextureOptions::NEAREST,
                )
            };
            self.preview = Some(Preview {
                index: self.index,
                stock: texture("Original", &stock),
                draft: texture("Edited", &draft),
                capacity,
                lcd: None,
            });
        }
        let pair = self.preview.as_ref().context("no preview")?;
        let _help = ui.label(format!(
            "Drop a {w} × {h} PNG here. The encoded image must fit {} bytes.",
            pair.capacity
        ));
        let _row = ui.horizontal(|ui| {
            let views = [("Stock", &pair.stock), ("Project", &pair.draft)]
                .into_iter()
                .chain(pair.lcd.as_ref().map(|image| ("V1.03 startup LCD", image)));
            for (name, image) in views {
                let _col = ui.vertical(|ui| {
                    ui.set_width(246.0);
                    let _caption = ui.strong(name);
                    let zoom = match w {
                        24 => 6.0,
                        76 => 3.0,
                        _ => 1.0,
                    };
                    let _pic = ui.image((image.id(), image.size_vec2() * zoom));
                });
            }
        });
        Ok(())
    }
}
