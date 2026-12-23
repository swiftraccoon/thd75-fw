// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Receive filter histories. The flags in the descriptor at channel + 56
//! request a one-time rebuild. Subsequent frames must keep that history.

use super::{CHANNELS, Cpu, word};
use crate::dsp::reset::packet::fetch;
use anyhow::{Context as _, Result, ensure};

impl Cpu {
    pub(super) fn channel_resets(&mut self) -> Result<()> {
        let base = self.regs.read(false, 4)?;
        let flags = word(&self.memory, base)?;
        let opening = self.regs.read(false, 10)? == 1 && self.memory.load(base + 5, 1)? == 0;
        let channel = CHANNELS
            .iter()
            .position(|&channel| channel + 56 == base)
            .context("invalid DSP channel reset descriptor")?;
        let entry = fetch(&self.memory.bytes, 0x1180_5b40)?;
        ensure!(
            self.pc == 0x1180_5b40
                && self.regs.read(true, 3)? == 0x1180_d38c
                && self.memory.load(base + 4, 1)? == u64::try_from(channel)?
                && entry.bits == 0x25f7
                && entry.header == 0xe7a0_0b63
                && entry.short
                && entry.parallel,
            "invalid DSP channel reset entry"
        );
        match flags {
            // The isolated APRS bit requests only the shared filter
            // selection. The channel histories keep their state; the
            // guest still clears the flags word and sets the channel
            // polarity.
            0x0080_0000 => {
                self.select_filter(base)?;
                ensure!(
                    self.memory.load(base + 6, 1)? == 1,
                    "wrong DSP channel reset polarity"
                );
            }
            // Rebuilding coefficients can accompany a full history
            // reset. A carrier change on band B can set both low
            // configuration bits (0x2 and 0x4).
            0x01ff_0002 | 0x01ff_0006 | 0x01ff_000f => {
                self.channel_coefficients(base)?;
                self.reset_histories(base)?;
                self.select_filter(base)?;
            }
            // Retunes and PTT release request a full history reset with
            // coefficients already installed.
            0x01ff_0000 | 0x01ff_0004 | 0x01ff_0008 | 0x01ff_000c => {
                self.reset_histories(base)?;
                self.select_filter(base)?;
            }
            // Carrier acquisition and scan stop can change configuration
            // bits in the low half without requesting a full history clear.
            0 | 4 | 6 | 8 if opening => {
                // A rising level reuses the coefficients. The DSP sets
                // bits 0..3 and 6 to clear only the affected histories.
                self.until(0x1180_5ed4)?;
                ensure!(
                    word(&self.memory, base)? == 0x004f_0000,
                    "wrong DSP receive reset mask"
                );
                self.reset_histories(base)?;
            }
            1..=7 => self.update_tone(base, flags)?,
            0 | 8 => {}
            _ => anyhow::bail!("unsupported DSP channel reset flags {flags:#010x}"),
        }
        self.until(0x1180_633c)?;
        ensure!(
            self.regs.read(false, 11)? == base && word(&self.memory, base)? == 0,
            "unconsumed DSP channel reset flags"
        );
        Ok(())
    }

    fn channel_coefficients(&mut self, base: u32) -> Result<()> {
        let call = fetch(&self.memory.bytes, 0x1180_5cb8)?;
        ensure!(
            call.bits == 0x020c_1fda && call.header == 0 && call.parallel && !call.short,
            "wrong DSP channel coefficient call header"
        );
        self.until(0x1182_1bc0)?;
        ensure!(
            self.regs.read(false, 4)? == base + 120 && self.regs.read(true, 3)? == 0x1180_5cc0,
            "wrong DSP channel coefficient call"
        );
        Ok(())
    }

    // TONE changes the decoder (bit 0). F then TONE can change just
    // the CTCSS (bit 1) or DCS (bit 2) index. Keep the audio history.
    fn update_tone(&mut self, base: u32, flags: u32) -> Result<()> {
        if flags & 2 != 0 {
            self.channel_coefficients(base)?;
        }
        self.until(0x1180_5ed4)?;
        let mask = word(&self.memory, base)?;
        match mask {
            0x003c_0000 if flags & 1 != 0 => {
                self.ctcss_resets(base)?;
                self.dcs_resets(base)
            }
            0x0004_0000 if flags & 2 != 0 => self.ctcss_resets(base),
            0x0008_0000 if flags & 4 != 0 => self.dcs_resets(base),
            0 if flags & 1 == 0 => Ok(()),
            _ => anyhow::bail!("wrong DSP tone reset mask {mask:#010x} for flags {flags:#x}"),
        }
    }

