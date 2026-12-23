// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Portable edits to verified V1.03 images. No host paths or raw patch commands.

use super::{CatalogPatch, Images};
use crate::{DspMode, Radio};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
};
use toml_edit::{DocumentMut, Item};

mod artwork;
mod glyph;
mod keys;
mod logo;
mod manifest;
mod theme;
pub use logo::Logo;

const FORMAT: &str = "thd75-v103-project-1";
const LIMIT: u64 = 2 * 1024 * 1024;

/// Settings for a local V1.03 display preview. Create a project in the
/// desktop setup window or edit a TOML recipe. Each preview starts from
/// the original updater or extracted stock files.
///
/// ```no_run
/// use std::path::Path;
/// use thd75_emu::{CatalogPatch, DspMode, Images, Project};
///
/// # fn main() -> anyhow::Result<()> {
/// let stock = Path::new("../ref/extracted");
/// let mut recipe = Project::read(Path::new("projects/ocean.toml"))?;
/// assert!(recipe.contains(CatalogPatch::ScreenCapture));
/// let labels = Project::menu_titles(stock)?;
/// assert_eq!(labels.len(), 207);
/// recipe.theme = Some([92, 235, 155]);
/// let samples = recipe.icon_samples(&Images::load(stock, None)?)?;
/// assert_eq!(samples.len(), 192 * 24 * 3);
/// let original = Images::load(stock, None)?;
/// let first = recipe.startup_picture(stock)?;
/// assert_eq!(first.len(), 240 * 180 * 3);
/// recipe.toggle_glyph("12_65", 3, 5)?;
/// assert_eq!(recipe.glyph(&original, "12_65")?.len(), 12 * 24);
/// recipe.import_png(&original, 517, Path::new("selected.png"))?;
/// recipe.import_logo(&original, Path::new("logo.png"))?;
/// let (art, _) = recipe.artwork_preview(&original, 592)?;
/// assert_eq!(art.len(), first.len());
/// let radio = recipe.open(stock, None, DspMode::Reply, None, 0)?;
/// recipe.export_patch(stock, Path::new("private.patch.toml"))?;
/// recipe.save(Path::new("mint.toml"))?;
/// # Ok(()) }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    /// Optional RGB theme replacing White in menu 906.
    pub theme: Option<[u8; 3]>,
    /// Optional second RGB accent for the 127 themed PNG icons.
    pub icons: Option<[u8; 3]>,
    /// Extend the front PF decoders for externally assigned screen capture.
    pub capture: bool,
    /// Replacement English menu titles, keyed by three-character menu code.
    pub titles: BTreeMap<String, String>,
    /// RGB8 artwork by V1.03 index, as pixel hex or the `ocean` drawing.
    /// Use [`Self::import_png`] to create an entry from a local PNG.
    pub artwork: BTreeMap<String, String>,
    /// Optional foreground PNG placed on a custom startup background.
    pub logo: Option<Logo>,
    /// Bit differences from the original ASCII cells. See [`Self::glyph`].
    pub glyphs: BTreeMap<String, String>,
    /// Temporary PF key assignments by menu number. See [`Self::KEY_CHOICES`].
    pub keys: BTreeMap<String, String>,
}

impl Project {
    /// Accent used by the built-in orange-on-black patch.
    pub const ORANGE: [u8; 3] = [255, 140, 0];

    /// Whether this recipe includes the given catalog preview.
    #[must_use]
    pub fn contains(&self, patch: CatalogPatch) -> bool {
        match patch {
            CatalogPatch::Orange => {
                self.theme == Some(Self::ORANGE) && self.icons.is_none_or(|c| c == Self::ORANGE)
            }
            CatalogPatch::ScreenCapture => self.capture,
        }
    }

