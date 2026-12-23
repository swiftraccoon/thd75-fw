// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Hardware-independent V1.03 survey. Take one snapshot per enabled
//! title, then discard it immediately after returning from the dialog.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::Path,
    process::ExitCode,
};

use anyhow::{Context as _, Result, ensure};
use thd75_emu::{DspMode, Key, PanelKey, Radio, View};

use super::{Options, Output, Replay, encode, gallery, open, save};

pub(super) fn validate(o: &Options) -> Result<()> {
    ensure!(
        o.baseline.is_none() || o.survey.is_some(),
        "--baseline requires --survey"
    );
    if o.survey.is_some() || o.reference.is_some() || o.receivers.is_some() {
        ensure!(
            o.compare.is_none()
                && o.backups.is_none()
                && o.profile.is_none()
                && o.import.is_none()
                && o.export.is_none()
                && o.check_config.is_none()
                && o.copy_profile.is_none()
                && o.sd.is_none()
                && o.output == Output::Frames
                && o.bmp.is_none()
                && o.png.is_none(),
            "use a temporary guest without transfers, profiles or paired comparisons"
        );
    }
    if o.receivers.is_some() {
        ensure!(
            o.reference.is_none()
                && o.survey.is_none()
                && o.actions.is_empty()
                && o.diff_dir.is_none()
                && o.boot_input.is_none()
                && !o.stats
                && o.dsp != DspMode::Timeout,
            "--receivers controls the startup inputs, reports and actions"
        );
    }
    if o.survey.is_some() {
        ensure!(
            o.reference.is_none()
                && o.actions.is_empty()
                && !o.clock
                && !o.stats
                && o.dsp == DspMode::Reply
                && o.boot_input.is_none()
                && o.diff_dir.is_none(),
            "--survey controls the startup inputs, timing, reports and actions"
        );
    }
    Ok(())
}

struct Survey<'a> {
    root: &'a Path,
    rows: BTreeMap<String, String>,
    visited: BTreeSet<String>,
    entered: usize,
}

