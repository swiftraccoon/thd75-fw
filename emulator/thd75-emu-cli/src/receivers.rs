// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! A local script can address a single guest or broadcast to the entire
//! bench. Each guest has its own CPU, storage, timer and snapshot slot.

use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use thd75_emu::AprsReport;

use super::{Action, Options, Replay, Session, channels, dsp, lab, open, report, session};

struct Receiver {
    name: String,
    input: u8,
}

struct Event {
    line: usize,
    target: Option<usize>,
    action: Action,
}

impl Event {
    // Each diagnostic can span several lines on stderr. Keep its heading
    // on that stream so redirecting the frame digests preserves attribution.
    const fn diagnostic(&self) -> bool {
        matches!(
            self.action,
            Action::Inspect
                | Action::Channels(channels::Action::List)
                | Action::Lab(lab::Action::Read | lab::Action::History)
                | Action::Dsp(dsp::Action::Probe(_) | dsp::Action::Receive(..))
        )
    }
}

#[derive(Default)]
struct Bench {
    receivers: Vec<Receiver>,
    events: Vec<Event>,
}

impl Bench {
    fn declare(&mut self, value: &str) -> Result<()> {
        ensure!(
            self.events.is_empty(),
            "declare all receivers before the first action"
        );
        ensure!(self.receivers.len() < 8, "at most eight receivers");
        let (name, input) = value
            .split_once(' ')
            .context("expected receiver NAME INPUT")?;
        ensure!(
            (1..=24).contains(&name.len())
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "use a short receiver name with letters, numbers or hyphens"
        );
        ensure!(
            !self.receivers.iter().any(|rx| rx.name == name),
            "duplicate receiver {name}"
        );
        let input = input.trim().parse::<u8>()?;
        ensure!(input <= 15, "expected input 0–15");
        self.receivers.push(Receiver {
            name: name.to_owned(),
            input,
        });
        Ok(())
    }

    fn add(&mut self, line: usize, text: &str) -> Result<()> {
        if let Some(value) = text.strip_prefix("receiver ") {
            return self.declare(value);
        }
        let (target, command) = text
            .split_once('>')
            .context("expected NAME> action or *> action")?;
        let target = match target.trim_end() {
            "*" => None,
            name => Some(
                self.receivers
                    .iter()
                    .position(|rx| rx.name == name)
                    .context("unknown receiver")?,
            ),
        };
        let command = command.trim_start();
        let action = Action::local(if session::preserves_spaces(command) {
            command
        } else {
            command.trim_end()
        })?;
        ensure!(
            !matches!(action, Action::Refresh | Action::PreparePf1),
            "unsupported bench action"
        );
        self.events.push(Event {
            line,
            target,
            action,
        });
        Ok(())
    }

    fn parse(text: &str) -> Result<Self> {
        let mut bench = Self::default();
        for (index, source) in text.lines().enumerate() {
            let text = source.trim_start();
            if text.is_empty() || text.starts_with("//") {
                continue;
            }
            bench
                .add(index + 1, text)
                .with_context(|| format!("line {}", index + 1))?;
        }
        ensure!(
            bench.receivers.len() >= 2 && !bench.events.is_empty(),
            "expected at least two receivers and one action"
        );
        Ok(bench)
    }
}

pub(super) fn run(path: &Path, source: &Path, options: &Options) -> Result<()> {
    let bench = Bench::parse(&Replay::read_text(path)?)?;
    for event in &bench.events {
        event
            .action
            .validate_dsp(options.dsp)
            .with_context(|| format!("line {}", event.line))?;
    }
    let mut guests = Vec::new();
    let mut build = None;
    for rx in bench.receivers {
        let mut radio =
            open(source, options, rx.input).with_context(|| format!("opening {}", rx.name))?;
        super::same_build(&mut build, &radio).with_context(|| format!("opening {}", rx.name))?;
        radio.set_clock_running(options.clock);
        guests.push((rx.name, radio, Session::new(source, options)));
    }
    for event in bench.events {
        let line = event.line;
        // Check the whole group before delivering to anyone. Apply each
        // action separately so a later guest error also names its receiver.
        if let (None, Action::Lab(action)) = (event.target, &event.action) {
            for (name, radio, _) in &guests {
                match action {
                    lab::Action::Aprs(_) => AprsReport::check_receiver(radio),
                    lab::Action::Dstar(packet) => packet.check_receiver(radio),
                    _ => break,
                }
                .with_context(|| format!("line {line} on {name}"))?;
            }
        }
        for (n, (name, radio, session)) in guests.iter_mut().enumerate() {
            if event.target.is_none_or(|i| i == n) {
                if event.diagnostic() {
                    eprintln!("[{line:04} {name}]");
                }
                event
                    .action
                    .clone()
                    .apply(radio, session)
                    .with_context(|| format!("line {line} on {name}"))?;
                print!("{line:04} {name}  ");
                report(radio).with_context(|| format!("line {line} on {name}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_headings_cover_each_stderr_action() -> Result<(), Box<dyn std::error::Error>> {
        for action in [
            "inspect",
            "memories",
            "lab",
            "aprs-history",
            "dsp-info",
            "dsp-handshake",
            "dsp-stream",
            "dsp-receive",
            "dsp-continuous",
            "dsp-run:off=60,off-hit=30,on=58,hit=32",
            "tone-hz:144000000:128:885",
            "dcs:144000000:128:023",
            "wait:2",
        ] {
            let bench = Bench::parse(&format!("receiver A 0\nreceiver B 15\n*> {action}"))?;
            let [event] = bench.events.as_slice() else {
                return Err("missing diagnostic event".into());
            };
            assert_eq!(event.diagnostic(), action != "wait:2", "{action}");
        }
        Ok(())
    }

    #[test]
    fn validate_before_launch() -> Result<(), Box<dyn std::error::Error>> {
        let bench = Bench::parse(include_str!("../../scenarios/receivers.txt"))?;
        assert_eq!(bench.receivers.len(), 2);
        for line in [
            "A> audio:144000000:120:local",
            "B> prepare-pf1",
            "C> wait:2",
            "receiver A 3",
            "receiver C 16",
            "*> --profile local",
            "*> menu\nreceiver C 0",
        ] {
            assert!(
                Bench::parse(&format!("receiver A 0\nreceiver B 9\n{line}")).is_err(),
                "accepted {line}"
            );
        }
        Ok(())
    }
}
