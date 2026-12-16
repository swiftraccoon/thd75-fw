// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Decode local artwork into pixels. Never pass user-supplied PNG chunks
//! into the guest. Keep the section offsets and original slot sizes fixed.

use super::{
    Images, Project,
    glyph::unhex,
    theme::{pointer, word},
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{Cursor, Read},
    ops::Range,
    path::Path,
};

type Rgb = [u8; 3];
pub(super) const CLEAR: Rgb = [255, 0, 255];

fn size(index: usize) -> Result<[usize; 2]> {
    match index {
        508..=543 => Ok([76, 40]),
        592 | 593 => Ok([240, 180]),
        598..=601
        | 640..=655
        | 660..=662
        | 665
        | 667..=682
        | 687..=689
        | 692
        | 697
        | 703
        | 726..=727
        | 731..=746
        | 751..=753
        | 756
        | 758..=773
        | 778..=780
        | 783
        | 788
        | 794
        | 817..=818 => Ok([24, 24]),
        _ => anyhow::bail!("unsupported V1.03 artwork index {index}"),
    }
}

fn slot(art: &[u8], index: usize) -> Result<Range<usize>> {
    let [w, h] = size(index)?;
    let start = pointer(art, 0x30 + index * 4)?;
    let end = pointer(art, 0x34 + index * 4)?;
    let png = art.get(start..end).context("invalid image bounds")?;
    let info = png::Decoder::new(Cursor::new(png)).read_info()?;
    let data = info.info();
    ensure!(
        data.width as usize == w
            && data.height as usize == h
            && data.bit_depth == png::BitDepth::Eight
            && data.color_type
                == if index < 592 {
                    png::ColorType::Grayscale
                } else {
                    png::ColorType::Indexed
                },
        "unexpected image {index}"
    );
    Ok(start..end)
}

pub(super) fn decode(png: &[u8], [w, h]: [usize; 2], expand: bool) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(png),
        png::Limits {
            bytes: 2 * 1024 * 1024,
        },
    );
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    if expand {
        decoder.set_transformations(png::Transformations::normalize_to_color8());
    }
    let header = decoder.read_header_info()?;
    ensure!(
        header.width as usize == w && header.height as usize == h,
        "expected a {w}×{h} PNG"
    );
    let mut reader = decoder.read_info()?;
    ensure!(
        reader.info().animation_control.is_none(),
        "choose a still PNG"
    );
    let mut bytes = vec![0; w * h * 4];
    let frame = reader.next_frame(&mut bytes)?;
    bytes.truncate(frame.buffer_size());
    reader.finish()?;
    if !expand {
        return Ok(bytes);
    }
    let mut rgb = Vec::with_capacity(w * h * 3);
    for pixel in bytes.chunks_exact(frame.color_type.samples()) {
        let color = match pixel {
            [_, alpha] | [_, _, _, alpha] if *alpha < 128 => CLEAR,
            [gray] | [gray, _] => [*gray; 3],
            [red, green, blue, ..] => [*red, *green, *blue],
            _ => anyhow::bail!("unexpected PNG pixel"),
        };
        rgb.extend(color);
    }
    Ok(rgb)
}

// The menu icons use grayscale PNGs as indices into palette 7 for
// Black and palette 16 for White or the project theme. Match the
// guest LCD's integer conversion, including the transparent key.
fn menu_palette(art: &[u8], index: usize) -> Result<Vec<Rgb>> {
    let bank = if index < 526 { 7 } else { 16 };
    let start = pointer(art, pointer(art, 0x2c)? + bank * 4)?;
    let palette = art
        .get(start..start + 256)
        .context("missing menu palette")?;
    palette
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| {
            let v = u16::from_le_bytes(*p);
            Ok([
                u8::try_from((v >> 11) * 255 / 31)?,
                u8::try_from(((v >> 5) & 63) * 255 / 63)?,
                u8::try_from((v & 31) * 255 / 31)?,
            ])
        })
        .collect()
}

fn nearest(palette: &[Rgb], color: Rgb) -> Result<u8> {
    let (_, i) = palette
        .iter()
        .enumerate()
        .filter(|(_, p)| (**p == CLEAR) == (color == CLEAR))
        .map(|(i, p)| {
            let distance: u32 = p
                .iter()
                .zip(color)
                .map(|(a, b)| u32::from(a.abs_diff(b)).pow(2))
                .sum();
            (distance, i)
        })
        .min()
        .context("missing palette entry")?;
    Ok(u8::try_from(i)?)
}