impl Survey<'_> {
    fn observe(&mut self, radio: &Radio, key: &str, description: &str) -> Result<()> {
        let screen = radio.screen()?;
        let t = radio.telemetry();
        let state = radio.guest_state()?;
        let detail = format!(
            "{description} | {:?} | {} | ticks {} | DSP {}/{}/{} | UART {:?} | task {} event {} | programs {} | power {:?} | meters {:?}",
            screen.state,
            radio.frame_digest()?,
            t.ticks,
            t.dsp_sent,
            t.dsp_replies,
            t.dsp_timeouts,
            t.uart_transfers,
            state.task,
            state.event,
            state.transactions,
            radio.power_samples()?,
            radio.meter_samples()?
        );
        save(&self.root.join(format!("{key}.png")), &encode(&screen)?)?;
        ensure!(
            self.rows.insert(key.to_owned(), detail).is_none(),
            "duplicate observation {key}"
        );
        Ok(())
    }

    fn title(&mut self, radio: &mut Radio, code: &str, input: u8) -> Result<()> {
        let screen = radio.screen()?;
        ensure!(
            screen.state == View::Item && screen.code.as_deref() == Some(code),
            "wrong selection for {code}"
        );
        ensure!(
            self.visited.insert(code.to_owned()),
            "duplicate menu {code}"
        );
        let gate = screen.enter_hint().unwrap_or("Enter enabled");
        self.observe(
            radio,
            &format!("menu-{code}"),
            &format!("Input {input} · {gate}"),
        )?;
        if screen.can_enter {
            let point = radio.snapshot()?;
            radio
                .press(Key::Enter)
                .with_context(|| format!("opening {code}"))?;
            let dialog = radio.screen()?;
            ensure!(
                matches!(dialog.state, View::Editor | View::Panel)
                    && dialog.code.as_deref() == Some(code),
                "no dialog at {code}"
            );
            self.observe(
                radio,
                &format!("open-{code}"),
                &format!("Input {input} · Enter"),
            )?;
            radio.rewind(&point)?;
            self.entered += 1;
        }
        Ok(())
    }

    // Scroll in the same order as a user turning the encoder. Derive the
    // expected groups from the catalog and verify every visible entry and
    // wrap against navigation reported by the guest.
    fn walk(&mut self, radio: &mut Radio) -> Result<()> {
        use Key::{Down, Enter, Left, Menu, Right};
        let initial = radio.storage_digests();
        let home = radio.frame_digest()?;
        let entries = radio.menu_catalog()?;
        radio.press(Menu)?;
        for icon in '1'..='9' {
            self.observe(radio, &format!("grid-{icon}"), "Selected category")?;
            let groups: BTreeSet<_> = entries
                .iter()
                .filter(|item| item.code.starts_with(icon))
                .filter_map(|item| item.code.get(..2))
                .collect();
            for (row, group) in groups.iter().enumerate() {
                radio.press(if row == 0 { Enter } else { Down })?;
                let parent = radio.screen()?;
                let label = format!("{group}-");
                ensure!(
                    parent.state == View::Group && parent.code.as_deref() == Some(&label),
                    "expected group {group}"
                );
                self.observe(radio, &format!("group-{group}"), "Selected group")?;
                let mut menus = entries
                    .iter()
                    .filter(|item| item.visible && item.code.starts_with(group))
                    .peekable();
                let Some(first) = menus.peek().map(|item| &item.code) else {
                    ensure!(!parent.can_enter, "unexpectedly open group {group}");
                    continue;
                };
                radio.press(Enter)?;
                for entry in menus {
                    self.title(radio, &entry.code, 0)?;
                    radio.press(Down)?;
                }
                ensure!(
                    radio.screen()?.code.as_ref() == Some(first),
                    "no wrap in {group}"
                );
                radio.press(Left)?;
                ensure!(
                    radio.screen()?.rgb == parent.rgb,
                    "group {group} changed on return"
                );
            }
            radio.press(Left)?;
            radio.press(Right)?;
            eprintln!("Icon {icon} complete. {} unique menus.", self.visited.len());
        }
        radio.press(Menu)?;
        ensure!(
            radio.frame_digest()? == home,
            "Home changed after menu walk"
        );
        ensure!(
            radio.storage_digests() == initial,
            "menu walk changed persistent storage"
        );
        Ok(())
    }

    fn remaining(&mut self, radio: &mut Radio, input: u8) -> Result<()> {
        for item in radio.menu_catalog()? {
            if item.visible && !self.visited.contains(&item.code) {
                radio.select_menu(&item.code)?;
                self.title(radio, &item.code, input)?;
                radio.press(Key::Menu)?;
            }
        }
        Ok(())
    }

    fn operating(&mut self, radio: &mut Radio, input: u8, target: u32) -> Result<()> {
        let start = radio.snapshot()?;
        let direct = radio.try_tune(target)?;
        self.home(radio, input, "direct")?;
        if !direct {
            radio.rewind(&start)?;
            for key in [
                PanelKey::Function,
                PanelKey::Hash,
                PanelKey::Up,
                PanelKey::Enter,
            ] {
                radio.tap(key)?;
            }
            radio.tune(target)?;
            self.home(radio, input, "step")?;
        }
        radio.set_clock_running(true);
        radio.advance(200)?;
        self.home(radio, input, "clock")?;
        radio.rewind(&start)
    }

    fn home(&mut self, radio: &Radio, input: u8, phase: &str) -> Result<()> {
        let [a, b] = radio.receiver_frequencies()?;
        let codes = radio
            .menu_catalog()?
            .into_iter()
            .filter(|e| e.visible)
            .map(|e| e.code)
            .collect::<Vec<_>>();
        let mut description = format!(
            "A {a} Hz · B {b} Hz · {} · {} titles",
            radio.rtc_time()?,
            codes.len()
        );
        if phase == "start" {
            let extras = codes
                .iter()
                .filter(|code| {
                    matches!(
                        code.as_str(),
                        "105" | "136" | "946" | "596" | "597" | "598" | "599"
                    )
                })
                .cloned()
                .collect::<Vec<_>>();
            if !extras.is_empty() {
                write!(description, " · {}", extras.join(", "))?;
            }
        }
        self.observe(radio, &format!("home-{input:02}-{phase}"), &description)
    }

    fn prerequisites(&mut self, radio: &mut Radio) -> Result<()> {
        for (code, name) in [("102", "Single-band B"), ("134", "Stored Pri channel")] {
            let fresh = radio.snapshot()?;
            if code == "102" {
                for key in [PanelKey::Ab, PanelKey::Function, PanelKey::Ab] {
                    radio.tap(key)?;
                }
            } else {
                radio.store_priority()?;
            }
            radio.select_menu(code)?;
            ensure!(
                radio.screen()?.can_enter,
                "menu {code} still unavailable with {name}"
            );
            self.observe(radio, &format!("ready-{code}"), name)?;
            radio.press(Key::Enter)?;
            let dialog = radio.screen()?;
            ensure!(
                dialog.state == View::Editor && dialog.code.as_deref() == Some(code),
                "expected editor {code} after {name}"
            );
            self.observe(radio, &format!("open-{code}"), name)?;
            self.entered += 1;
            radio.rewind(&fresh)?;
        }
        Ok(())
    }

    fn alternate_theme(&mut self, radio: &mut Radio) -> Result<()> {
        let start = radio.snapshot()?;
        radio.select_menu("906")?;
        for key in [Key::Enter, Key::Down, Key::Enter, Key::Menu] {
            radio.press(key)?;
        }
        ensure!(
            radio.screen()?.state == View::Home,
            "expected Home after changing theme"
        );
        self.observe(radio, "theme-home", "Second choice in menu 906")?;
        radio.press(Key::Menu)?;
        let first = radio.frame_digest()?;
        // Reopening the grid after 906 selects the ninth category.
        for icon in "912345678".chars() {
            ensure!(
                radio.screen()?.state == View::Grid,
                "expected the alternate grid"
            );
            self.observe(
                radio,
                &format!("theme-grid-{icon}"),
                "Second choice in menu 906",
            )?;
            radio.press(Key::Right)?;
        }
        ensure!(
            radio.frame_digest()? == first,
            "alternate grid did not wrap"
        );
        radio.rewind(&start)
    }

    fn exercise(&mut self, radio: &mut Radio, name: &str, text: &str) -> Result<()> {
        let replay = Replay::desktop(text)?;
        radio.set_clock_running(true);
        let mut slot = None;
        for (index, step) in replay.steps().iter().enumerate() {
            step.play(radio, &mut slot)?;
            self.observe(radio, &format!("{name}-{index:02}"), step.command())?;
        }
        let (nor, card) = radio.storage_digests();
        self.observe(
            radio,
            &format!("{name}-storage"),
            &format!("Settings {nor} · SD {card}"),
        )
    }
}

