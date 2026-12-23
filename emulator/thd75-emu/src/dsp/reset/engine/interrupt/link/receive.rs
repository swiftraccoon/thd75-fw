// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Start both runs at the same Home boundary. The Monitor command
//! consumes a zero-input block, so give the control run that block too.
//! Only the paired Monitor run returns the ARM status acknowledgments.

use super::super::middle::Impulse;
use super::super::stream::{BANKS, Stream, tagged_input};
use super::{ARM_MAILBOX, Link, word};
use anyhow::{Context as _, Result, ensure};

const LAST: u32 = 32;
const FIRST_IMPULSE: u32 = 91;
const BLOCKS: u32 = 32;
pub(super) const IMPULSE: u32 = 0x2000_0000;

pub(super) fn drained_bank<'a>(
    banks: &'a mut [[u32; 96]; 2],
    source: u32,
    drained: &[u32; 96],
) -> Result<&'a mut [u32; 96]> {
    let index = BANKS
        .iter()
        .position(|&a| a == source)
        .context("invalid DSP TX bank")?;
    let bank = banks.get_mut(index).context("missing DSP TX bank")?;
    ensure!(bank == drained, "stale DSP receive output");
    Ok(bank)
}

type Acknowledge<'a> = dyn FnMut(&[u8]) -> Result<u32> + 'a;

#[derive(Default)]
struct Channel {
    started: Option<u32>,
    first: Option<u32>,
    filtered: usize,
    mix: usize,
}

pub(super) fn nonzero(samples: &[u32]) -> usize {
    // These buffers store IEEE-754 samples. Both signs of zero are silent.
    samples.iter().filter(|&&s| s & 0x7fff_ffff != 0).count()
}

impl Link {
    pub(crate) fn receive_baseline(&self) -> Result<String> {
        let source = self.home_source()?;
        let mut idle = Self::new(self.cpu.clone(), self.post.clone(), self.startup.clone());
        let frame = idle.cpu.transfer_frame(&[0; 144])?;
        let _rx = idle.receive_frame(frame.rx_link, frame.source)?;
        let control = idle.receive_run(false, None)?;
        Ok(format!(
            "DSP receive with fresh settings, source {source}\n\
             Each run starts at Home with one zero block, then 31 tagged blocks\n\
             No key pressed\n{control}\n"
        ))
    }

    #[cfg(test)]
    pub(super) fn receive_monitor(&mut self) -> Result<String> {
        self.receive_run(true, None)
    }

    pub(crate) fn receive_paired(
        &mut self,
        mut irq: impl FnMut(&[u8]) -> Result<u32>,
    ) -> Result<String> {
        self.receive_run(true, Some(&mut irq))
    }

    fn receive_run(
        &mut self,
        monitor: bool,
        mut irq: Option<&mut Acknowledge<'_>>,
    ) -> Result<String> {
        let paired = irq.is_some();
        let mut channels = [Channel::default(), Channel::default()];
        let mut stream = Stream { output: Vec::new() };
        let mut banks = [self.cpu.bank::<96>(BANKS[0])?, self.cpu.bank(BANKS[1])?];
        for block in 2..=LAST {
            let input = tagged_input(block);
            let frame = self.cpu.transfer_frame(&input)?;
            let bank = drained_bank(&mut banks, frame.source, &frame.output)?;
            let rx = self
                .status_frame(frame.rx_link, frame.source, paired)
                .with_context(|| format!("DSP receive frame +{block}"))?;
            ensure!(self.cpu.bank(rx)? == input, "stale DSP receive input");
            // The service verifies the CHIPSIG pulse. Only notify the
            // ARM while the DSP has actually published a mailbox.
            if let Some(read) = &mut irq
                && word(&self.cpu.memory, ARM_MAILBOX)? & 0x80 != 0
            {
                let header = read(self.shared()?)
                    .with_context(|| format!("ARM status IRQ 30 at DSP frame +{block}"))?;
                self.acknowledge(header)?;
            }
            *bank = self.cpu.bank(frame.source)?;
            stream.output.extend(frame.output);
            let cpu = &self.cpu;
            ensure!(
                cpu.memory.load(0x1182_9da5, 2)? == u64::from(monitor)
                    && cpu.memory.load(0x1182_a22a, 1)? == 0
                    && cpu.memory.load(0x1182_a3a2, 1)? == 0,
                "unexpected DSP receive gates"
            );
            for (i, channel) in (0..).zip(&mut channels) {
                if cpu.memory.load(0x1183_4570 + 4 * i, 1)? == 3 {
                    let _start = channel.started.get_or_insert(block);
                }
                let count = nonzero(&cpu.bank::<24>(0x1182_d3c8 + 96 * i)?);
                if count != 0 {
                    let _first = channel.first.get_or_insert(block);
                }
                channel.filtered += count;
                channel.mix += nonzero(&cpu.bank::<8>(0x1182_d388 + 32 * i)?);
            }
        }
        let [a, b] = channels;
        // The low halfword counts log bytes, the high halfword counts
        // blocks since the last entry. Channel A appends 14 bytes at +23.
        let log = if paired {
            0x0009_00e0
        } else if monitor {
            0x000b_00d2
        } else {
            0x000b_00c6
        };
        let statuses = if paired {
            "+21 B and +23 A status acknowledged by ARM task 15 via IRQ 30"
        } else {
            "+21 B status pending, +22 A status queued, ARM paused through +32"
        };
        ensure!(
            word(&self.cpu.memory, 0x8000_97d0)? == log
                && word(&self.cpu.memory, 0x8000_0148)? == 15 + LAST
                && self.cpu.writebacks == 5 + u32::from(paired),
            "DSP receive log or counters diverged"
        );
        Ok(format!(
            "{}\n{}\n\
             {statuses}\n\
             Tagged TX  {}\n",
            a.summary("A")?,
            b.summary("B")?,
            stream.transmit_summary_from(2)
        ))
    }

