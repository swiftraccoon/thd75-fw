// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Replay one script on independent stock and patched guests. Compare the
//! startup frame and every accepted action, even after a visual difference.

use std::{path::Path, process::ExitCode};

use anyhow::{Context, Result};
use thd75_emu::{Radio, Screen};

use super::{Action, Candidate, Options, Session, dsp, gallery};

fn location(screen: &Screen) -> String {
    format!(
        "{} {} enter={}",
        super::view_name(screen.state),
        screen.code.as_deref().unwrap_or("-"),
        u8::from(screen.can_enter)
    )
}

fn inspect(
    index: usize,
    probe: bool,
    stock: &Radio,
    patched: &Radio,
    report: &mut Option<gallery::Report<'_>>,
) -> Result<bool> {
    let (a, b) = (stock.screen()?, patched.screen()?);
    let delta = stock.compare(&a, patched, &b)?;
    let mut changes = delta.changes;
    let reports = if probe {
        // One probe per side. Keep the full traces on stderr even if
        // the LCDs agree and the only change is in a DSP descriptor.
        let left = stock
            .dsp_report()
            .with_context(|| format!("stock failed at step {index} (dsp-info)"))?;
        eprintln!("Stock\n{left}");
        let right = patched
            .dsp_report()
            .with_context(|| format!("patched failed at step {index} (dsp-info)"))?;
        eprintln!("Edited\n{right}");
        if left == right {
            None
        } else {
            changes.push("DSP startup report".into());
            Some((left, right))
        }
    } else {
        None
    };
    if let Some(report) = report {
        report.pair(index, &location(&a), &a, &b, &changes, reports.as_ref())?;
    }
    if changes.is_empty() {
        println!("{index:04}  {}  same", location(&a));
    } else {
        println!("{index:04}  {}  {}", location(&a), changes.join(", "));
    }
    Ok(!changes.is_empty())
}

pub(super) fn run(source: &Path, edits: &Candidate, options: &Options) -> Result<ExitCode> {
    let open = |candidate: Option<&Candidate>| -> Result<Radio> {
        let mut radio = match candidate {
            Some(Candidate::Project(project)) => project.open(
                source,
                options.boot.as_deref(),
                options.dsp,
                None,
                options.boot_input.unwrap_or(0),
            )?,
            Some(Candidate::Catalog(patch)) => patch.open(
                source,
                options.boot.as_deref(),
                options.dsp,
                None,
                options.boot_input.unwrap_or(0),
            )?,
            _ => Radio::open_with_input(
                source,
                options.boot.as_deref(),
                if let Some(Candidate::Directory(path)) = candidate {
                    Some(path.as_path())
                } else {
                    None
                },
                options.dsp,
                None,
                options.boot_input.unwrap_or(0),
            )?,
        };
        radio.set_clock_running(options.clock);
        Ok(radio)
    };
    let mut stock = open(None).context("starting stock firmware")?;
    let mut patched = open(Some(edits)).context("starting patched firmware")?;
    let mut report = options
        .diff_dir
        .as_deref()
        .map(|dir| {
            gallery::create(dir)?;
            Ok::<_, anyhow::Error>(gallery::Report::new(dir))
        })
        .transpose()?;
    let mut stock_session = Session::new(source, options);
    let mut edited_session = Session::new(source, options);
    let mut count = usize::from(inspect(0, false, &stock, &patched, &mut report)?);
    for (index, action) in options.actions.iter().enumerate() {
        let step = index + 1;
        let probe = matches!(action, Action::Dsp(dsp::Action::Info));
        if !probe {
            for (name, radio, session) in [
                ("stock", &mut stock, &mut stock_session),
                ("patched", &mut patched, &mut edited_session),
            ] {
                action
                    .clone()
                    .apply(radio, session)
                    .with_context(|| format!("{name} failed at step {step} ({action:?})"))?;
            }
        }
        count += usize::from(inspect(step, probe, &stock, &patched, &mut report)?);
    }
    if let Some(report) = report {
        report.finish(
            "Firmware comparison",
            &format!("{} paired frames", options.actions.len() + 1),
        )?;
    }
    println!("{count} of {} frames differ", options.actions.len() + 1);
    if options.stats {
        eprintln!(
            "stock {:?}  RTC {}\npatched {:?}  RTC {}",
            stock.telemetry(),
            stock.rtc_time()?,
            patched.telemetry(),
            patched.rtc_time()?
        );
    }
    Ok(if count == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}
