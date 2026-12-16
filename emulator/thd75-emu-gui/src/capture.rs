// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Optional export of the guest's BMP screenshots and Config Data backups.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use eframe::egui::{self, Context, Event, Pos2, Rect};
use thd75_emu::{HEIGHT, WIDTH};

use crate::{App, Command, panel};

pub(super) fn directory(path: &Path, check: bool) -> Result<PathBuf> {
    let dir = path
        .canonicalize()
        .with_context(|| format!("open {}", path.display()))?;
    ensure!(dir.is_dir(), "supply an existing directory for captures");
    if check {
        let roots = [std::env::temp_dir(), PathBuf::from("/tmp")];
        let temporary = roots
            .iter()
            .filter_map(|p| p.canonicalize().ok())
            .any(|root| dir != root && dir.starts_with(root));
        ensure!(
            temporary && dir.read_dir()?.next().is_none(),
            "--check requires an empty temporary subdirectory for captures"
        );
    }
    Ok(dir)
}

/// Claim the next filename atomically. A file error leaves the radio running.
pub(super) fn save(dir: &Path, bytes: &[u8]) -> Result<PathBuf> {
    ensure!(
        bytes.starts_with(b"BM") && bytes.len() == 54 + WIDTH * HEIGHT * 3,
        "unexpected firmware BMP"
    );
    save_numbered(dir, bytes, "bmp")
}

pub(super) fn save_config(dir: &Path, bytes: &[u8]) -> Result<PathBuf> {
    ensure!(
        bytes.len() == thd75_emu::Radio::CONFIG_SIZE,
        "unexpected configuration size"
    );
    save_numbered(dir, bytes, "d75")
}

pub(super) fn save_numbered(dir: &Path, bytes: &[u8], extension: &str) -> Result<PathBuf> {
    for id in 1..=9999 {
        let path = dir.join(format!("thd75-{id:04}.{extension}"));
        let mut options = File::options();
        let _ = options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = options.mode(0o600);
        }
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err).with_context(|| format!("create {}", path.display())),
        };
        if let Err(err) = file.write_all(bytes) {
            drop(file);
            drop(std::fs::remove_file(&path));
            return Err(err).with_context(|| format!("write {}", path.display()));
        }
        return Ok(path);
    }
    bail!("all capture names in {} are in use", dir.display())
}

/// Simulate two explicit clicks only when the headless caller opted in.
pub(super) fn check(app: &mut App, ctx: &Context) -> Result<()> {
    let bounds = Rect::from_min_size(Pos2::ZERO, panel::DEFAULT_SIZE);
    let pos = panel::capture_button(bounds).center();
    for expected in [Command::Assign, Command::Save] {
        let mut action = None;
        for click in [None, Some(true), Some(false)] {
            let mut input = egui::RawInput {
                screen_rect: Some(bounds),
                ..Default::default()
            };
            input.events.push(Event::PointerMoved(pos));
            if let Some(pressed) = click {
                input.events.push(Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            ctx.run_ui(input, |ui| action = panel::draw(app, ui).or(action))
                .drop_without_applying_deltas();
        }
        ensure!(action == Some(expected), "expected {expected:?} button");
        app.dispatch(ctx, expected)?;
        ensure!(app.working(), "ignored {expected:?} button");
        app.accept(
            ctx,
            app.worker.replies.recv_timeout(Duration::from_secs(90))??,
        )?;
        ensure!(app.keys.assigned, "Mic PF1 assignment missing");
        if expected == Command::Assign {
            ensure!(app.export.is_none(), "unexpected output during assignment");
            let dir = app
                .source
                .capture
                .as_ref()
                .context("missing capture directory")?;
            ensure!(
                dir.read_dir()?.next().is_none(),
                "check directory must remain empty until Save BMP"
            );
        }
    }
    let file = app.export.take().context("no output after Save BMP")??;
    let bmp = std::fs::read(&file)?;
    ensure!(
        bmp.len() == 54 + WIDTH * HEIGHT * 3 && bmp.starts_with(b"BM"),
        "invalid BMP"
    );
    let frame = app.screen.as_ref().context("missing guest display")?;
    let pixels = bmp.get(54..).context("missing guest BMP header")?;
    let (rows, _) = pixels.as_chunks::<{ WIDTH * 3 }>();
    let (lcd, _) = frame.rgb.as_chunks::<{ WIDTH * 3 }>();
    for (row, pixels) in rows.iter().zip(lcd.iter().rev()) {
        for (bgr, rgb) in row.as_chunks::<3>().0.iter().zip(pixels.as_chunks::<3>().0) {
            ensure!(
                *bgr == [rgb[2] & 0xf8, rgb[1] & 0xfc, rgb[0] & 0xf8],
                "BMP pixel mismatch"
            );
        }
    }
    println!("Verified guest BMP at {}", file.display());
    Ok(())
}