    /// Read a local TOML recipe of at most 2 MiB. Firmware-specific checks
    /// run at [load time](Self::load). See the [example](Self).
    ///
    /// # Errors
    ///
    /// Fails on file errors, unsupported fields or malformed edits.
    pub fn read(path: &Path) -> Result<Self> {
        let info = path
            .metadata()
            .with_context(|| format!("read {}", path.display()))?;
        ensure!(
            info.is_file() && info.len() <= LIMIT,
            "choose a project file of up to 2 MiB"
        );
        let mut text = String::new();
        let size = File::open(path)?
            .take(LIMIT + 1)
            .read_to_string(&mut text)?;
        ensure!(size as u64 <= LIMIT, "project exceeds 2 MiB");
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self> {
        let doc = text.parse::<DocumentMut>()?;
        ensure!(
            doc.get("format").and_then(Item::as_str) == Some(FORMAT),
            "expected a {FORMAT} project"
        );
        let mut project = Self::default();
        for (key, item) in doc.iter() {
            match key {
                "format" => {}
                "capture" => {
                    project.capture = item.as_bool().context("expected capture boolean")?;
                }
                "theme" | "icons" => {
                    let hex = item.as_str().context("expected theme string")?;
                    ensure!(
                        hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
                        "expected RRGGBB theme color"
                    );
                    let [_, r, g, b] = u32::from_str_radix(hex, 16)?.to_be_bytes();
                    if key == "theme" {
                        project.theme = Some([r, g, b]);
                    } else {
                        project.icons = Some([r, g, b]);
                    }
                }
                "logo" => project.logo = Some(Logo::parse(item)?),
                "titles" | "artwork" | "glyphs" | "keys" => {
                    let entries = item
                        .as_table_like()
                        .with_context(|| format!("expected {key} table"))?
                        .iter()
                        .map(|(code, label)| {
                            let value = label
                                .as_str()
                                .with_context(|| format!("expected {key} string"))?;
                            Ok((code.to_owned(), value.to_owned()))
                        })
                        .collect::<Result<_>>()?;
                    match key {
                        "titles" => project.titles = entries,
                        "artwork" => project.artwork = entries,
                        "glyphs" => project.glyphs = entries,
                        _ => project.keys = entries,
                    }
                }
                _ => anyhow::bail!("unknown project field {key}"),
            }
        }
        project.validate()?;
        Ok(project)
    }

    fn validate(&self) -> Result<()> {
        ensure!(self != &Self::default(), "choose at least one edit");
        ensure!(
            self.icons.is_none() || self.theme.is_some(),
            "icon colors require a theme"
        );
        for color in [self.theme, self.icons].into_iter().flatten() {
            ensure!(
                !matches!(theme::word(color), 0 | 0xf81f),
                "choose a visible accent other than black or transparent magenta"
            );
        }
        self.validate_artwork()?;
        self.validate_glyphs()?;
        let _slots = self.key_slots()?;
        ensure!(self.titles.len() <= 221, "too many title edits");
        for (code, title) in &self.titles {
            ensure!(
                matches!(
                    code.as_bytes(),
                    [b'1'..=b'9', b'0'..=b'9', b'0'..=b'9' | b'A']
                ),
                "invalid menu code {code}"
            );
            ensure!(
                !title.trim().is_empty()
                    && title.len() <= 19
                    && title.bytes().all(|b| (32..=126).contains(&b)),
                "menu {code} requires 1 to 19 printable ASCII characters"
            );
        }
        Ok(())
    }

    /// Write a portable TOML recipe to a new file. Includes no firmware,
    /// profile data or source paths. Includes any user-supplied pixels
    /// and chosen virtual key assignments. Call
    /// [load](Self::load) first to validate menu codes against V1.03.
    /// See the [example](Self).
    ///
    /// # Errors
    ///
    /// Returns validation and file errors. Existing files are never replaced.
    /// Removes a partial file if the filesystem permits.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let mut text = format!("format = \"{FORMAT}\"\ncapture = {}\n", self.capture);
        for (field, color) in [("theme", self.theme), ("icons", self.icons)] {
            if let Some(rgb) = color {
                use std::fmt::Write as _;
                writeln!(text, "{field} = \"{}\"", super::hex(&rgb))?;
            }
        }
        if let Some(logo) = &self.logo {
            logo.write(&mut text)?;
        }
        for (name, entries) in [
            ("titles", &self.titles),
            ("artwork", &self.artwork),
            ("glyphs", &self.glyphs),
            ("keys", &self.keys),
        ] {
            use std::fmt::Write as _;
            if entries.is_empty() {
                continue;
            }
            writeln!(text, "\n[{name}]")?;
            for (code, title) in entries {
                // Printable ASCII only. Escape the two special characters of
                // a TOML basic string and preserve the user's literal spaces.
                let escaped = title.replace('\\', "\\\\").replace('"', "\\\"");
                writeln!(text, "{code} = \"{escaped}\"")?;
            }
        }
        ensure!(text.len() as u64 <= LIMIT, "project exceeds 2 MiB");
        Self::write_new(path, &text)
    }