fn encode(art: &[u8], index: usize, hex: &str, logo: Option<&super::Logo>) -> Result<Vec<u8>> {
    let [w, h] = size(index)?;
    let mut bytes = if hex == "ocean" {
        ocean(w, h, matches!(index,517..=525 | 535..=543))
    } else {
        unhex(hex, w * h * 3)?
    };
    if index == 592
        && let Some(logo) = logo
    {
        logo.paint(&mut bytes)?;
    }
    let menu = index < 592;
    let mut palette = if menu {
        menu_palette(art, index)?
    } else {
        Vec::new()
    };
    let mut indices = Vec::with_capacity(w * h);
    for &pixel in bytes.as_chunks::<3>().0 {
        let color = if word(pixel) == 0xf81f { CLEAR } else { pixel };
        if menu {
            indices.push(nearest(&palette, color)?);
        } else if let Some(value) = palette.iter().position(|p| *p == color) {
            indices.push(u8::try_from(value)?);
        } else {
            indices.push(u8::try_from(palette.len()).with_context(|| {
                format!(
                    "image {index} needs more than 256 colors. Reduce the palette before importing."
                )
            })?);
            palette.push(color);
        }
    }
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, w.try_into()?, h.try_into()?);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    if menu {
        encoder.set_color(png::ColorType::Grayscale);
    } else {
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_palette(palette.as_flattened());
    }
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&indices)?;
    writer.finish()?;
    let capacity = slot(art, index)?.len();
    ensure!(
        png.len() <= capacity,
        "image {index} needs {} bytes in a {capacity}-byte slot. Simplify the design or reduce colors.",
        png.len()
    );
    Ok(png)
}

// An original, resolution-independent example. Integer geometry keeps
// the project fingerprint reproducible and the recipe free of bitmaps.
fn ocean(width: usize, height: usize, highlight: bool) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        let line = y * 180 / height;
        for x in 0..width {
            let d = (x.abs_diff(width / 2) * 180) / height;
            let wave = (x * 180 / height + 5) % 40;
            // The smallest indexed icon has only 180 bytes for its
            // complete PNG, so give the status badge a three-color motif.
            let shade = if width == 24 {
                if y >= 14 {
                    if matches!(y, 15 | 19) && d < 25 {
                        [255, 205, 89]
                    } else {
                        [6, 112, 176]
                    }
                } else if d * d + line.abs_diff(85).pow(2) < 42 * 42 {
                    [255, 205, 89]
                } else {
                    [10, 35, 82]
                }
            } else if highlight && (x == 0 || y == 0 || x + 1 == width || y + 1 == height) {
                [255, 255, 255]
            } else if line >= 103 {
                let depth = line - 103;
                if depth % 18 < 4 && d < 47 - depth / 2 {
                    [255, 184, 90]
                } else if (depth + wave.abs_diff(20) / 2) % 26 < 5 {
                    [57, 221, 231]
                } else if depth < 46 {
                    [6, 112, 176]
                } else {
                    [9, 56, 110]
                }
            } else if d * d + line.abs_diff(85).pow(2) < 42 * 42 {
                if line < 82 {
                    [255, 205, 89]
                } else {
                    [255, 134, 51]
                }
            } else if line >= 96 {
                [255, 142, 82]
            } else if line >= 81 {
                [53, 134, 172]
            } else if line >= 57 {
                [23, 85, 143]
            } else {
                [10, 35, 82]
            };
            pixels.extend(shade);
        }
    }
    pixels
}

pub(super) fn import_file(path: &Path) -> Result<Vec<u8>> {
    ensure!(path.metadata()?.is_file(), "choose a regular PNG file");
    let file = File::open(path)?;
    let mut data = Vec::new();
    let _size = file.take(super::LIMIT + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= super::LIMIT,
        "choose a PNG of up to 2 MiB"
    );
    Ok(data)
}

impl Project {
    fn preview_source(&self, stock: &Images) -> Result<Vec<u8>> {
        let mut art = stock.art.clone();
        if let Some(color) = self.theme {
            super::theme::palettes(&mut art, &stock.art, color)?;
            super::theme::icons(&mut art, &stock.art, self.icons.unwrap_or(color))?;
        }
        Ok(art)
    }

