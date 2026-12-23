// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compare the waiting and post-Home states. Each request drains
//! one bank, fills the other direction and wakes the idle DSP. The CPU
//! must refill the drained bank before EDMA selects it two frames later.

use super::{ARM_MAILBOX, Cpu, GATE, Post, Trigger, word};
use crate::images::digest;
use anyhow::{Context as _, Result, ensure};
use std::fmt::Write as _;

// Number of follow-up frames in one synthetic stream.
pub(super) const BLOCKS: u32 = 12;
// Byte addresses of the two 24-row transmit banks.
pub(super) const BANKS: [u32; 2] = [0x1182_c678, 0x1182_c7f8];

pub(super) fn tagged_input(block: u32) -> [u32; 144] {
    let mut input = [0; 144];
    for (slot, i) in input.iter_mut().zip(1..) {
        *slot = (i << 8) | block;
    }
    input
}

// On both paths the ARM is paused for all twelve frames. No log entry
// may be appended. Its age advances with every service call.
#[derive(Clone, Copy)]
pub(super) enum Stage {
    Pending,
    Home,
}

impl Stage {
    const fn counters(self, block: u32) -> (u32, u32) {
        match self {
            Self::Pending => (1 + block, (block << 16) | 0x000d),
            Self::Home => (15 + block, ((block + 1) << 16) | 0x00b8),
        }
    }
}

pub(super) struct Stream {
    pub(super) output: Vec<u32>,
}

impl Stream {
    fn first_nonzero(&self, start: usize) -> String {
        self.output
            .iter()
            .position(|&sample| sample != 0)
            .map_or_else(|| "none".to_owned(), |i| format!("+{:02}", i / 96 + start))
    }

    pub(super) fn transmit_summary(&self) -> String {
        self.transmit_summary_from(1)
    }

    pub(super) fn transmit_summary_from(&self, start: usize) -> String {
        let nonzero = self.output.iter().filter(|&&word| word != 0).count();
        let bytes: Vec<_> = self
            .output
            .iter()
            .copied()
            .flat_map(u32::to_le_bytes)
            .collect();
        format!(
            "{nonzero} nonzero of {} words  SHA-256 {}  first nonzero frame {}",
            self.output.len(),
            digest(&bytes),
            self.first_nonzero(start)
        )
    }
}

impl Cpu {
    pub(super) fn bank<const N: usize>(&self, base: u32) -> Result<[u32; N]> {
        let mut words = [0; N];
        for (slot, i) in words.iter_mut().zip(0..) {
            *slot = word(&self.memory, base + i * 4)?;
        }
        Ok(words)
    }

    fn followup_service(&mut self, stage: Stage, block: u32) -> Result<()> {
        self.until(0x1181_4c1c)?;
        let (count, log) = stage.counters(block);
        ensure!(
            word(&self.memory, 0x1182_9d28)? == count && word(&self.memory, 0x8000_97d0)? == log,
            "DSP service counters diverged"
        );
        Ok(())
    }

    // The mailbox may be busy, newly available or empty. All three
    // cases enter the same service routine from a real frame interrupt.
    pub(super) fn begin_frame(&mut self, published: &Trigger, rx_link: u16) -> Result<u32> {
        self.dispatch_frame(published, rx_link)?;
        ensure!(
            self.pc == 0x1181_4b94 && self.memory.load(GATE, 8)? == 0,
            "DSP re-entered the startup gate"
        );
        self.service_frame(rx_link)
    }

    // Stop on the guest's branch. A live power transition can post
    // a status before processing the input samples.
    pub(super) fn dispatch_frame(&mut self, published: &Trigger, rx_link: u16) -> Result<()> {
        let vector = self.enter_completion(1, rx_link)?;
        ensure!(
            vector == published.deferred.vector,
            "DSP interrupt vector changed"
        );
        self.dispatch_completion(published.deferred.callback)?;
        self.until(0x1181_4b78)?;
        self.issue()?;
        self.retire()
    }

    pub(super) fn service_frame(&mut self, rx_link: u16) -> Result<u32> {
        let rx = self.split_samples(rx_link)?;
        if self.command_signal.is_some() {
            self.audio_command()?;
        }
        self.enter_service()?;
        Ok(rx)
    }

    pub(super) fn refill(&mut self, drained: u32) -> Result<()> {
        let _voice = self.refill_audio(drained)?;
        Ok(())
    }

    pub(super) fn refill_audio(&mut self, drained: u32) -> Result<Option<super::middle::Impulse>> {
        let voice = self.sample_calls()?;
        let output = self.output_frame()?;
        ensure!(output == drained, "DSP refilled the active TX bank");
        self.until(0x1181_4d54)?;
        Ok(voice)
    }

    fn followup(
        &mut self,
        published: &Trigger,
        stage: Stage,
        block: u32,
        rx_link: u16,
        drained: u32,
    ) -> Result<u32> {
        let prior = self.regs;
        let rx = self.begin_frame(published, rx_link)?;
        self.followup_service(stage, block)?;
        self.refill(drained)?;
        self.finish_interrupt(&prior)?;
        self.resume_idle()?;
        Ok(rx)
    }

