// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Recolor V1.03's White option using the same source palettes as the
//! repository theme builder. Restrict the operation to verified sections.

use super::{Images, Project};
use anyhow::{Context, Result, ensure};
use std::ops::Range;

type Rgb = [u8; 3];

pub(super) fn word(rgb: Rgb) -> u16 {
    let [r, g, b] = rgb.map(u16::from);
    (((r * 31 + 127) / 255) << 11) | (((g * 63 + 127) / 255) << 5) | ((b * 31 + 127) / 255)
}

fn tint([r, g, b]: Rgb, theme: Rgb, invert: bool) -> Rgb {
    // thd75_fw.theme.colour uses Rec. 709 weights on gamma-encoded
    // channels. Rounded RGB565 grays can differ between channels.
    if r.max(g).max(b) - r.min(g).min(b) > 24 {
        return [r, g, b];
    }
    #[expect(
        clippy::suboptimal_flops,
        reason = "match the reference theme builder's separate operations"
    )]
    let factor = (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0;
    let factor = if invert { 1.0 - factor } else { factor };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounded byte scaled by a factor in 0..=1"
    )]
    theme.map(|v| (f64::from(v) * factor).round_ties_even() as u8)
}

fn tint_words(black: &[u8], white: &[u8], out: &mut [u8], theme: Rgb, digits: bool) -> Result<()> {
    for (index, (dst, light)) in out
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(white.as_chunks::<2>().0)
        .enumerate()
    {
        let dark = black.as_chunks::<2>().0.get(index);
        // White uses dedicated digits. Invert only entries where the
        // original two schemes differ, including White-only entries.
        let invert = digits && dark != Some(light);
        let src = if invert {
            light
        } else {
            dark.context("missing Black palette entry")?
        };
        let v = u16::from_le_bytes(*src);
        let rgb = [
            u8::try_from(((v >> 11) * 255 + 15) / 31)?,
            u8::try_from((((v >> 5) & 63) * 255 + 31) / 63)?,
            u8::try_from(((v & 31) * 255 + 15) / 31)?,
        ];
        dst.copy_from_slice(&word(tint(rgb, theme, invert)).to_le_bytes());
    }
    Ok(())
}

pub(super) fn pointer(data: &[u8], offset: usize) -> Result<usize> {
    let bytes = data
        .get(offset..offset + 4)
        .context("missing image offset")?;
    Ok(u32::from_le_bytes(bytes.try_into()?).try_into()?)
}

pub(super) fn palettes(art: &mut [u8], stock: &[u8], color: Rgb) -> Result<()> {
    let table = pointer(stock, 0x2c)?;
    let span = |index: usize| -> Result<Range<usize>> {
        let start = pointer(stock, table + index * 4)?;
        let end = if index == 17 {
            stock
                .iter()
                .rposition(|&v| v != 255)
                .context("empty palettes")?
                + 1
        } else {
            pointer(stock, table + (index + 1) * 4)?
        };
        Ok(start..end)
    };
    for pair in [0, 1, 2, 3, 5, 7, 8] {
        let white = span(pair + 9)?;
        tint_words(
            stock.get(span(pair)?).context("short Black palette")?,
            stock.get(white.clone()).context("short White palette")?,
            art.get_mut(white).context("short theme palette")?,
            color,
            pair >= 7,
        )?;
    }
    Ok(())
}

// White index, matching Black index and number of consecutive pairs from
// thd75_fw.theme.twins.closest_black_twin on the stock V1.03 section.
// Several identical icon banks reuse the earlier Black palettes.
const PAIRS: [(usize, usize, usize); 20] = [
    (590, 588, 2),
    (596, 594, 2),
    (608, 602, 6),
    (620, 614, 6),
    (633, 626, 3),
    (636, 626, 1),
    (637, 630, 1),
    (638, 628, 1),
    (639, 632, 1),
    (731, 640, 27),
    (758, 640, 4),
    (762, 671, 12),
    (774, 656, 6),
    (780, 689, 2),
    (782, 664, 3),
    (785, 694, 37),
    (828, 602, 6),
    (838, 834, 3),
    (841, 836, 1),
    (845, 842, 3),
];

