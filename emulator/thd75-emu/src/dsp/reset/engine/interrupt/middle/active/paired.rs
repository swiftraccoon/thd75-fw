// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Band B modes 4 through 7 use two filters on the same input and return
//! eight samples to the mixer and a separate 24-sample channel block.

use super::{Cpu, word};
use anyhow::{Context as _, Result, ensure};

impl Cpu {
    pub(super) fn paired_filters(&mut self, base: u32) -> Result<()> {
        let sp = self.regs.read(true, 15)?;
        ensure!(
            self.pc == 0x1180_d174
                && base == 0x1183_05a8
                && word(&self.memory, base + 12)? == 0x1182_d328,
            "unexpected DSP paired filter channel"
        );
        let (entry, link, exit) = match self.memory.load(base + 5, 1)? {
            4 => (0x1181_3060, 0x1180_d4c4, 0x1180_d4d4),
            5 | 6 => (0x1182_3400, 0x1180_d480, 0x1180_d48e),
            7 => (0x1182_1ac0, 0x1180_d434, 0x1180_d442),
            _ => anyhow::bail!("unexpected DSP receive mode"),
        };
        self.until(entry)?;
        ensure!(
            self.regs.read(false, 4)? == base + 0x1200
                && self.regs.read(true, 4)? == 0x1182_d3a8
                && self.regs.read(false, 6)? == 0x1182_d428
                && self.regs.read(true, 6)? == 0x1182_d328
                && self.regs.read(true, 10)? == base + 0x12a8
                && self.regs.read(true, 3)? == link,
            "wrong DSP first call"
        );
        self.run_channel_filter(base, false)?;
        self.until(0x1181_7e20)?;
        ensure!(
            self.regs.read(false, 4)? == base + 0x12a8
                && self.regs.read(true, 4)? == 0x1182_d4e8
                && self.regs.read(false, 6)? == 0x1182_d328
                && self.regs.read(true, 3)? == exit,
            "wrong DSP second call"
        );
        self.run_channel_filter(base, true)?;
        ensure!(
            self.regs.read(true, 15)? == sp && self.regs.read(true, 11)? == base,
            "DSP paired filter did not restore the channel"
        );
        Ok(())
    }

    fn run_channel_filter(&mut self, base: u32, second: bool) -> Result<()> {
        let link = self.regs.read(true, 3)?;
        while self.pc != link {
            self.retire()?;
            match self.pc {
                0x1182_21c0 => self.receive_biquad(base)?,
                0x1182_7520 => self.audio_fir()?,
                0x1182_5448 => self.channel_product()?,
                0x1182_6640 => self.pcm_samples(24)?,
                0x1182_0228 => self.pipeline(0x1182_0234, 1, 12, &[])?,
                0x1182_75ba => self.reset_filter_histories(base, second)?,
                // A bandwidth change can skip the FIR history clears
                // and enter the section resets directly at 0x1181E54C.
                0x1181_e568 if !second => {
                    let (_, count) = self.channel_sections(base, link == 0x1180_d4c4)?;
                    self.clear_sections(0x1182_a440, count)?;
                }
                0x1181_e5a6 if !second => {
                    let (_, count) = self.audio_sections(base, link == 0x1180_d4c4)?;
                    self.clear_runs(0x1182_a7b0, &[(0x1181_e5a6, 0x1181_e5b4, count, 0, 8, 0)])?;
                }
                0x1181_328c | 0x1181_33ac | 0x1181_340a | 0x1181_3452 => self.am_step()?,
                0x1181_7f6a => self.pipeline(
                    0x1181_7f94,
                    4,
                    6,
                    &[
                        (0x1181_7f74, 0x6c66),
                        (0x1181_7f78, 0x1f80_1afc),
                        (0x1181_7f82, 0x2ce7),
                        (0x1181_7f84, 0x01fd_0058),
                        (0x1181_7f88, 0x9f87),
                    ],
                )?,
                0x1182_1914 => self.channel_oscillator()?,
                0x1181_802a => self.pipeline(
                    0x1181_8058,
                    2,
                    12,
                    &[(0x1181_8038, 0x2c67), (0x1181_803a, 0xd486)],
                )?,
                0x1181_8064 => self.pipeline(
                    0x1181_8098,
                    2,
                    12,
                    &[(0x1181_8074, 0x2c67), (0x1181_8076, 0xc247)],
                )?,
                0x1181_80a0 => self.pipeline(
                    0x1181_80d8,
                    2,
                    12,
                    &[
                        (0x1181_80ae, 0x2d66),
                        (0x1181_80b0, 0x044a_9d28),
                        (0x1181_80b4, 0x2d66),
                        (0x1181_80b8, 0x0420_bee8),
                        (0x1181_80ca, 0x2d66),
                        (0x1181_80cc, 0x04ac_06a0),
                    ],
                )?,
                0x1182_01ba => self.channel_lookup()?,
                0x1182_3040 => self.short_filter()?,
                _ => self.sideband_step()?,
            }
        }
        self.retire()
    }

