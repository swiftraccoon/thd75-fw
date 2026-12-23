// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Offline, static comparison reports. Only generated identifiers appear
//! in paths. Treat labels and file contents as untrusted text.

use super::save;
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::BTreeMap, fmt::Write as _, fs::File, io::Read, path::Path, process::ExitCode,
};
use thd75_emu::{HEIGHT, Screen, WIDTH};

pub(super) fn create(root: &Path) -> Result<()> {
    #[cfg(unix)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let _ = builder.mode(0o700);
    }
    builder
        .create(root)
        .with_context(|| format!("choose a new report directory: {}", root.display()))
}

fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let file = File::open(path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "expected a regular file");
    let _ = file.take(max + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= max, "oversized report input");
    Ok(data)
}

pub(super) fn capture(path: &Path) -> Result<Vec<u8>> {
    Screen::capture_rgb(&read(path, 129_654)?)
}

pub(super) fn baseline(dir: &Path) -> Result<BTreeMap<String, String>> {
    let bytes = read(&dir.join("observations.tsv"), 1_048_576)?;
    let mut lines = std::str::from_utf8(&bytes)?.lines();
    ensure!(
        lines.next() == Some("TH-D75 V1.03 survey v1"),
        "unsupported survey format"
    );
    let mut rows = BTreeMap::new();
    for line in lines {
        let (key, value) = line.split_once('\t').context("malformed survey row")?;
        ensure!(
            !key.is_empty()
                && key.len() <= 40
                && key.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric()),
            "invalid observation key"
        );
        ensure!(
            rows.insert(key.to_owned(), value.to_owned()).is_none(),
            "duplicate observation"
        );
    }
    ensure!(!rows.is_empty(), "empty baseline");
    for (key, detail) in &rows {
        let _pixels = verified_frame(dir, key, detail)?;
    }
    Ok(rows)
}

fn verified_frame(dir: &Path, key: &str, detail: &str) -> Result<Vec<u8>> {
    let pixels = read_png(&dir.join(format!("{key}.png")))
        .with_context(|| format!("reading frame {key}"))?;
    let expected = if key == "startup" {
        detail.strip_prefix("First LCD flush · RGB8 SHA-256 ")
    } else {
        detail
            .split_once(" | ticks ")
            .and_then(|(before, _)| before.rsplit(" | ").next())
    };
    let actual = Screen::exported_digest(&pixels, key == "startup")?;
    ensure!(
        expected == Some(actual.as_str()),
        "frame {key} does not match observations.tsv"
    );
    Ok(pixels)
}

pub(super) fn survey(
    root: &Path,
    rows: &BTreeMap<String, String>,
    summary: &str,
    previous: Option<(&Path, &BTreeMap<String, String>)>,
) -> Result<ExitCode> {
    let mut tsv = String::from("TH-D75 V1.03 survey v1\n");
    for (key, detail) in rows {
        writeln!(tsv, "{key}\t{detail}")?;
    }
    save(&root.join("observations.tsv"), tsv.as_bytes())?;
    render_survey(root, rows, summary, previous)
}

/// Compare completed captures without opening any firmware. Re-encode
/// the frames so the result is independent of both input directories.
pub(super) fn compare_saved(old: &Path, new: &Path, root: &Path) -> Result<ExitCode> {
    let previous = baseline(old)?;
    let rows = baseline(new)?;
    create(root)?;
    for (key, detail) in &rows {
        let pixels = verified_frame(new, key, detail)?;
        save(
            &root.join(format!("{key}.png")),
            &super::encode_rgb(&pixels)?,
        )?;
    }
    let count = |prefix: &str| rows.keys().filter(|key| key.starts_with(prefix)).count();
    let summary = format!(
        "{} current observations · {} titles · {} opened · {} previous observations",
        rows.len(),
        count("menu-"),
        count("open-"),
        previous.len()
    );
    survey(root, &rows, &summary, Some((old, &previous)))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn read_png(path: &Path) -> Result<Vec<u8>> {
    let bytes = read(path, 524_288)?;
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
    let info = reader.info();
    ensure!(
        info.width == u32::try_from(WIDTH)?
            && info.height == u32::try_from(HEIGHT)?
            && info.bit_depth == png::BitDepth::Eight
            && info.color_type == png::ColorType::Rgb
            && info.animation_control.is_none(),
        "expected a single RGB8 LCD frame"
    );
    let mut pixels = vec![0; WIDTH * HEIGHT * 3];
    let _frame = reader.next_frame(&mut pixels)?;
    reader.finish()?;
    Ok(pixels)
}

pub(super) struct Report<'a> {
    root: &'a Path,
    body: String,
    changed: usize,
}

