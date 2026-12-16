// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The two ASCII sizes share one pointer table but have disjoint cells.
//! Store XOR masks to keep the stock outlines out of the project file.

use super::{Images, Project, theme};
use anyhow::{Context, Result, ensure};
use std::ops::Range;

pub(super) fn unhex(value: &str, len: usize) -> Result<Vec<u8>> {
    ensure!(
        value.len() == len * 2 && value.bytes().all(|c| c.is_ascii_hexdigit()),
        "expected {len} bytes of hexadecimal digits"
    );
    value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect()
}

fn shape(key: &str) -> Result<(u8, bool)> {
    let (size, code) = key.split_once('_').context("expected glyph size_code")?;
    let code = code.parse::<u8>()?;
    let large = size == "12";
    // The zero glyph aliases another symbol table. Never modify shared cells.
    ensure!(
        matches!(code, 33..=47 | 49..=126)
            && key == format!("{}_{code}", if large { 12 } else { 8 }),
        "expected a private 8×16 or 12×24 ASCII glyph"
    );
    Ok((code, large))
}

fn cell(data: &[u8], key: &str) -> Result<Range<usize>> {
    let (code, large) = shape(key)?;
    let (table, start, end, stride) = if large {
        (0x15_a5a4, 0x15_9400, 0x15_a5a0, 48)
    } else {
        (0x15_a5a0, 0x15_8250, 0x15_8830, 16)
    };
    let pixel = theme::pointer(data, table + 8 * usize::from(code - 32))?
        .checked_sub(0xc000_0000)
        .context("invalid ASCII pointer")?;
    ensure!(
        (start..end).contains(&pixel) && (pixel - start).is_multiple_of(stride),
        "unexpected ASCII cell for {key}"
    );
    Ok(pixel..pixel + stride)
}

fn mask(key: &str, hex: &str) -> Result<Vec<u8>> {
    let (_, large) = shape(key)?;
    let data = unhex(hex, if large { 48 } else { 16 })?;
    ensure!(
        !large
            || data
                .iter()
                .skip(1)
                .step_by(2)
                .all(|b| b.trailing_zeros() >= 4),
        "12×24 glyphs require four zero padding bits per row"
    );
    Ok(data)
}

impl Project {
    pub(super) fn validate_glyphs(&self) -> Result<()> {
        for (key, value) in &self.glyphs {
            ensure!(
                mask(key, value)?.iter().any(|&b| b != 0),
                "empty glyph edit {key}"
            );
        }
        Ok(())
    }

    pub(super) fn apply_glyphs(&self, images: &mut Images) -> Result<()> {
        for (key, value) in &self.glyphs {
            let range = cell(&images.firmware, key)?;
            let data = images.firmware.get_mut(range).context("missing glyph")?;
            for (dst, diff) in data.iter_mut().zip(mask(key, value)?) {
                *dst ^= diff;
            }
            images.patched = true;
        }
        Ok(())
    }

    /// Read the edited bitmap as one boolean per pixel, left to right,
    /// top to bottom. The key is width and decimal ASCII code joined
    /// with an underscore. For example, `12_65` selects the large A.
    ///
    /// # Errors
    ///
    /// Rejects edited sources, shared cells, unknown sizes and malformed masks.
    pub fn glyph(&self, stock: &Images, key: &str) -> Result<Vec<bool>> {
        ensure!(!stock.is_patched(), "glyphs require stock V1.03");
        let mut data = stock
            .firmware
            .get(cell(&stock.firmware, key)?)
            .context("missing glyph")?
            .to_owned();
        if let Some(value) = self.glyphs.get(key) {
            for (dst, diff) in data.iter_mut().zip(mask(key, value)?) {
                *dst ^= diff;
            }
        }
        let large = data.len() == 48;
        let mut pixels = Vec::new();
        for (i, b) in data.into_iter().enumerate() {
            let width = if large && i % 2 == 1 { 4 } else { 8 };
            pixels.extend((0..width).map(|j| b & (0x80 >> j) != 0));
        }
        Ok(pixels)
    }

    /// Toggle one pixel in the specified [glyph](Self::glyph). Toggling
    /// the same pixel twice undoes the edit. See [Project] for an example.
    ///
    /// # Errors
    ///
    /// Rejects invalid keys, masks and pixel coordinates.
    pub fn toggle_glyph(&mut self, key: &str, x: usize, y: usize) -> Result<()> {
        let (_, large) = shape(key)?;
        let (w, h) = if large { (12, 24) } else { (8, 16) };
        ensure!(x < w && y < h, "pixel outside glyph");
        let mut data = if let Some(value) = self.glyphs.get(key) {
            mask(key, value)?
        } else {
            vec![0; if large { 48 } else { 16 }]
        };
        *data
            .get_mut(y * (1 + usize::from(large)) + x / 8)
            .context("missing glyph pixel")? ^= 0x80 >> (x % 8);
        if data.iter().all(|&v| v == 0) {
            drop(self.glyphs.remove(key));
        } else {
            drop(self.glyphs.insert(key.to_owned(), super::super::hex(&data)));
        }
        Ok(())
    }
}
