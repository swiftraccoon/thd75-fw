// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 channel setup. The first channel builds three equalizers.
//! Both channels initialize the filter banks and post a DDR request.

use super::{Cpu, word};
use anyhow::{Result, ensure};

impl Cpu {
    fn channel_equalizer(&mut self, descriptor: u32, link: u32) -> Result<()> {
        self.until(0x1181_f040)?;
        ensure!(
            self.regs.read(false, 4)? == descriptor && self.regs.read(true, 3)? == link,
            "unexpected DSP channel equalizer"
        );
        self.equalizer()
    }

    pub(super) fn coefficients(&mut self, base: u32, channel: u32) -> Result<()> {
        let sp = self.regs.read(true, 15)?;
        ensure!(
            self.regs.read(false, 4)? == base + 56 && self.regs.read(true, 4)? == channel,
            "invalid DSP channel coefficient arguments"
        );
        if channel == 0 {
            self.channel_equalizer(base + 0x7c, 0xc203_5f68)?;
        }
        self.until(0xc203_6b38)?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && word(&self.memory, base + 0x3c)? == channel
                && word(&self.memory, base + 0x68)? == base + 0xf88
                && word(&self.memory, base + 0x80)? == base + 0x1030,
            "invalid DSP channel coefficient buffers"
        );
        for (offset, link) in [(0x1200, 0xc203_6b4c), (0x12a8, 0xc203_6b58)] {
            self.until(0xc203_6de0)?;
            let filter = base + offset;
            ensure!(
                self.regs.read(false, 4)? == filter && self.regs.read(true, 3)? == link,
                "invalid DSP channel filter call"
            );
            self.until(link)?;
            ensure!(
                self.memory.load(filter + 28, 2)? == 24
                    && word(&self.memory, filter + 76)? == 0x417d_953a,
                "invalid DSP channel filter coefficients"
            );
        }
        self.until(0xc203_6cc0)?;
        ensure!(
            self.regs.read(false, 4)? == base + 0x1350 && self.regs.read(true, 4)? == channel,
            "invalid DSP channel filter bank"
        );
        if channel == 0 {
            self.channel_equalizer(base + 0x2960, 0xc203_6d90)?;
        }
        self.until(0x1181_74e0)?;
        self.channel_control(base + 0x2b84, channel)?;
        if channel == 0 {
            self.channel_equalizer(base + 0x2e84, 0xc203_71a8)?;
        }
        self.until(0xc203_6b7a)?;
        ensure!(
            self.regs.read(true, 15)? == sp && self.regs.read(true, 3)? == self.pc,
            "DSP channel setup did not return"
        );
        self.check_loop_entry()
    }

    fn channel_control(&mut self, control: u32, channel: u32) -> Result<()> {
        let sp = self.regs.read(true, 15)?;
        ensure!(
            self.regs.read(false, 4)? == control && self.regs.read(true, 3)? == 0xc203_7146,
            "invalid DSP channel control call"
        );
        self.until(0x1181_7510)?;
        self.pipeline(
            0x1181_752e,
            1,
            3,
            &[
                (0x1181_7522, 0xace6),
                (0x1181_7524, 0xa5c7),
                (0x1181_7526, 0xccf7),
            ],
        )?;
        self.until(0x1181_755a)?;
        // SPMASK keeps four pointers and their offsets out of the
        // replay buffer. The loop interleaves two 144-byte clears.
        let first = self.memory.changes.len();
        self.pipeline(
            0x1181_759a,
            4,
            9,
            &[
                (0x1181_7570, 0x0017_0000),
                (0x1181_7574, 0x0f00_3728),
                (0x1181_7578, 0x03ab_f078),
                (0x1181_7580, 0x2d67),
                (0x1181_7584, 0x032b_d078),
                (0x1181_7588, 0x0e80_7f28),
                (0x1181_758c, 0x2c67),
                (0x1181_7590, 0x01ab_b078),
            ],
        )?;
        let rows = (0..18).flat_map(|i| [0x66 + 8 * i, 0xf6 + 8 * i]);
        let zeroes = std::iter::once(0x52)
            .chain(rows)
            .flat_map(|offset| (0..8).map(move |i| (control + offset + i, 0)));
        ensure!(
            self.memory.changes.iter().skip(first).copied().eq(zeroes),
            "invalid DSP channel workspace clear"
        );
        self.channel_message(channel)?;
        self.until(0x1181_7732)?;
        self.pipeline(0x1181_7746, 1, 5, &[])?;
        self.until(0x1181_7752)?;
        self.pipeline(0x1181_7762, 1, 6, &[])?;
        self.until(0x1181_776a)?;
        self.pipeline(0x1181_7778, 1, 2, &[])?;
        self.until(0x1181_778c)?;
        self.pipeline(0x1181_779a, 1, 5, &[])?;
        self.until(0x1181_77ac)?;
        self.pipeline(
            0x1181_77ca,
            2,
            13,
            &[(0x1181_77b8, 0x2c67), (0x1181_77ba, 0x05b0)],
        )?;
        self.until(0xc203_7146)?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && word(&self.memory, self.regs.read(true, 14)? + 0x8c)? == control,
            "DSP channel control pointer was not installed"
        );
        self.check_loop_entry()
    }
}