    /// Boot a disposable guest and return the first post-reset LCD flush
    /// as 240×180 RGB8 pixels, before Home. Uses the default boot input,
    /// factory settings, and application reset. No profile is read.
    /// See [Project] for an example.
    ///
    /// # Errors
    ///
    /// Returns project validation, guest startup and missing display errors.
    pub fn startup_picture(&self, stock: &Path) -> Result<Vec<u8>> {
        let images = if self == &Self::default() {
            Images::load(stock, None)?
        } else {
            self.load(stock, None)?
        };
        crate::startup::startup_picture(&images)
    }

    /// Editable artwork indices and dimensions. Includes menu grid
    /// icons, two full-screen pictures, and indexed 24×24 icons.
    pub fn artwork_slots() -> impl Iterator<Item = (usize, [usize; 2])> {
        (508..=818).filter_map(|i| size(i).ok().map(|s| (i, s)))
    }

    /// Read a local still PNG of up to 2 MiB into this project. Only the
    /// RGB pixels are saved. Alpha below 128 becomes transparent magenta.
    /// A failed import preserves the previous draft. See [Project] for an example.
    ///
    /// # Errors
    ///
    /// Rejects edited sources, bad sizes, unsupported images and edits
    /// that exceed the original V1.03 slot.
    pub fn import_png(&mut self, stock: &Images, index: usize, path: &Path) -> Result<()> {
        ensure!(!stock.is_patched(), "artwork requires stock V1.03");
        let data = import_file(path)?;
        let hex = super::super::hex(&decode(&data, size(index)?, true)?);
        drop(encode(
            &self.preview_source(stock)?,
            index,
            &hex,
            self.logo.as_ref(),
        )?);
        drop(self.artwork.insert(index.to_string(), hex));
        Ok(())
    }

    /// Show the slot's decoded RGB8 pixels on black, after palette
    /// conversion. The return value also gives the slot capacity in bytes.
    /// See [Project] for an example.
    ///
    /// # Errors
    ///
    /// Requires verified stock V1.03 and a valid image for the slot.
    pub fn artwork_preview(&self, stock: &Images, index: usize) -> Result<(Vec<u8>, usize)> {
        ensure!(!stock.is_patched(), "artwork requires stock V1.03");
        let source = self.preview_source(stock)?;
        let art = source.as_slice();
        let range = slot(art, index)?;
        let capacity = range.len();
        let edited;
        let png = if let Some(hex) = self.artwork.get(&index.to_string()) {
            edited = encode(art, index, hex, self.logo.as_ref())?;
            &edited[..]
        } else {
            art.get(range).context("missing source PNG")?
        };
        let mut result = if index < 592 {
            let palette = menu_palette(art, index)?;
            let mut rgb = Vec::new();
            for value in decode(png, size(index)?, false)? {
                rgb.extend_from_slice(
                    palette
                        .get(usize::from(value))
                        .context("invalid menu color")?,
                );
            }
            rgb
        } else {
            decode(png, size(index)?, true)?
        };
        for pixel in result.as_chunks_mut::<3>().0 {
            if word(*pixel) == 0xf81f {
                *pixel = [0; 3];
            }
        }
        Ok((result, capacity))
    }

    pub(super) fn validate_artwork(&self) -> Result<()> {
        if let Some(logo) = &self.logo {
            ensure!(
                self.artwork.contains_key("592"),
                "choose custom artwork for slot 592 before placing a logo"
            );
            logo.validate()?;
        }
        for (key, value) in &self.artwork {
            let index = key.parse::<usize>()?;
            let [w, h] = size(index)?;
            ensure!(key == &index.to_string(), "noncanonical image index");
            if value != "ocean" {
                drop(unhex(value, w * h * 3)?);
            }
        }
        Ok(())
    }

    pub(super) fn replace_icons(&self, art: &mut [u8]) -> Result<()> {
        for (key, value) in &self.artwork {
            let index = key.parse::<usize>()?;
            let png = encode(art, index, value, self.logo.as_ref())?;
            let range = slot(art, index)?;
            let out = art.get_mut(range).context("invalid image slot")?;
            out.fill(0xff);
            out.get_mut(..png.len())
                .context("slot overflow")?
                .copy_from_slice(&png);
        }
        Ok(())
    }

    pub(super) fn apply_artwork(&self, images: &mut Images) -> Result<()> {
        if !self.artwork.is_empty() {
            self.replace_icons(&mut images.art)?;
            images.patched = true;
        }
        Ok(())
    }
}