pub(super) fn run(source: &Path, options: &Options, root: &Path) -> Result<ExitCode> {
    let baseline = options
        .baseline
        .as_deref()
        .map(gallery::baseline)
        .transpose()?;
    gallery::create(root)?;
    let mut survey = Survey {
        root,
        rows: BTreeMap::new(),
        visited: BTreeSet::new(),
        entered: 0,
    };
    let mut build = None;
    for input in 0..=15 {
        let mut radio =
            open(source, options, input).with_context(|| format!("starting input {input}"))?;
        super::same_build(&mut build, &radio)?;
        survey.home(&radio, input, "start")?;
        survey.operating(&mut radio, input, 145_440)?;
        if input == 0 {
            let (rgb, hash) = radio.startup_frame()?;
            save(&root.join("startup.png"), &super::encode_rgb(&rgb)?)?;
            let _old = survey.rows.insert(
                "startup".into(),
                format!("First LCD flush · RGB8 SHA-256 {hash}"),
            );
            survey.observe(
                &radio,
                "firmware",
                &format!("Image SHA-256 {}", radio.image_identity()),
            )?;
            let report = radio.dsp_report()?.replace(['\t', '\n', '\r'], " ");
            survey.observe(&radio, "dsp", &report)?;
            survey.walk(&mut radio)?;
            survey.prerequisites(&mut radio)?;
            survey.alternate_theme(&mut radio)?;
            radio.set_fm_mode(true)?;
            radio.power_cycle()?;
            ensure!(radio.fm_mode()?, "FM Radio Mode was lost at shutdown");
        }
        survey.remaining(&mut radio, input)?;
        eprintln!("Checked startup input {input}.");
    }
    ensure!(
        survey.visited.len() == 221,
        "visited {} of 221 titles",
        survey.visited.len()
    );
    for (name, script) in [
        ("power", include_str!("../../scenarios/first-steps.txt")),
        ("devices", include_str!("../../scenarios/hardware.txt")),
        ("signals", include_str!("../../scenarios/route.txt")),
        ("packets", include_str!("../../scenarios/aprs.txt")),
        (
            "stations",
            include_str!("../../scenarios/aprs-stations.txt"),
        ),
        (
            "messages",
            include_str!("../../scenarios/aprs-messages.txt"),
        ),
        ("dv", include_str!("../../scenarios/dstar.txt")),
    ] {
        let mut radio = open(source, options, 0)?;
        super::same_build(&mut build, &radio)?;
        survey
            .exercise(&mut radio, name, script)
            .with_context(|| format!("checking {name}"))?;
    }
    let summary = format!(
        "{} titles · {} opened · {} unavailable · 16 startup inputs · power-cycle checks passed",
        survey.visited.len(),
        survey.entered,
        survey.visited.len() - survey.entered
    );
    println!("{summary}");
    gallery::survey(
        root,
        &survey.rows,
        &summary,
        options.baseline.as_deref().zip(baseline.as_ref()),
    )
}
