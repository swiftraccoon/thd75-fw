// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! One transparent layer on a private startup canvas. Do not copy the
//! original firmware picture into a saved project.

use super::{Images, Item, Project, artwork, glyph::unhex};
use anyhow::{Context, Result, ensure};
use std::{fmt::Write as _, io::Cursor, path::Path};

/// A logo on the 240×180 startup canvas. Use [`Project::import_logo`]
/// to center a PNG and change the coordinates to reposition it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logo {
    /// Left edge in pixels.
    pub x: usize,
    /// Top edge in pixels.
    pub y: usize,
    size: [usize; 2],
    pixels: Vec<u8>,
}

impl Logo {
    /// Imported width and height in pixels.
    #[must_use]
    pub const fn size(&self) -> [usize; 2] {
        self.size
    }

    pub(super) fn validate(&self) -> Result<()> {
        let [width, height] = self.size;
        ensure!(
            (1..=240).contains(&width)
                && (1..=180).contains(&height)
                && self.x <= 240 - width
                && self.y <= 180 - height
                && self.pixels.len() == width * height * 3,
            "logo must fit inside the 240×180 startup picture"
        );
        Ok(())
    }

    pub(super) fn paint(&self, canvas: &mut [u8]) -> Result<()> {
        self.validate()?;
        let [width, _height] = self.size;
        for (i, pixel) in self.pixels.as_chunks::<3>().0.iter().enumerate() {
            if *pixel == artwork::CLEAR {
                continue;
            }
            let start = ((self.y + i / width) * 240 + self.x + i % width) * 3;
            canvas
                .get_mut(start..start + 3)
                .context("missing startup canvas")?
                .copy_from_slice(pixel);
        }
        Ok(())
    }

    pub(super) fn parse(item: &Item) -> Result<Self> {
        let table = item.as_table_like().context("expected logo table")?;
        ensure!(
            table.len() == 5,
            "expected width, height, x, y and pixels in logo"
        );
        let number = |field: &str| -> Result<usize> {
            Ok(usize::try_from(
                table
                    .get(field)
                    .and_then(Item::as_integer)
                    .context("missing logo dimension or position")?,
            )?)
        };
        let size = [number("width")?, number("height")?];
        let [width, height] = size;
        ensure!(width <= 240 && height <= 180, "logo too large");
        let pixels = unhex(
            table
                .get("pixels")
                .and_then(Item::as_str)
                .context("missing logo pixels")?,
            width * height * 3,
        )?;
        let logo = Self {
            x: number("x")?,
            y: number("y")?,
            size,
            pixels,
        };
        logo.validate()?;
        Ok(logo)
    }

    pub(super) fn write(&self, text: &mut String) -> Result<()> {
        let [width, height] = self.size;
        writeln!(
            text,
            "\n[logo]\nwidth = {width}\nheight = {height}\nx = {}\ny = {}\npixels = \"{}\"",
            self.x,
            self.y,
            super::super::hex(&self.pixels)
        )?;
        Ok(())
    }
}

impl Project {
    /// Center a local PNG logo on startup picture 592, using the Ocean
    /// drawing as a background when none was selected. The PNG may be
    /// smaller than 240×180. Transparent pixels reveal the background.
    /// See [Project] for an example.
    ///
    /// # Errors
    ///
    /// Returns image format, palette, size or source validation errors.
    /// A failed import preserves the original project.
    pub fn import_logo(&mut self, stock: &Images, path: &Path) -> Result<()> {
        let data = artwork::import_file(path)?;
        let mut decoder = png::Decoder::new(Cursor::new(&data));
        let info = decoder.read_header_info()?;
        let [width, height] = [usize::try_from(info.width)?, usize::try_from(info.height)?];
        ensure!(
            width <= 240 && height <= 180,
            "choose a PNG logo up to 240×180"
        );
        let pixels = artwork::decode(&data, [width, height], true)?;
        let mut draft = self.clone();
        draft.logo = Some(Logo {
            x: (240 - width) / 2,
            y: (180 - height) / 2,
            size: [width, height],
            pixels,
        });
        let _background = draft
            .artwork
            .entry("592".into())
            .or_insert_with(|| "ocean".into());
        drop(draft.artwork_preview(stock, 592)?);
        *self = draft;
        Ok(())
    }
}
