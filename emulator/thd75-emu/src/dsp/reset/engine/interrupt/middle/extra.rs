// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Secondary receive filters and the filter bank shared by both channels.

use super::{CHANNELS, Cpu};
use anyhow::{Result, ensure};

impl Cpu {
    // The 128 byte stores, two halfword loops and remaining doubleword
    // loops clear separate parts of the same channel's history. Validate
    // their destinations independently of the guest's pointer loads.
    pub(super) fn extra_filters(&mut self) -> Result<()> {
        let base = self.regs.read(false, 4)?;
        ensure!(
            self.pc == 0x1181_fc20
                && self.regs.read(true, 3)? == 0x1180_61f0
                && CHANNELS.iter().any(|channel| base == channel + 56 + 0xbc8)
                && self.regs.read(false, 11)? == base - 0xbc8,
            "unexpected channel filter entry"
        );
        self.clear_runs(
            base,
            &[
                (0x1182_07d0, 0x1182_07d8, 128, 0x0f0, 1, 0),
                (0x1181_fc56, 0x1181_fc66, 14, 0x210, 8, 0),
                (0x1181_fc74, 0x1181_fc8a, 3, 0x290, 8, 0),
                (0x1182_75fa, 0x1182_760c, 28, 0x2b0, 2, 0),
                (0x1181_fcca, 0x1181_fcd8, 7, 0x2f0, 8, 0),
                (0x1182_1a68, 0x1182_1a76, 7, 0x040, 8, 2),
                (0x1182_1a86, 0x1182_1a90, 2, 0x078, 2, 0),
                (0x1181_fd18, 0x1181_fd32, 3, 0x338, 8, 5),
                (0x1181_fd40, 0x1181_fd50, 3, 0x358, 8, 0),
            ],
        )?;
        self.until(0x1180_61f0)?;
        ensure!(
            self.memory.load(base + 12, 2)? == 2
                && self.memory.load(base + 0x3a, 2)? == self.memory.load(0x1182_a0f1, 1)?
                && self.memory.load(base + 0x200, 4)? == 0
                && self.memory.load(base + 0x204, 2)? == 0xce4
                && self.memory.load(base + 0x206, 1)? == 0,
            "incomplete DSP channel filter setup"
        );
        self.check_loop_entry()
    }

    // At 0x11826AE0 the low byte at 0x11835B48 selects the channel.
    // The next byte selects the history length for the shared bank.
    // Follow the guest's B4 argument and check the resulting descriptor
    // and all the stores, independent of the ARM startup input.
    pub(super) fn selected_channel(&mut self) -> Result<()> {
        let base = self.regs.read(false, 4)?;
        let sp = self.regs.read(true, 15)?;
        let selector = self.regs.read(true, 4)?;
        ensure!(
            self.pc == 0x1181_b6e0
                && self.regs.read(true, 3)? == 0x1180_6268
                && base == 0x1183_5b50
                && u64::from(selector) == self.memory.load(0x1183_5b49, 1)?
                && self.memory.load(0x1182_a0dd, 1)? == 0,
            "unsupported DSP shared filter configuration"
        );
        let count = match selector {
            0 => 90,
            1 => 256,
            _ => anyhow::bail!("unknown DSP shared filter selector {selector}"),
        };
        self.clear_runs(
            base,
            &[
                (0x1182_75ba, 0x1182_75cc, 71, 0x320, 4, 0),
                (0x1182_767a, 0x1182_768c, 51, 0x448, 2, 0),
                (0x1182_1a68, 0x1182_1a76, 7, 0x04c, 8, 2),
                (0x1182_1a86, 0x1182_1a90, 2, 0x084, 2, 0),
                (0x1182_07d0, 0x1182_07d8, count, 0x0fc, 1, 0),
                (0x1181_b74c, 0x1181_b75a, 14, 0x4b8, 8, 0),
                (0x1181_b76c, 0x1181_b782, 3, 0x538, 8, 0),
                (0x1181_b7c0, 0x1181_b7ce, 19, 0x558, 8, 2),
                (0x1182_75fa, 0x1182_760c, 28, 0x600, 2, 0),
                (0x1182_75fa, 0x1182_760c, 66, 0x640, 2, 0),
                (0x1182_1a68, 0x1182_1a76, 7, 0x25c, 8, 2),
                (0x1182_1a86, 0x1182_1a90, 2, 0x294, 2, 0),
                (0x1181_b81c, 0x1181_b832, 3, 0x6d0, 8, 4),
                (0x1181_b840, 0x1181_b84e, 3, 0x6f0, 8, 0),
            ],
        )?;
        self.until(0x1180_6268)?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && self.memory.load(base + 0x38, 1)? == 1
                && self.memory.load(base + 0x208, 2)? == u64::from(count)
                && self.memory.load(base + 0x218, 2)? == 2
                && self.memory.load(base + 0x248, 1)? == 1
                && self.memory.load(base + 0x30c, 4)? == 0,
            "incomplete DSP shared filter setup"
        );
        self.check_loop_entry()
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::source_one;
    use crate::dsp::reset::engine::Pins;
    use anyhow::{Context as _, Result};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn shared_filter_selector_sets_history_length_and_coefficients()
    -> Result<(), Box<dyn std::error::Error>> {
        const BASE: u32 = 0x1183_5b50;
        let mut before = source_one()?;
        let _post = before.start_probe(Pins::STOCK)?;
        for (selector, count, first, second) in [
            (0, 90, 0.055_f32, 0.0176_f32),
            (1, 256, 0.15_f32, 0.048_f32),
        ] {
            let mut cpu = before.clone();
            cpu.pc = 0x1182_6ae0;
            cpu.regs.write(false, 4, 0)?;
            cpu.regs.write(true, 3, 0x1180_6268)?;
            cpu.memory.store(BASE - 8, 2, selector << 8)?;
            // Prefill the longest history. The shorter loop must stop
            // exactly after 90 bytes, preserving the entire suffix.
            for i in 0..256 {
                cpu.memory.store(BASE + 0xfc + i, 1, 0xa5)?;
            }
            cpu.until(0x1181_b6e0)?;
            assert_eq!(u64::from(cpu.regs.read(true, 4)?), selector);
            cpu.selected_channel()?;
            assert_eq!(cpu.memory.load(BASE + 0x208, 2)?, u64::from(count));
            assert_eq!(
                cpu.bank::<2>(BASE + 0x1fc)?,
                [first.to_bits(), second.to_bits()]
            );
            for i in 0..256 {
                let expected = if i < count { 0 } else { 0xa5 };
                assert_eq!(cpu.memory.load(BASE + 0xfc + i, 1)?, expected, "byte {i}");
            }
        }
        let mut cpu = before;
        cpu.pc = 0x1181_b6e0;
        cpu.regs.write(false, 4, BASE)?;
        cpu.regs.write(true, 3, 0x1180_6268)?;
        cpu.regs.write(true, 4, 2)?;
        cpu.memory.store(BASE - 8, 2, 2 << 8)?;
        cpu.memory.store(0x1182_a0dd, 1, 0)?;
        let changes = cpu.memory.changes.len();
        let error = cpu
            .selected_channel()
            .err()
            .context("accepted unknown shared filter selector")?;
        assert!(
            error
                .to_string()
                .contains("unknown DSP shared filter selector"),
            "unexpected shared filter selector error: {error:#}"
        );
        assert_eq!(
            cpu.memory.changes.len(),
            changes,
            "unknown shared filter selector wrote"
        );
        Ok(())
    }
}