impl<'a> Report<'a> {
    pub(super) const fn new(root: &'a Path) -> Self {
        Self {
            root,
            body: String::new(),
            changed: 0,
        }
    }

    fn header(&mut self, key: &str, details: &str, changed: bool) -> Result<()> {
        let class = if changed { "changed" } else { "same" };
        self.changed += usize::from(changed);
        writeln!(
            self.body,
            "<article class='{class}'><h2>{}</h2><p>{}</p>",
            escape(key),
            escape(details)
        )?;
        Ok(())
    }

    // Only generated names are interpolated into src. Pixel inputs are
    // decoded and re-encoded before being copied into the output folder.
    fn image(&mut self, file: &str, name: &str, pixels: Option<&[u8]>) -> Result<()> {
        if let Some(rgb) = pixels {
            save(
                &self.root.join(format!("{file}.png")),
                &super::encode_rgb(rgb)?,
            )?;
        }
        writeln!(
            self.body,
            "<figure><img src='{file}.png' loading='lazy' width='240' height='180' alt='{name}'><figcaption>{name}</figcaption></figure>"
        )?;
        Ok(())
    }

    fn mask(&mut self, key: &str, a: &[u8], b: &[u8]) -> Result<()> {
        let pixels: Vec<_> = a
            .as_chunks::<3>()
            .0
            .iter()
            .zip(b.as_chunks::<3>().0)
            .flat_map(|(x, y)| if x == y { [20, 29, 41] } else { [255, 178, 65] })
            .collect();
        self.image(&format!("{key}-mask"), "Changed pixels", Some(&pixels))
    }

    fn dsp_changes(&mut self, stock: &str, edited: &str) -> Result<()> {
        // Omit unchanged lines. Preserve order and repeated lines, even
        // when only one report includes extra tone-label diagnostics.
        let mut left = stock.lines();
        let mut right = edited.lines();
        self.body.push_str("<pre>");
        loop {
            let (a, b) = (left.next(), right.next());
            if a.is_none() && b.is_none() {
                break;
            }
            if a != b {
                if let Some(line) = a {
                    writeln!(self.body, "<span>Stock   {}</span>", escape(line))?;
                }
                if let Some(line) = b {
                    writeln!(self.body, "<strong>Edited  {}</strong>", escape(line))?;
                }
            }
        }
        self.body.push_str("</pre>");
        Ok(())
    }

    pub(super) fn pair(
        &mut self,
        index: usize,
        description: &str,
        a: &Screen,
        b: &Screen,
        changes: &[String],
        dsp: Option<&(String, String)>,
    ) -> Result<()> {
        let key = format!("{index:04}");
        self.header(
            &format!("{key} · {description}"),
            &changes.join(", "),
            !changes.is_empty(),
        )?;
        if a.rgb != b.rgb {
            self.image(&format!("{key}-stock"), "Stock", Some(&a.rgb))?;
            self.image(&format!("{key}-patched"), "Edited", Some(&b.rgb))?;
            self.mask(&key, &a.rgb, &b.rgb)?;
        }
        if let Some((stock, edited)) = dsp {
            self.dsp_changes(stock, edited)?;
        }
        self.body.push_str("</article>\n");
        Ok(())
    }

    pub(super) fn finish(self, title: &str, summary: &str) -> Result<()> {
        self.write_page(title, summary, true)
    }