    // Frame +63 reaches state 3 with bit 2 of the next byte set.
    // One frame later another countdown begins. Only the second
    // pair of notifications leaves both channels running.
    pub(crate) fn retune(&mut self, mut irq: impl FnMut(&[u8]) -> Result<u32>) -> Result<String> {
        let mut banks = [self.cpu.bank::<96>(BANKS[0])?, self.cpu.bank(BANKS[1])?];
        let mut nonzero = 0;
        for block in 50..FIRST_IMPULSE {
            let frame = self.cpu.transfer_frame(&[0; 144])?;
            let bank = drained_bank(&mut banks, frame.source, &frame.output)?;
            let rx = self
                .status_frame(frame.rx_link, frame.source, true)
                .with_context(|| format!("DSP retune frame +{block}"))?;
            ensure!(
                self.cpu.bank::<144>(rx)? == [0; 144]
                    && word(&self.cpu.memory, 0x8000_0148)? == 15 + block,
                "invalid retune input or counter"
            );
            if word(&self.cpu.memory, ARM_MAILBOX)? & 0x80 != 0 {
                let header =
                    irq(self.shared()?).with_context(|| format!("ARM retune frame +{block}"))?;
                self.acknowledge(header)?;
            }
            *bank = self.cpu.bank(frame.source)?;
            nonzero += frame.output.iter().filter(|&&w| w != 0).count();
        }
        self.check_retuned()?;
        ensure!(
            word(&self.cpu.memory, 0x8000_97d0)? == 0x0000_01e5,
            "unexpected DSP retune log"
        );
        Ok(format!(
            "+63 and +88 both bands enter state 3, ARM acknowledges A then B at +64/+65 and +89/+90 via IRQ 30\n\
            Retune TX  {nonzero} nonzero of {} words\n",
            (FIRST_IMPULSE - 50) * 96
        ))
    }

    // Both runs inherit the same filter histories, EDMA banks and
    // commands. Compare the words drained on serial TX, including
    // the two blocks already in flight when the input changes.
    pub(crate) fn receive_carrier(&self, levels: [u32; 2]) -> Result<(String, Vec<u32>)> {
        self.check_retuned()?;
        ensure!(
            word(&self.cpu.memory, 0x8000_0148)? == 15 + FIRST_IMPULSE - 1
                && word(&self.cpu.memory, 0x8000_97e0)? == 30
                && word(&self.cpu.memory, 0x8000_0d30)? == levels[0]
                && word(&self.cpu.memory, 0x8000_1130)? == levels[1],
            "expected completed receiver commands"
        );
        let (_, silent) = self.response(levels, 0, FIRST_IMPULSE)?;
        let (first_block, audio) = self.response(levels, IMPULSE, FIRST_IMPULSE)?;
        let Impulse {
            input: samples,
            filtered,
            decimated,
            second,
            half_rate,
            mix,
        } = first_block.context("no receive samples")?;
        let count = samples.iter().filter(|&&s| s != 0).count();
        let start = usize::try_from(FIRST_IMPULSE)?;
        let mut changes = [0_usize; 4];
        let mut first = None;
        let (reference, []) = silent.output.as_chunks::<4>() else {
            anyhow::bail!("incomplete silent TX row")
        };
        let (response, []) = audio.output.as_chunks::<4>() else {
            anyhow::bail!("incomplete impulse TX row")
        };
        ensure!(reference.len() == response.len(), "unequal TX traces");
        for (row, (a, b)) in reference.iter().zip(response).enumerate() {
            for (column, ((left, right), count)) in a.iter().zip(b).zip(&mut changes).enumerate() {
                if left != right {
                    *count += 1;
                    let _start = first.get_or_insert((row, column));
                }
            }
        }
        let location = first.map_or_else(
            || "none".to_owned(),
            |(row, column)| format!("+{} row {} column {column}", start + row / 24, row % 24),
        );
        let report = format!(
            "+{FIRST_IMPULSE} Synthetic impulse on column 0, sample index 7, word 0x20000000\n\
             Band A receive gate open, {count} nonzero of 24 Q15 samples\n\
             {samples:?}\n\
             33-tap receive FIR (three loads assumed to read the containing aligned word or doubleword)\n\
             {filtered:?}\n\
             Every third sample starting at index 2  {decimated:?}\n\
             Six-tap receive FIR  {second:?}\n\
             Odd samples into the five-section filter  {half_rate:?}\n\
             Eight decimated samples through gain, limiter, four sections and 80-tap FIR\n\
             Band A mix (float bits)  {mix:08x?}\n\
             +{FIRST_IMPULSE} through +{} with ARM paused, identical starting state and {} trailing zero blocks\n\
             Zero-input TX  {}\n\
             Impulse TX  {}\n\
             Changed serial TX words by column  {changes:?}  first difference {location}",
            FIRST_IMPULSE + BLOCKS - 1,
            BLOCKS - 1,
            silent.transmit_summary_from(start),
            audio.transmit_summary_from(start)
        );
        Ok((report, audio.output))
    }

