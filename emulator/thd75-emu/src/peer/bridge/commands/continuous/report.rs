// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compare an uninterrupted loss/return cycle with the always-open
//! impulse control from the same +90 boundary.

use super::{Block, RETUNED_BLOCK, Receiver};
use anyhow::{Context as _, Result, ensure};
use std::fmt::Write as _;

const START: usize = RETUNED_BLOCK as usize + 1;
const FIRST: usize = 151;
const SECOND: usize = 239;

fn location(start: usize, position: Option<usize>) -> String {
    position.map_or_else(
        || "none".into(),
        |i| format!("+{} row {} column {}", start + i / 96, i % 96 / 4, i % 4),
    )
}

fn count(words: &[u32]) -> usize {
    words.iter().filter(|&&w| w != 0).count()
}

fn changes(blocks: &[Block], report: &mut String) -> Result<(usize, usize)> {
    let (mut gate, mut squelch) = (true, true);
    let mut transitions = Vec::new();
    for block in blocks {
        let number = block.number;
        if let Some(command) = block.command {
            ensure!(gate != block.gate, "gate command had no effect");
            gate = block.gate;
            let state = if gate { "opened" } else { "closed" };
            writeln!(
                report,
                "+{number} ARM command {command} acknowledged via IRQ 29, DSP mix gate {state}"
            )?;
            transitions.push(usize::try_from(number)?);
        }
        if squelch != block.squelch {
            squelch = block.squelch;
            let state = if squelch { "opened" } else { "closed" };
            writeln!(
                report,
                "+{number} DSP squelch {state} on the next ADC sample"
            )?;
        }
    }
    let &[close, open] = transitions.as_slice() else {
        anyhow::bail!("incomplete DSP gate cycle");
    };
    Ok((close, open))
}

impl Receiver {
    pub(in crate::peer::bridge) fn report(mut self) -> Result<String> {
        let reference = self.link.open_reference()?;
        // Start the loss at +91. The gate stays open for eight ADC
        // samples. Inject after six of them so a filter tail
        // is still in flight when the gate closes at +170.
        let mut blocks = Vec::new();
        for n in START..SECOND + 32 {
            blocks.push(self.step(n >= 181, matches!(n, FIRST | SECOND))?);
        }
        let mut report = String::from(
            "Continuous DSP receive on band A, one ARM and DSP from +90\n\
            Modeled 144 MHz carrier at level 128, removed at +91 and restored at +181\n\
            Two impulses at +151 and +239, row 7 column 0, word 0x20000000\n\
            Twenty blocks per ARM tick, two ADC samples per tick, unverified FIR load alignment\n",
        );
        let (close, open) = changes(&blocks, &mut report)?;
        let output = blocks.iter().flat_map(|b| b.output).collect::<Vec<_>>();
        let closed = output
            .get((close - START) * 96..(open - START) * 96)
            .context("missing closed interval")?;
        let (queued, later) = closed
            .split_at_checked(192)
            .context("short DSP gate closure")?;
        let recovery = output
            .get((SECOND - START) * 96..)
            .context("missing recovery")?;
        ensure!(recovery.len() == reference.len(), "wrong recovery length");
        let first = output
            .iter()
            .skip((FIRST - START) * 96)
            .zip(&reference)
            .position(|(a, b)| a != b);
        let different = recovery
            .iter()
            .zip(&reference)
            .filter(|(a, b)| a != b)
            .count();
        writeln!(
            report,
            "Closed mix gate  {} nonzero of {} TX words, last nonzero {}",
            count(closed),
            closed.len(),
            location(close, closed.iter().rposition(|&x| x != 0))
        )?;
        writeln!(
            report,
            "Already queued in both DMA banks  {} nonzero words, later refills  {}",
            count(queued),
            count(later)
        )?;
        writeln!(
            report,
            "First TX difference from 32 always-open blocks  {}",
            location(FIRST, first)
        )?;
        writeln!(
            report,
            "Recovered TX  {} nonzero of {} words, {} changed from the always-open impulse",
            count(recovery),
            recovery.len(),
            different
        )?;
        writeln!(
            report,
            "Continuous TX  {} nonzero of {} words  SHA-256 {}",
            count(&output),
            output.len(),
            Block::digest(&blocks)
        )?;
        let devices = &self.cpu.get_data().devices;
        write!(
            report,
            "ARM ticks 110 through {}, {} command acknowledgments and {} DSP messages since startup",
            devices.ticks, devices.peer.sent, devices.peer.replies
        )?;
        Ok(report)
    }
}