    fn write_new(path: &Path, text: &str) -> Result<()> {
        let mut options = File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = options.mode(0o600);
        }
        let mut file = options.write(true).create_new(true).open(path)?;
        if let Err(error) = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
        {
            drop(file);
            drop(std::fs::remove_file(path));
            return Err(error.into());
        }
        Ok(())
    }

    /// List every stock menu title, grouping codes that share text.
    /// Each returned pair holds the codes and their English title.
    /// See the [example](Self).
    ///
    /// # Errors
    ///
    /// Returns stock file and title table validation errors.
    pub fn menu_titles(stock: &Path) -> Result<Vec<(Vec<String>, String)>> {
        let mut by_slot = BTreeMap::new();
        for (offset, entry) in Images::load(stock, None)?.title_slots()? {
            let (codes, _) = by_slot
                .entry(offset)
                .or_insert_with(|| (Vec::new(), entry.label));
            codes.push(entry.code);
        }
        let mut rows: Vec<_> = by_slot.into_values().collect();
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(rows)
    }

    fn rename(&self, images: &mut Images) -> Result<()> {
        let slots = images.title_slots()?;
        let mut changes = BTreeMap::new();
        for (code, value) in &self.titles {
            let (offset, entry) = slots
                .iter()
                .find(|(_, e)| e.code == *code)
                .with_context(|| format!("unknown menu {code}"))?;
            if let Some(old) = changes.insert(*offset, value) {
                ensure!(
                    old == value,
                    "menu {code} shares its title with a conflicting edit"
                );
            }
            if entry.label != *value {
                let label = images
                    .firmware
                    .get_mut(*offset..*offset + 20)
                    .context("missing title")?;
                label.fill(0);
                label
                    .get_mut(..value.len())
                    .context("title too long")?
                    .copy_from_slice(value.as_bytes());
                images.patched = true;
            }
        }
        Ok(())
    }

    /// Load stock V1.03 and apply the display edits in memory. Virtual
    /// key assignments take effect only in [`Self::open`]. See the
    /// [example](Self) to start a guest using [open](Self::open).
    ///
    /// # Errors
    ///
    /// Rejects unknown firmware, malformed edits and conflicting changes.
    pub fn load(&self, stock: &Path, boot: Option<&Path>) -> Result<Images> {
        self.validate()?;
        let mut images = Images::load(stock, boot)?;
        self.verify_keys(&images)?;
        let stock_art = self.theme.map(|_| images.art.clone());
        if self.theme.is_some() {
            CatalogPatch::Orange.apply(&mut images)?;
        }
        if self.capture {
            CatalogPatch::ScreenCapture.apply(&mut images)?;
        }
        if let (Some(color), Some(art)) = (self.theme, stock_art) {
            theme::recolor(&mut images, &art, color, self.icons.unwrap_or(color))?;
        }
        if !self.titles.is_empty() {
            self.rename(&mut images)?;
        }
        self.apply_artwork(&mut images)?;
        self.apply_glyphs(&mut images)?;
        ensure!(
            images.is_patched() || !self.keys.is_empty(),
            "project leaves stock firmware unchanged"
        );
        images.sync_boot()?;
        Ok(images)
    }

    /// Start this preview with a temporary radio or a dedicated profile.
    /// Virtual key assignments require a temporary radio with DSP service.
    /// The fingerprint includes firmware edits only. See [`Radio::open_profile`]
    /// for persistence details and [Project] for an example.
    ///
    /// # Errors
    ///
    /// Returns project, guest startup and profile compatibility errors.
    pub fn open(
        &self,
        stock: &Path,
        boot: Option<&Path>,
        dsp: DspMode,
        profile: Option<&Path>,
        input: u8,
    ) -> Result<Radio> {
        ensure!(
            self.keys.is_empty() || (profile.is_none() && dsp != DspMode::Timeout),
            "project PF assignments require a temporary radio with DSP service"
        );
        let images = self.load(stock, boot)?.with_boot_input(input)?;
        if let Some(path) = profile {
            Radio::open_profile(images, dsp, path)
        } else {
            let mut radio = Radio::with_dsp(images, dsp)?;
            if !self.keys.is_empty() {
                radio.preview_keys(self.key_slots()?)?;
            }
            Ok(radio)
        }
    }
}

#[cfg(test)]
mod tests;