    fn am_step(&mut self) -> Result<()> {
        match self.pc {
            0x1181_328c => {
                self.pipeline(
                    0x1181_32c0,
                    4,
                    6,
                    &[
                        (0x1181_3294, 0x2ce6),
                        (0x1181_3296, 0xbf07),
                        (0x1181_329a, 0x6c66),
                        (0x1181_32a0, 0x1f80_1afc),
                        (0x1181_32a8, 0x2ce7),
                        (0x1181_32aa, 0x9f87),
                        (0x1181_32ac, 0x01fd_0058),
                    ],
                )?;
            }
            0x1181_33ac => self.pipeline(
                0x1181_33f0,
                2,
                12,
                &[
                    (0x1181_33c6, 0x2d66),
                    (0x1181_33c8, 0x043c_3e28),
                    (0x1181_33cc, 0x2d66),
                    (0x1181_33d0, 0x0420_f0e8),
                    (0x1181_33e2, 0x2d66),
                    (0x1181_33e4, 0x04ac_06a0),
                ],
            )?,
            0x1181_340a => self.pipeline(
                0x1181_3448,
                2,
                12,
                &[
                    (0x1181_341a, 0x2d66),
                    (0x1181_3420, 0x047e_3b28),
                    (0x1181_3424, 0x2d66),
                    (0x1181_3428, 0x0421_02e8),
                    (0x1181_3436, 0x6c66),
                    (0x1181_3438, 0x1480_1afc),
                ],
            )?,
            0x1181_3452 => self.pipeline(0x1181_3468, 1, 8, &[])?,
            _ => anyhow::bail!("unexpected DSP AM loop"),
        }
        Ok(())
    }

    fn sideband_step(&mut self) -> Result<()> {
        match self.pc {
            0x1181_35ec => self.pipeline(
                0x1181_3620,
                4,
                6,
                &[
                    (0x1181_35f4, 0x2ce6),
                    (0x1181_35f6, 0xbf07),
                    (0x1181_35fa, 0x6c66),
                    (0x1181_3600, 0x1f80_4afc),
                    (0x1181_3608, 0x2ce7),
                    (0x1181_360a, 0x9f87),
                    (0x1181_360c, 0x01fd_0058),
                ],
            )?,
            0x1181_36d4 => self.pipeline(
                0x1181_3704,
                2,
                12,
                &[(0x1181_36e6, 0x2c67), (0x1181_36e8, 0xd486)],
            )?,
            0x1181_370c => self.pipeline(
                0x1181_3744,
                2,
                12,
                &[(0x1181_371a, 0x2c67), (0x1181_3720, 0x04a0_1fd8)],
            )?,
            0x1181_380c => self.pipeline(
                0x1181_3848,
                2,
                12,
                &[
                    (0x1181_381a, 0x2d66),
                    (0x1181_3820, 0x044a_9d28),
                    (0x1181_3824, 0x2d66),
                    (0x1181_3828, 0x0420_bee8),
                    (0x1181_3836, 0x2d66),
                    (0x1181_3838, 0x04b0_06a0),
                ],
            )?,
            0x1181_3862 => self.pipeline(
                0x1181_3888,
                2,
                12,
                &[(0x1181_3876, 0x6c66), (0x1181_3878, 0x1480_1afc)],
            )?,
            0x1181_3892 => self.pipeline(0x1181_38a8, 1, 8, &[])?,
            _ => self.issue()?,
        }
        Ok(())
    }

    // The first frame after a transition clears the histories. The
    // two filters share workspace for their short delay lines.
    fn reset_filter_histories(&mut self, base: u32, second: bool) -> Result<()> {
        ensure!(
            self.regs.read(true, 3)? == 0x1181_e4a8,
            "unknown DSP paired filter reset"
        );
        let (history, words, state, stages, prefix) = if second {
            (0x1182_a630, 79, 0x1182_a498, 2, base + 0x1330)
        } else {
            let am = self.memory.load(base + 5, 1)? == 4;
            let (_, count) = self.channel_sections(base, am)?;
            (
                0x1182_a4f0,
                if am { 79 } else { 31 },
                0x1182_a440,
                count,
                base + 0x1288,
            )
        };
        self.clear_runs(history, &[(0x1182_75ba, 0x1182_75cc, words, 0, 4, 0)])?;
        self.clear_runs(
            0x1182_a770,
            &[
                (0x1181_e4cc, 0x1181_e4d6, 5, 0, 4, 0),
                (0x1181_e4fa, 0x1181_e50a, 5, 24, 4, 0),
            ],
        )?;
        self.until(0x1181_e528)?;
        let first = self.memory.changes.len();
        self.clear_runs(0x1182_a7d8, &[(0x1181_e528, 0x1181_e536, 2, 0, 8, 4)])?;
        let stores = self
            .memory
            .changes
            .get(first..first + 4)
            .context("missing DSP paired filter prefix")?;
        ensure!(
            stores
                .iter()
                .copied()
                .eq((prefix..prefix + 4).map(|addr| (addr, 0))),
            "wrong DSP paired filter prefix"
        );
        self.clear_sections(state, stages)
    }

    fn clear_sections(&mut self, state: u32, stages: u32) -> Result<()> {
        self.clear_runs(state, &[(0x1181_e568, 0x1181_e572, stages, 0, 8, 0)])
    }
}