    fn write_page(self, title: &str, summary: &str, compared: bool) -> Result<()> {
        let comparison = if compared {
            format!(
                r#"<p>{} differences · 240 × 180 LCD · offline V1.03</p>
<input type="checkbox" id="diff"><label for="diff"> Show differences only</label>"#,
                self.changed
            )
        } else {
            "<p>Baseline · 240 × 180 LCD · offline V1.03</p>".to_owned()
        };
        let page = format!(
            r#"<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self'; style-src 'unsafe-inline'">
<title>{title}</title>
<style>
body{{background:#101723;color:#ecf0f7;max-width:960px;margin:3em auto;padding:0 1em;font:16px/1.45 system-ui}}
h1,h2{{letter-spacing:-.02em}}h2{{font-size:1.1em;margin:0}}p{{overflow-wrap:anywhere;color:#c2d3e1}}
article{{padding:1.2em;background:#1e2c3d;border-radius:10px;margin:1em auto;border-left:4px solid #6cdecc}}
.changed{{border-color:#ffb241}}.changed h2{{color:#ffb241}}figure{{display:inline-block;margin:.5em 1em 0 0}}
img{{image-rendering:pixelated;max-width:100%;height:auto}}figcaption{{font-size:.85em;color:#cedbea}}
pre{{white-space:pre-wrap;overflow-wrap:anywhere}}pre span{{color:#c2d3e1}}pre strong{{color:#ffce83}}
input:checked~.same{{display:none}}
</style><h1>{title}</h1><p>{summary}</p>{comparison}
{}</html>"#,
            self.body
        );
        save(&self.root.join("index.html"), page.as_bytes())
    }
}

fn render_survey(
    root: &Path,
    rows: &BTreeMap<String, String>,
    summary: &str,
    previous: Option<(&Path, &BTreeMap<String, String>)>,
) -> Result<ExitCode> {
    let mut report = Report::new(root);
    for (key, detail) in rows {
        let old = previous.and_then(|(dir, entries)| entries.get(key).map(|d| (dir, d)));
        let changed = previous.is_some() && old.is_none_or(|(_, value)| value != detail);
        report.header(key, detail, changed)?;
        if changed {
            if let Some((dir, prior)) = old {
                writeln!(report.body, "<p>Previous · {}</p>", escape(prior))?;
                let before = verified_frame(dir, key, prior)?;
                let after = verified_frame(root, key, detail)?;
                report.image(&format!("{key}-previous"), "Previous", Some(&before))?;
                report.image(key, "Current", None)?;
                if let Some(diff) = Screen::pixel_difference(&before, &after)? {
                    report.mask(key, &before, &after)?;
                    writeln!(report.body, "<p>{diff}</p>")?;
                } else {
                    report.body.push_str("<p>LCD unchanged</p>");
                }
            } else {
                report.body.push_str("<p>New observation</p>");
                report.image(key, "Current", None)?;
            }
            println!("Changed {key}");
        } else {
            report.image(key, "Current", None)?;
        }
        report.body.push_str("</article>\n");
    }
    if let Some((dir, prior)) = previous {
        for (key, detail) in prior.iter().filter(|(k, _)| !rows.contains_key(*k)) {
            report.header(key, "Missing observation", true)?;
            let before = verified_frame(dir, key, detail)?;
            report.image(&format!("{key}-previous"), "Previous", Some(&before))?;
            report.body.push_str("</article>\n");
            println!("Missing {key}");
        }
    }
    let count = report.changed;
    report.write_page("Firmware survey", summary, previous.is_some())?;
    let outcome = if previous.is_some() {
        format!("{count} differences")
    } else {
        "baseline".to_owned()
    };
    println!(
        "{} observations · {outcome} · {}",
        rows.len(),
        root.join("index.html").display()
    );
    Ok(status(count > 0))
}

fn status(changed: bool) -> ExitCode {
    if changed {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

pub(super) fn compare_capture(a: &[u8], b: &Screen, root: Option<&Path>) -> Result<ExitCode> {
    let diff = Screen::pixel_difference(a, &b.rgb)?;
    let text = diff.as_deref().unwrap_or("All pixels match");
    if let Some(root) = root {
        create(root)?;
        let mut report = Report::new(root);
        report.header("Final LCD", text, diff.is_some())?;
        report.image("reference", "Reference BMP", Some(a))?;
        report.image("current", "Guest", Some(&b.rgb))?;
        report.mask("lcd", a, &b.rgb)?;
        report.body.push_str("</article>");
        report.finish(
            "Capture comparison",
            "V1.03 bottom-up BGR converted to top-down RGB8",
        )?;
    }
    println!("{text}");
    Ok(status(diff.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Result<Self> {
            // Parallel comparisons can begin during the same clock tick.
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let path =
                env::temp_dir().join(format!("thd75-survey-{}-{nonce}-{id}", std::process::id()));
            create(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn startup_changes_show_both_sides_and_escape_edited_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut report = Report::new(Path::new("."));
        report.dsp_changes("same\nevent 67", "same\nevent 66\n<tag>&")?;
        assert!(!report.body.contains("same"), "unchanged diagnostic");
        for expected in ["Stock   event 67", "Edited  event 66", "&lt;tag&gt;&amp;"] {
            assert!(report.body.contains(expected), "missing {expected}");
        }
        Ok(())
    }

    #[test]
    fn baseline_compares_added_removed_and_changed_observations()
    -> Result<(), Box<dyn std::error::Error>> {
        let old = Folder::new()?;
        let new = Folder::new()?;
        let mut rgb = vec![0; WIDTH * HEIGHT * 3];
        save(&old.0.join("a.png"), &super::super::encode_rgb(&rgb)?)?;
        save(&old.0.join("b.png"), &super::super::encode_rgb(&rgb)?)?;
        let hash = Screen::exported_digest(&rgb, false)?;
        let previous = BTreeMap::from([
            ("a".into(), format!("<old> | {hash} | ticks 0")),
            ("b".into(), format!("gone | {hash} | ticks 0")),
        ]);
        assert_eq!(survey(&old.0, &previous, "test", None)?, ExitCode::SUCCESS);
        let prior = baseline(&old.0)?;
        assert_eq!(previous, prior);
        *rgb.last_mut().context("empty pixels")? = 255;
        save(&new.0.join("a.png"), &super::super::encode_rgb(&rgb)?)?;
        save(&new.0.join("c.png"), &super::super::encode_rgb(&rgb)?)?;
        let hash = Screen::exported_digest(&rgb, false)?;
        let rows = BTreeMap::from([
            ("a".into(), format!("printed & changed | {hash} | ticks 0")),
            ("c".into(), format!("added | {hash} | ticks 0")),
        ]);
        assert_eq!(
            survey(&new.0, &rows, "test", Some((&old.0, &prior)))?,
            ExitCode::from(2)
        );
        let html = fs::read_to_string(new.0.join("index.html"))?;
        for item in [
            "3 differences",
            "Missing observation",
            "New observation",
            "a-mask.png",
            "b-previous.png",
            "(239,179)",
            "&lt;old&gt;",
            "printed &amp; changed",
        ] {
            assert!(html.contains(item), "missing {item}");
        }
        assert!(create(&old.0).is_err(), "replaced existing folder");
        assert_eq!(read_png(&new.0.join("a.png"))?, rgb);
        let output = new.0.join("saved");
        assert_eq!(compare_saved(&old.0, &new.0, &output)?, ExitCode::from(2));
        assert_eq!(baseline(&output)?, rows);
        assert_eq!(
            compare_saved(&output, &new.0, &new.0.join("match"))?,
            ExitCode::SUCCESS
        );
        Ok(())
    }

    #[test]
    fn baseline_checks_images_even_for_unchanged_records() -> Result<(), Box<dyn std::error::Error>>
    {
        let old = Folder::new()?;
        let pixels = vec![0; WIDTH * HEIGHT * 3];
        let digest = Screen::exported_digest(&pixels, true)?;
        let rows = BTreeMap::from([(
            "startup".into(),
            format!("First LCD flush · RGB8 SHA-256 {digest}"),
        )]);
        assert_eq!(survey(&old.0, &rows, "test", None)?, ExitCode::SUCCESS);
        let html = fs::read_to_string(old.0.join("index.html"))?;
        assert!(
            html.contains("Baseline") && !html.contains("checkbox"),
            "unpaired report showed comparison controls"
        );
        assert!(baseline(&old.0).is_err(), "missing PNG accepted");
        let path = old.0.join("startup.png");
        save(&path, &super::super::encode_rgb(&pixels)?)?;
        assert_eq!(baseline(&old.0)?, rows);
        let mut truncated = fs::read(&path)?;
        truncated.truncate(truncated.len().saturating_sub(12));
        fs::write(&path, truncated)?;
        assert!(baseline(&old.0).is_err(), "missing PNG end chunk accepted");
        fs::write(path, super::super::encode_rgb(&vec![255; pixels.len()])?)?;
        assert!(baseline(&old.0).is_err(), "replaced PNG accepted");
        Ok(())
    }

    #[test]
    fn baseline_rejects_paths_and_duplicate_rows() -> Result<(), Box<dyn std::error::Error>> {
        for text in ["../capture\tdata", "a\tdata\na\tdata", "missing tab", ""] {
            let folder = Folder::new()?;
            save(
                &folder.0.join("observations.tsv"),
                format!("TH-D75 V1.03 survey v1\n{text}").as_bytes(),
            )?;
            assert!(baseline(&folder.0).is_err(), "accepted {text}");
        }
        Ok(())
    }
}
