// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The guest owns both DMA buffers and every filter history. Preserve
//! a second copy of each TX bank solely to check its next EDMA drain.

use super::super::stream::BANKS;
use super::{
    Link,
    receive::{IMPULSE, drained_bank, nonzero},
    word,
};
use crate::dsp::Block;
use anyhow::{Context as _, Result, ensure};

impl Link {
    pub(crate) fn start_audio(&self) -> Result<[[u32; 96]; 2]> {
        self.cpu.check_idle()?;
        self.check_retuned()?;
        ensure!(
            word(&self.cpu.memory, 0x8000_0148)? == 105
                && word(&self.cpu.memory, 0x8000_97e0)? == 30,
            "continuous receive requires retuned receivers"
        );
        Ok([self.cpu.bank(BANKS[0])?, self.cpu.bank(BANKS[1])?])
    }

    pub(crate) fn open_reference(&self) -> Result<Vec<u32>> {
        let (_, stream) = self.response([0x1_8000, 0x7f], IMPULSE, 91)?;
        Ok(stream.output)
    }

    // When no command is pending, only the ADC word for A can change.
    // Never let a guest-edited instruction or stale log cross this boundary.
    fn sample_level(&mut self, shared: &[u8]) -> Result<()> {
        let bank = self.shared()?;
        ensure!(
            bank.len() == shared.len()
                && bank.get(..0xd30) == shared.get(..0xd30)
                && bank.get(0xd34..) == shared.get(0xd34..),
            "unexpected ARM update outside the level word"
        );
        let level = u32::from_le_bytes(
            shared
                .get(0xd30..0xd34)
                .context("missing ARM level")?
                .try_into()?,
        );
        ensure!(
            matches!(level, 0x1_8000 | 0x1_007f | 0x7f | 0x8000),
            "unsupported ARM level {level:#x}"
        );
        if word(&self.cpu.memory, 0x8000_0d30)? != level {
            self.cpu.memory.store(0x8000_0d30, 4, level.into())?;
        }
        Ok(())
    }

    fn audio_only(&mut self, shared: &mut [u8], input: &[u32; 144]) -> Result<(u32, [u32; 96])> {
        self.sample_level(shared)?;
        let cpu = &mut self.cpu;
        let start = cpu.memory.changes.len();
        let frame = cpu.transfer_frame(input)?;
        let prior = cpu.regs;
        let rx = cpu.begin_frame(&self.startup, frame.rx_link)?;
        let voice = cpu.refill_audio(frame.source)?;
        cpu.finish_interrupt(&prior)?;
        cpu.resume_idle()?;
        for &(address, _) in cpu.memory.changes.iter().skip(start) {
            ensure!(
                address < 0x8000_0000 || super::command::audio_output(address),
                "unexpected DSP audio store at {address:#010x}"
            );
        }
        ensure!(
            cpu.bank(rx)? == *input && voice.is_some() == (cpu.memory.load(0x8000_0d32, 1)? == 1),
            "unexpected DSP input or squelch"
        );
        shared.copy_from_slice(self.shared()?);
        Ok((frame.source, frame.output))
    }

    pub(crate) fn audio_frame(
        &mut self,
        shared: &mut [u8],
        block: &mut Block,
        impulse: bool,
        banks: &mut [[u32; 96]; 2],
    ) -> Result<()> {
        let services = 14 + block.number;
        let frames = self.frames()?;
        // The initial countdown can change in edited images. Its last
        // completion is the first frame that enters the service routine.
        self.cpu.check_idle()?;
        self.check_retuned()?;
        ensure!(
            word(&self.cpu.memory, 0x8000_0148)? == services
                && word(&self.cpu.memory, 0x1182_9d28)? == services
                && frames + 1 == usize::try_from(services)? + self.first().completions,
            "invalid DSP progress before +{}",
            block.number
        );
        // Scope the host clock and store audit to this interrupt pair.
        self.cpu.begin_live_block()?;
        let mut input = [0; 144];
        if impulse {
            input[7 * 6] = IMPULSE;
        }
        let (source, output) = if let Some(sequence) = block.command {
            ensure!(
                shared.starts_with(&[0x81, 8, sequence, 0]),
                "expected ARM gate command"
            );
            self.service_command(shared, Some(services), &input)?
        } else {
            self.audio_only(shared, &input)?
        };
        ensure!(
            self.frames()? == frames + 1 && BANKS.get(frames % 2) == Some(&source),
            "DSP missed alternating EDMA bank"
        );
        *drained_bank(banks, source, &output)? = self.cpu.bank(source)?;
        self.check_retuned()?;
        let cpu = &self.cpu;
        let gate = cpu.memory.load(0x1182_9da5, 2)?;
        let level = word(&cpu.memory, 0x8000_0d30)?;
        ensure!(
            gate <= 1
                && gate == cpu.memory.load(0x8000_0479, 2)?
                && word(&cpu.memory, 0x1182_a228)? == level
                && cpu.memory.load(0x1182_d5e5, 1)? == u64::from(level >> 16)
                && word(&cpu.memory, 0x1182_a3a0)? == 0x7f
                && word(&cpu.memory, 0x8000_0148)? == services + 1
                && word(&cpu.memory, 0x1182_9d28)? == services + 1,
            "invalid DSP gate, levels or counter"
        );
        if gate == 0 || level >> 16 == 0 {
            ensure!(
                nonzero(&cpu.bank::<8>(0x1182_d388)?) == 0,
                "closed band A retained mix samples"
            );
        }
        block.output = output;
        block.gate = gate == 1;
        block.squelch = level >> 16 == 1;
        Ok(())
    }
}

// Change only the history arrays, never the coefficients, pending
// descriptors or serial words. The comparison test runs on private RAM.
#[cfg(test)]
impl Link {
    pub(crate) fn clear_mix_history(&mut self, stages: usize) -> Result<()> {
        let cpu = &mut self.cpu;
        let histories = [
            (0x1183_3698, 0x1183_4030, 87),
            (0x1183_36d0, 0x1183_3b78, 31),
            (0x1183_3980, 0x1183_4400, 55),
        ];
        for (slot, address, words) in histories.into_iter().take(stages) {
            ensure!(
                word(&cpu.memory, slot)? == address,
                "unexpected filter history"
            );
            for i in 0..words {
                cpu.memory.store(address + i * 4, 4, 0)?;
            }
        }
        Ok(())
    }
}
