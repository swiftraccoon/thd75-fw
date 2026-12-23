// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Script changes to the carrier and serial input on one disposable
//! receiver. Phase boundaries preserve both filter history and DMA banks.

mod wave;
pub(super) use wave::live;

use anyhow::{Context as _, Result, ensure};
use std::{
    fmt::Write as _,
    io::{Write as _, stderr},
};
use thd75_emu::{
    Radio,
    dsp::{Block, BlockDigest},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Phase {
    carrier: bool,
    impulse: bool,
    count: u32,
}

impl Phase {
    const fn name(self) -> &'static str {
        match (self.carrier, self.impulse) {
            (true, false) => "on",
            (false, false) => "off",
            (true, true) => "hit",
            (false, true) => "off-hit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan(Vec<Phase>);

impl Plan {
    pub(super) fn parse(text: &str) -> Result<Self> {
        // The paired guest starts at +90 with 105 services already
        // recorded by the firmware's 32-bit counter.
        let mut remaining = u32::MAX - 105;
        let mut phases = Vec::new();
        for phase in text.split(',') {
            let (action, count) = phase
                .split_once('=')
                .context("expected a phase such as hit=32")?;
            let (carrier, impulse) = match action {
                "on" => (true, false),
                "off" => (false, false),
                "hit" => (true, true),
                "off-hit" => (false, true),
                _ => anyhow::bail!("expected on, off, hit or off-hit"),
            };
            ensure!(
                !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()),
                "expected a decimal block count"
            );
            let count = count.parse::<u32>().context("block count out of range")?;
            ensure!(count > 0, "each DSP phase needs at least one block");
            remaining = remaining
                .checked_sub(count)
                .context("plan exceeds the DSP service counter")?;
            phases.push(Phase {
                carrier,
                impulse,
                count,
            });
        }
        Ok(Self(phases))
    }

    pub(super) fn trace(&self, radio: &Radio, heading: &str) -> Result<String> {
        let mut report = String::new();
        self.run(radio, heading, Some(&mut report), |_| Ok(()))?;
        Ok(report)
    }

    pub(super) fn print(&self, radio: &Radio) -> Result<()> {
        self.run(radio, "", None, |_| Ok(()))
    }

    fn run(
        &self,
        radio: &Radio,
        heading: &str,
        mut report: Option<&mut String>,
        mut emit: impl FnMut(&Block) -> Result<()>,
    ) -> Result<()> {
        let mut receiver = radio.dsp_receiver()?;
        let mut full = Transmit::default();
        let mut prior = None;
        let title = "DSP run from +90, synthetic 144 MHz carrier";
        writeln!(stderr(), "{heading}{title}")?;
        if let Some(text) = &mut report {
            text.push_str(title);
        }
        // Only the comparison report retains one bounded row per
        // requested phase. Standalone runs stream the same rows.
        let count = self.0.len();
        for (index, &phase) in self.0.iter().enumerate() {
            let row = summary(phase, &mut prior, |impulse| {
                let block = receiver.step(phase.carrier, impulse)?;
                emit(&block)?;
                if count > 1 {
                    full.update(&block.output);
                }
                Ok(block)
            })?;
            if let Some(text) = &mut report {
                write!(text, "\n{row}")?;
            }
            if count <= 9 || index < 4 || index >= count - 4 {
                writeln!(stderr(), "{row}")?;
            } else if index == 4 {
                writeln!(stderr(), "… {} phases omitted …", count - 8)?;
            }
        }
        if count > 1 {
            let blocks = full.blocks;
            let total = format!("All {blocks} blocks  {}", full.finish());
            writeln!(stderr(), "{total}")?;
            if let Some(text) = report {
                write!(text, "\n{total}")?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Transmit {
    blocks: u64,
    nonzero: u64,
    digest: BlockDigest,
}

impl Transmit {
    fn update(&mut self, output: &[u32; 96]) {
        self.blocks += 1;
        self.nonzero += output.iter().filter(|&&word| word != 0).count() as u64;
        self.digest.update_tx(output);
    }

    fn finish(self) -> String {
        format!(
            "TX {} nonzero of {} words  SHA-256 {}",
            self.nonzero,
            self.blocks * 96,
            self.digest.finish()
        )
    }
}

const fn state(open: bool) -> &'static str {
    if open { "open" } else { "closed" }
}

fn summary(
    phase: Phase,
    prior: &mut Option<(bool, bool)>,
    mut step: impl FnMut(bool) -> Result<Block>,
) -> Result<String> {
    const SHOWN: u32 = 8;
    let mut block = step(phase.impulse)?;
    let start = (block.number, block.tick);
    // The first sample of a phase can itself close or reopen the gate.
    // Carry the previous state across the boundary to timestamp that edge.
    let initial = prior.unwrap_or((block.gate, block.squelch));
    let mut previous = initial;
    let mut changes = String::new();
    let mut events = BlockDigest::default();
    let mut event_count = 0;
    let mut tx = Transmit::default();
    for index in 0..phase.count {
        if index != 0 {
            block = step(false)?;
        }
        tx.update(&block.output);
        // A patch can change command or gate state on every block. Keep
        // the comparison sensitive to all transitions without storing them.
        let current = (block.gate, block.squelch);
        if block.command.is_none() && previous == current {
            continue;
        }
        events.update_status(&block);
        event_count += 1;
        if event_count > SHOWN {
            previous = current;
            continue;
        }
        let number = block.number;
        if let Some(command) = block.command {
            write!(changes, "  command {command} at +{number}")?;
        }
        if previous.0 != block.gate {
            write!(changes, "  gate {} at +{number}", state(block.gate))?;
        }
        if previous.1 != block.squelch {
            write!(changes, "  squelch {} at +{number}", state(block.squelch))?;
        }
        previous = current;
    }
    if event_count > SHOWN {
        write!(
            changes,
            "  … {} more event blocks  event SHA-256 {}",
            event_count - SHOWN,
            events.finish()
        )?;
    }
    *prior = Some(previous);
    Ok(format!(
        "{}={}  +{}..+{}  ticks {}..{}  gate {}  squelch {}{changes}  {}",
        phase.name(),
        phase.count,
        start.0,
        block.number,
        start.1,
        block.tick,
        state(initial.0),
        state(initial.1),
        tx.finish()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Replay;

    #[test]
    fn omitted_events_still_affect_long_run_comparisons() -> Result<(), Box<dyn std::error::Error>>
    {
        let phase = Phase {
            carrier: true,
            impulse: false,
            count: 1500,
        };
        let run = |last| {
            let mut number = 0;
            summary(phase, &mut None, |_| {
                number += 1;
                Ok(Block {
                    number,
                    tick: number / 20,
                    gate: true,
                    squelch: true,
                    command: Some(if number == phase.count { last } else { 0 }),
                    output: [0; 96],
                })
            })
        };
        let report = run(0)?;
        assert_eq!(report.matches("command ").count(), 8);
        assert!(report.contains("1492 more event blocks"), "{report}");
        assert_ne!(report, run(1)?);
        Ok(())
    }

    #[test]
    fn phase_boundary_preserves_gate_and_squelch_transitions()
    -> Result<(), Box<dyn std::error::Error>> {
        let phase = Phase {
            carrier: false,
            impulse: false,
            count: 1,
        };
        let block = Block {
            number: 170,
            tick: 114,
            gate: false,
            squelch: true,
            command: Some(30),
            output: [0; 96],
        };
        let mut prior = Some((true, true));
        let line = summary(phase, &mut prior, |_| Ok(block.clone()))?;
        assert!(
            line.contains("command 30 at +170  gate closed at +170"),
            "{line}"
        );
        assert!(!line.contains("squelch closed"), "{line}");
        let next = Block {
            number: 180,
            command: None,
            squelch: false,
            ..block
        };
        let line = summary(phase, &mut prior, |_| Ok(next.clone()))?;
        assert!(line.contains("squelch closed at +180"), "{line}");
        assert!(!line.contains("gate closed at"), "{line}");
        Ok(())
    }

    #[test]
    fn phases_share_the_receiver_budget() -> Result<(), Box<dyn std::error::Error>> {
        let text = "off=60,off-hit=30,on=58,hit=32,on=820";
        let plan = Plan::parse(text)?;
        let inputs: Vec<_> = plan
            .0
            .iter()
            .map(|p| (p.carrier, p.impulse, p.count))
            .collect();
        assert_eq!(
            inputs,
            [
                (false, false, 60),
                (false, true, 30),
                (true, false, 58),
                (true, true, 32),
                (true, false, 820)
            ]
        );
        assert_eq!(plan.wave_size()?, 96_000);
        let replay = Replay::desktop(&format!("dsp-run:{text},on=1\ndsp-run:on=1001"))?;
        assert_eq!(replay.steps().len(), 2);
        Ok(())
    }

    #[test]
    fn reject_invalid_runs_before_starting_a_guest() -> Result<(), Box<dyn std::error::Error>> {
        for text in [
            "",
            "on",
            "off=",
            "=1",
            "stop=1",
            "hit=0",
            "on=-1",
            "off=+1",
            "on=1,",
            "on=1,,off=1",
            "on=1.5",
            "on=4294967190,off=1",
            "on=1,off=4294967295",
            "on=4294967296",
            "hit=1:local.wav",
        ] {
            let action = format!("dsp-run:{text}");
            let _error = crate::parse(std::iter::once(action.as_str().into()))
                .err()
                .with_context(|| format!("accepted {action}"))?;
            let _error = Replay::desktop(&action)
                .err()
                .with_context(|| format!("replayed {action}"))?;
        }
        Ok(())
    }
}