    // Replay from immediately after each ARM command. These copies
    // cannot feed any samples or filter history into the next handoff.
    pub(crate) fn transition_probe(&self, open: bool, reference: &[u32]) -> Result<String> {
        let (start, label, level) = if open {
            (93, "Reopened", 0x0001_8000)
        } else {
            (92, "Closed", 0x7f)
        };
        let (_, stream) = self.response([level, 0x7f], IMPULSE, start)?;
        ensure!(
            stream.output.len() == reference.len(),
            "unequal DSP transition runs"
        );
        let changed = stream
            .output
            .iter()
            .zip(reference)
            .filter(|(a, b)| a != b)
            .count();
        Ok(format!(
            "{label} TX  {}\n{label} vs original impulse  {changed} changed words",
            stream.transmit_summary_from(usize::try_from(start)?)
        ))
    }

    pub(super) fn response(
        &self,
        levels: [u32; 2],
        sample: u32,
        start: u32,
    ) -> Result<(Option<Impulse>, Stream)> {
        let mut probe = Self::new(self.cpu.clone(), self.post.clone(), self.startup.clone());
        let mut banks = [self.cpu.bank::<96>(BANKS[0])?, self.cpu.bank(BANKS[1])?];
        let mut stream = Stream { output: Vec::new() };
        let mut input = [0; 144];
        input[7 * 6] = sample;
        let mut first = None;
        for block in start..start + BLOCKS {
            let voice = probe
                .carrier_frame(&input, levels, block, &mut banks, &mut stream)
                .with_context(|| format!("DSP receive frame +{block}"))?;
            if block == start {
                first = voice;
                input.fill(0);
            }
            probe.check_retuned()?;
        }
        Ok((first, stream))
    }

    #[cfg(test)]
    pub(super) fn convert_input(mut self, levels: [u32; 2], input: &[u32; 144]) -> Result<Impulse> {
        self.pending_status()?;
        self.levels(levels)?;
        let mut banks = [self.cpu.bank::<96>(BANKS[0])?, self.cpu.bank(BANKS[1])?];
        let mut stream = Stream { output: Vec::new() };
        let voice = self
            .carrier_frame(input, levels, LAST + 1, &mut banks, &mut stream)?
            .context("expected open band A")?;
        self.pending_status()?;
        Ok(voice)
    }

    fn carrier_frame(
        &mut self,
        input: &[u32; 144],
        levels: [u32; 2],
        block: u32,
        banks: &mut [[u32; 96]; 2],
        stream: &mut Stream,
    ) -> Result<Option<Impulse>> {
        let cpu = &mut self.cpu;
        let frame = cpu.transfer_frame(input)?;
        let bank = drained_bank(banks, frame.source, &frame.output)?;
        let prior = cpu.regs;
        let rx = cpu.begin_frame(&self.startup, frame.rx_link)?;
        let voice = cpu.refill_audio(frame.source)?;
        cpu.finish_interrupt(&prior)?;
        cpu.resume_idle()?;
        ensure!(
            cpu.bank(rx)? == *input
                && word(&cpu.memory, 0x8000_0148)? == 15 + block
                && word(&cpu.memory, 0x1182_9d28)? == 15 + block
                && cpu.memory.load(0x1182_9da5, 2)? == u64::from(levels[0] >> 16)
                && voice.is_some() == (levels[0] >> 16 == 1)
                && word(&cpu.memory, 0x1182_a228)? == levels[0]
                && word(&cpu.memory, 0x1182_a3a0)? == levels[1],
            "DSP receive input, gates or counters diverged"
        );
        if voice.is_none() {
            ensure!(
                nonzero(&cpu.bank::<8>(0x1182_d388)?) == 0,
                "closed band A retained mix samples"
            );
        }
        *bank = cpu.bank(frame.source)?;
        stream.output.extend(frame.output);
        Ok(voice)
    }
}

impl Channel {
    fn summary(&self, name: &str) -> Result<String> {
        let start = self.started.context("DSP receive channel did not start")?;
        let first = self
            .first
            .map_or_else(|| "none".to_owned(), |n| format!("+{n}"));
        Ok(format!(
            "Band {name} state 3 at +{start}, first nonzero at {first}, {} nonzero filtered samples, {} in mix buffer at frame end",
            self.filtered, self.mix
        ))
    }
}