    fn reset_histories(&mut self, base: u32) -> Result<()> {
        let marker = fetch(&self.memory.bytes, 0x1180_5f26)?;
        ensure!(
            marker.bits == 0x0c66
                && marker.header == 0xe440_0808
                && marker.short
                && marker.parallel,
            "wrong DSP channel history reset header"
        );
        self.clear_runs(
            base,
            &[
                (0x1180_5f26, 0x1180_5f36, 14, 0xf50, 8, 4),
                (0x1180_5f62, 0x1180_5f6a, 4, 0xfd0, 8, 0),
            ],
        )?;
        self.until(0x1181_f040)?;
        self.equalizer()?;
        self.clear_runs(
            base,
            &[
                (0x1182_75ba, 0x1182_75cc, 87, 0xff8, 4, 0),
                (0x1182_75fa, 0x1182_760c, 13, 0x1160, 2, 0),
                (0x1180_6034, 0x1180_6046, 5, 0x1188, 8, 0),
            ],
        )?;

        self.ctcss_resets(base)?;
        self.dcs_resets(base)?;
        self.clear_runs(
            base,
            &[
                (0x1180_614e, 0x1180_615a, 21, 0xab8, 4, 2),
                (0x1180_6174, 0x1180_6182, 5, 0xb68, 8, 0),
                (0x1180_6194, 0x1180_61a2, 6, 0xb98, 8, 0),
            ],
        )?;
        self.until(0x1181_fc20)?;
        self.extra_filters()?;
        self.clear_runs(base, &[(0x1180_6216, 0x1180_6228, 2, 0x11b8, 8, 0)])
    }

    fn ctcss_resets(&mut self, base: u32) -> Result<()> {
        // SPMASK keeps the initial pointers and zero constants out of
        // the replay of this pair of interleaved stores.
        self.until(0x1182_6a8a)?;
        let first = self.memory.changes.len();
        self.pipeline(
            0x1182_6aaa,
            1,
            9,
            &[(0x1182_6a9a, 0x2c67), (0x1182_6aa0, 0x11c6)],
        )?;
        self.check_history(first, base + 0x140, 144)?;
        self.clear_runs(
            base,
            &[
                (0x1182_4678, 0x1182_468a, 2, 0xc0, 8, 0),
                (0x1182_46a4, 0x1182_46b0, 1, 0xf8, 8, 0),
                (0x1182_46cc, 0x1182_46d6, 1, 0x128, 8, 0),
            ],
        )
    }

    fn dcs_resets(&mut self, base: u32) -> Result<()> {
        self.until(0x1182_310c)?;
        let first = self.memory.changes.len();
        self.pipeline(
            0x1182_3132,
            2,
            8,
            &[
                (0x1182_3116, 0xafe6),
                (0x1182_3118, 0x0627),
                (0x1182_311a, 0x0293),
                (0x1182_3120, 0xd417),
                (0x1182_3122, 0x15ae),
            ],
        )?;
        let stores = (0..8).flat_map(|i| {
            let row = base + 0x858 + 24 * i;
            [8, 0, 16]
                .into_iter()
                .flat_map(move |offset| row + offset..row + offset + 8)
        });
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .copied()
                .eq(stores.map(|a| (a, 0))),
            "incorrect DSP three-lane history clear"
        );
        self.clear_runs(base, &[(0x1182_3148, 0x1182_3152, 2, 0x920, 8, 0)])
    }

    fn select_filter(&mut self, base: u32) -> Result<()> {
        // Only the selected channel initializes the common filter bank.
        // A level change during tuning can consume the final reset bit
        // before the common filter call. Follow the guest's branch to
        // either the selector or the same checked exit as a quiet frame.
        while !matches!(self.pc, 0x1182_6ae0 | 0x1180_633c) {
            self.issue()?;
        }
        self.retire()?;
        if self.pc == 0x1180_633c {
            ensure!(
                word(&self.memory, base)? == 0,
                "skipped pending filter selection"
            );
            return Ok(());
        }
        let call = fetch(&self.memory.bytes, 0x1180_6260)?;
        ensure!(
            call.bits == 0x062c_c234 && call.header == 0 && call.parallel && !call.short,
            "wrong DSP receive filter call header"
        );
        let channel = self.memory.load(base + 4, 1)?;
        ensure!(
            self.regs.read(true, 3)? == 0x1180_6268
                && u64::from(self.regs.read(false, 4)?) == channel,
            "wrong DSP receive filter selection"
        );
        if channel == self.memory.load(0x1183_5b48, 1)? {
            self.until(0x1181_b6e0)?;
            self.selected_channel()?;
        }
        self.until(0x1180_6268)
    }

    // The first packet can store flags before the history begins.
    pub(super) fn clear_runs(
        &mut self,
        base: u32,
        runs: &[(u32, u32, u32, u32, u32, usize)],
    ) -> Result<()> {
        for &(start, end, count, offset, width, prefix) in runs {
            self.until(start)?;
            let first = self.memory.changes.len();
            self.pipeline(end, 1, count, &[])?;
            self.check_history(first + prefix, base + offset, count * width)?;
        }
        Ok(())
    }

    fn check_history(&self, first: usize, out: u32, size: u32) -> Result<()> {
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .copied()
                .eq((out..out + size).map(|a| (a, 0))),
            "wrong DSP channel history clear at {out:#010x}"
        );
        Ok(())
    }
}
