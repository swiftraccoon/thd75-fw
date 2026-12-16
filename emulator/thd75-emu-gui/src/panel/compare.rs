// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Paired display. Keep a full-size view for small windows and paint
//! only the pixels that changed when the difference layer is selected.

use anyhow::{Result, ensure};
use eframe::egui::{
    self, ColorImage, Context, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use thd75_emu::{HEIGHT, Screen, WIDTH};

use super::{ACCENT, MUTED, TEXT, button, lcd};
use crate::{App, worker::Reference};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub(super) enum Mode {
    #[default]
    Both,
    Stock,
    Edited,
    Changes,
}

pub(crate) struct Comparison {
    stock: TextureHandle,
    changes: TextureHandle,
    reference: Reference,
}

impl Comparison {
    #[cfg(test)]
    pub(crate) const fn pixels(&self) -> usize {
        self.reference.difference.pixels
    }

    #[cfg(test)]
    pub(crate) const fn sd_changed(&self) -> bool {
        self.reference.difference.sd_changed
    }

    pub(crate) fn upload(
        ctx: &Context,
        slot: &mut Option<Self>,
        reference: Reference,
        screen: &Screen,
        previous: Option<&Screen>,
    ) -> Result<()> {
        // Automatic ticks typically update only the step and peripheral
        // counters. Keep the GPU textures while both displays are stable.
        if let Some(pair) = slot
            && pair.reference.screen.rgb == reference.screen.rgb
            && previous.is_some_and(|old| old.rgb == screen.rgb)
        {
            pair.reference = reference;
            return Ok(());
        }
        let rgb = &reference.screen.rgb;
        ensure!(
            rgb.len() == WIDTH * HEIGHT * 3,
            "Invalid stock LCD dimensions"
        );
        let mut mask = Vec::with_capacity(rgb.len());
        for (a, b) in rgb
            .as_chunks::<3>()
            .0
            .iter()
            .zip(screen.rgb.as_chunks::<3>().0)
        {
            mask.extend_from_slice(if a == b {
                &[12, 18, 24]
            } else {
                &[255, 174, 72]
            });
        }
        let stock = ColorImage::from_rgb([WIDTH, HEIGHT], rgb);
        let diff = ColorImage::from_rgb([WIDTH, HEIGHT], &mask);
        if let Some(pair) = slot {
            pair.stock.set(stock, TextureOptions::NEAREST);
            pair.changes.set(diff, TextureOptions::NEAREST);
            pair.reference = reference;
        } else {
            *slot = Some(Self {
                stock: ctx.load_texture("Stock", stock, TextureOptions::NEAREST),
                changes: ctx.load_texture("Difference", diff, TextureOptions::NEAREST),
                reference,
            });
        }
        Ok(())
    }
}

pub(super) fn draw(app: &mut App, ui: &mut Ui, area: Rect) {
    let Some(pair) = &app.comparison else {
        lcd(ui, area, app.texture.as_ref(), app.error.as_deref());
        return;
    };
    let info = &pair.reference;
    let mut x = area.left();
    let options = [
        (Mode::Both, "Both"),
        (Mode::Stock, "Stock"),
        (Mode::Edited, "Edited"),
        (Mode::Changes, "Changes"),
    ];
    for (mode, title) in options {
        let rect = Rect::from_min_size(pos2(x, area.top() - 8.0), vec2(83.0, 28.0));
        if button(
            ui,
            rect,
            title,
            "Switch view. Inputs always go to both radios.",
            app.layout.mode != mode,
        ) {
            app.layout.mode = mode;
        }
        if app.layout.mode == mode {
            let _ = ui.painter().rect_filled(
                Rect::from_min_size(rect.left_bottom(), vec2(83.0, 2.0)),
                1,
                ACCENT,
            );
        }
        x += 90.0;
    }
    let section = Rect::from_min_max(area.min + vec2(0.0, 42.0), area.max - vec2(0.0, 42.0));
    let edited = app.texture.as_ref();
    match app.layout.mode {
        Mode::Both => {
            let middle = section.center().x;
            let left = Rect::from_min_max(section.min, pos2(middle - 16.0, section.bottom()));
            let right = Rect::from_min_max(pos2(middle + 16.0, section.top()), section.max);
            let top = left.center().y - (left.width() * 0.375).min(section.height() * 0.5) - 24.0;
            let name = app
                .source
                .catalog
                .map_or("Edited", thd75_emu::CatalogPatch::name);
            for (rect, texture, label) in [
                (left, Some(&pair.stock), "Stock V1.03"),
                (right, edited, name),
            ] {
                lcd(ui, rect, texture, None);
                let _ = ui.painter().text(
                    pos2(rect.center().x, top),
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(14.0),
                    MUTED,
                );
            }
        }
        Mode::Stock => lcd(ui, section, Some(&pair.stock), None),
        Mode::Edited => lcd(ui, section, edited, None),
        Mode::Changes => lcd(ui, section, Some(&pair.changes), None),
    }
    let first = info
        .first
        .map_or_else(String::new, |n| format!("     First change {n}"));
    let diff = &info.difference;
    let message = if diff.changes.is_empty() {
        "Match".to_owned()
    } else if diff.sd_changed {
        format!("{} pixels    SD changed", diff.pixels)
    } else {
        format!("{} pixels    Details on hover", diff.pixels)
    };
    let bar = Rect::from_min_size(
        area.left_bottom() - vec2(0.0, 21.0),
        vec2(area.width(), 30.0),
    );
    let _ = ui.painter().text(
        bar.center(),
        egui::Align2::CENTER_CENTER,
        format!("Step {}     {message}{first}", info.step),
        egui::FontId::proportional(14.0),
        if diff.changes.is_empty() {
            ACCENT
        } else {
            TEXT
        },
    );
    if !diff.changes.is_empty() {
        let _info = ui
            .interact(bar, ui.scope_id().with("differences"), egui::Sense::hover())
            .on_hover_text(diff.changes.join("\n"));
    }
}