    pub(super) fn trace_stream(
        &mut self,
        post: &Post,
        mut report: Option<&mut String>,
    ) -> Result<Stream> {
        let published = self.trigger(post).context("DSP startup interrupt")?;
        ensure!(
            published.publication.packet[..4] == [0x80, 0x80, 0, 1],
            "unexpected DSP startup envelope"
        );
        if let Some(text) = report.as_deref_mut() {
            let startup = published.deferred.countdown.len();
            writeln!(
                text,
                "DSP stream with fresh settings, {startup} startup frames and {BLOCKS} follow-up frames\n\
                 Synthetic tagged input, first DSP packet pending, no ARM delivery"
            )?;
        }
        let output = self.tagged_frames(&published, post.ring, Stage::Pending, report)?;
        ensure!(
            word(&self.memory, 0x1183_eb6c)? == 2
                && word(&self.memory, post.ring + 20)? == published.deferred.builders[0]
                && word(&self.memory, post.ring + 40)? == published.notification[1],
            "DSP changed the pending ring"
        );
        Ok(output)
    }

    pub(super) fn tagged_frames(
        &mut self,
        published: &Trigger,
        ring: u32,
        stage: Stage,
        mut report: Option<&mut String>,
    ) -> Result<Stream> {
        let mut pending = [self.bank::<96>(BANKS[0])?, self.bank(BANKS[1])?];
        let mut rx_bytes = Vec::new();
        let mut output = Vec::new();
        let start = self.memory.changes.len();
        for block in 1..=BLOCKS {
            let groups = self.progress.packets;
            let input = tagged_input(block);
            let transfer = self.transfer_frame(&input)?;
            let index = BANKS
                .iter()
                .position(|&a| a == transfer.source)
                .context("unknown DSP TX bank")?;
            let bank = pending.get_mut(index).context("missing DSP TX bank")?;
            ensure!(*bank == transfer.output, "stale DSP output bank");
            let rx = self
                .followup(published, stage, block, transfer.rx_link, transfer.source)
                .with_context(|| format!("DSP follow-up frame {block}"))?;
            let received = self.bank(rx)?;
            ensure!(received == input, "stale DSP input bank");
            *bank = self.bank(transfer.source)?;
            output.extend(transfer.output);
            if let Some(report) = &mut report {
                rx_bytes.extend(received.into_iter().flat_map(u32::to_le_bytes));
                writeln!(
                    report,
                    "  +{block:02}  RX {rx:#010x}/{:04x}  TX {:#010x}/{:04x}  {} issue groups",
                    transfer.rx_link,
                    transfer.source,
                    transfer.tx_link,
                    self.progress.packets - groups
                )?;
            }
        }
        ensure!(
            self.signals == Some(2)
                && !self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .any(|&(a, _)| (ARM_MAILBOX..ARM_MAILBOX + 20).contains(&a)
                        || (ring..ring + 60).contains(&a)
                        || a == 0x8000_0118
                        || (0x8000_0000..0x8000_0014).contains(&a)),
            "DSP changed mailbox ownership during stream"
        );
        if let Some(report) = report {
            writeln!(
                report,
                "Follow-up RX  {} words  SHA-256 {}",
                rx_bytes.len() / 4,
                digest(&rx_bytes)
            )?;
        }
        Ok(Stream { output })
    }

    pub(in crate::dsp::reset::engine) fn stream_report(&mut self, post: &Post) -> Result<String> {
        let mut report = String::new();
        let stream = self.trace_stream(post, Some(&mut report))?;
        let tx = stream.transmit_summary();
        writeln!(report, "Follow-up TX  {tx}")?;
        writeln!(
            report,
            "DSP returned to IDLE after every frame, two ring entries still pending"
        )?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::snapshot;
    use anyhow::{Context as _, Result};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dsp_stream_keeps_the_first_packet_pending() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = snapshot()?;
        let post = cpu.progress.post.clone().context("missing post")?;
        let report = cpu.stream_report(&post)?;
        assert!(report.contains("6 startup frames and 12 follow-up frames"));
        assert!(report.contains("0 nonzero of 1152 words"));
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dsp_stream_drains_each_bank_before_overwriting_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = snapshot()?;
        let post = cpu.progress.post.clone().context("missing post")?;
        let published = cpu.trigger(&post)?;
        for address in super::BANKS {
            for i in 0..96 {
                cpu.memory
                    .store(address + 4 * i, 4, u64::from(address + i))?;
            }
        }
        for (block, bank) in (1..=4).zip(super::BANKS.into_iter().cycle()) {
            let frame = cpu.transfer_frame(&[0; 144])?;
            assert_eq!(frame.source, bank);
            for (i, value) in (0..).zip(frame.output) {
                assert_eq!(value, if block <= 2 { bank + i } else { 0 });
            }
            let _input = cpu.followup(
                &published,
                super::Stage::Pending,
                block,
                frame.rx_link,
                frame.source,
            )?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dsp_stream_rejects_damaged_sleep_and_repeated_initialization()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut base = snapshot()?;
        let post = base.progress.post.clone().context("missing post")?;
        let published = base.trigger(&post)?;
        assert!(
            base.clone().issue().is_err(),
            "slept without a scheduled interrupt"
        );
        for (address, width, value) in [
            (super::super::IDLE, 4, 0), // replace IDLE with NOP
            (0x1183_d544, 4, 0),        // missing second idle callback
            (0x1183_35ac, 4, 255),      // reset filters again
            (0x1183_3714, 1, 1),        // request a second notification
            (0x8000_97d2, 2, 3),        // missed service ticks
        ] {
            let mut cpu = base.clone();
            cpu.memory.store(address, width, value)?;
            let frame = cpu.transfer_frame(&[0; 144])?;
            assert!(
                cpu.followup(
                    &published,
                    super::Stage::Pending,
                    1,
                    frame.rx_link,
                    frame.source
                )
                .is_err(),
                "accepted damaged DSP state at {address:#010x}"
            );
        }
        Ok(())
    }
}