fn plte(stock: &[u8], index: usize) -> Result<Range<usize>> {
    // All 127 V1.03 twins use an indexed PNG with PLTE following IHDR.
    let start = pointer(stock, 0x30 + index * 4)? + 41;
    let header = stock.get(start - 8..start).context("short icon header")?;
    let (length, tag) = header.split_at(4);
    ensure!(tag == b"PLTE", "unexpected palette for icon {index}");
    Ok(start..start + usize::try_from(u32::from_be_bytes(length.try_into()?))?)
}

pub(super) fn icons(art: &mut [u8], stock: &[u8], color: Rgb) -> Result<()> {
    for (first, source, count) in PAIRS {
        for i in 0..count {
            let dark = stock.get(plte(stock, source + i)?).context("short icon")?;
            let range = plte(stock, first + i)?;
            let output = art
                .get_mut(range.start..range.end + 4)
                .context("short PLTE")?;
            let (data, checksum) = output.split_at_mut(range.len());
            ensure!(
                data.len().is_multiple_of(3) && dark.len() >= data.len(),
                "invalid icon palette size"
            );
            for (dst, src) in data
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(dark.as_chunks::<3>().0)
            {
                dst.copy_from_slice(&tint(*src, color, false));
            }
            let mut hasher = crc32fast::Hasher::new();
            hasher.update(b"PLTE");
            hasher.update(data);
            checksum.copy_from_slice(&hasher.finalize().to_be_bytes());
        }
    }
    Ok(())
}

pub(super) fn recolor(
    images: &mut Images,
    stock: &[u8],
    color: Rgb,
    icon_color: Rgb,
) -> Result<()> {
    if color != Project::ORANGE {
        images
            .firmware
            .get_mut(0x8798..0x879e)
            .context("theme label")?
            .copy_from_slice(b"Custom");
        let (black, white) = images
            .firmware
            .get_mut(0x15_fafc..0x15_fb24)
            .context("short text palettes")?
            .split_at_mut(20);
        tint_words(black, black, white, color, false)?;
        palettes(&mut images.art, stock, color)?;
    }
    if icon_color != Project::ORANGE {
        icons(&mut images.art, stock, icon_color)?;
    }
    Ok(())
}

impl Project {
    /// Preview eight 24×24 indexed icons as a 192×24 RGB8 strip on black.
    /// This uses the guest's PNG palette data and transparency key. For
    /// actual LCD colors, boot the edited firmware and select menu 906.
    /// See [Project] for an example.
    ///
    /// # Errors
    ///
    /// Requires an unmodified V1.03 base and a theme. Fails if an icon
    /// has an invalid palette, size or index.
    pub fn icon_samples(&self, stock: &Images) -> Result<Vec<u8>> {
        let theme = self.theme.context("enable a theme first")?;
        ensure!(!stock.is_patched(), "icon samples require stock V1.03");
        let mut data = stock.art.clone();
        icons(&mut data, &stock.art, self.icons.unwrap_or(theme))?;
        self.replace_icons(&mut data)?;
        let mut output = vec![0; 192 * 24 * 3];
        for (column, index) in [732, 734, 736, 739, 744, 752, 753, 817]
            .into_iter()
            .enumerate()
        {
            let start = pointer(&data, 0x30 + index * 4)?;
            let end = pointer(&data, 0x30 + index * 4 + 4)?;
            let png = data.get(start..end).context("missing sample icon")?;
            let mut decoder = png::Decoder::new(std::io::Cursor::new(png)).read_info()?;
            let mut indices = [0; 24 * 24];
            let frame = decoder.next_frame(&mut indices)?;
            ensure!(
                frame.width == 24
                    && frame.height == 24
                    && frame.color_type == png::ColorType::Indexed
                    && frame.bit_depth == png::BitDepth::Eight,
                "invalid V1.03 sample icon"
            );
            let palette = decoder
                .info()
                .palette
                .as_deref()
                .context("missing sample palette")?
                .as_chunks::<3>()
                .0;
            for (y, src) in indices.as_chunks::<24>().0.iter().enumerate() {
                let offset = (y * 192 + column * 24) * 3;
                let row = output
                    .get_mut(offset..offset + 24 * 3)
                    .context("invalid icon position")?;
                for (dst, &i) in row.as_chunks_mut::<3>().0.iter_mut().zip(src) {
                    let rgb = palette.get(usize::from(i)).context("invalid icon index")?;
                    if word(*rgb) != 0xf81f {
                        *dst = *rgb;
                    }
                }
            }
        }
        Ok(output)
    }
}
