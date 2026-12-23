// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Input processing when a startup configuration enables the filter.

use super::Cpu;
use anyhow::{Result, ensure};

impl Cpu {
    pub(super) fn processing(&mut self) -> Result<()> {
        // For each input sample, B1 holds the number of state pairs.
        // Each stage consumes five coefficients and updates two floats.
        ensure!(
            self.regs.read(true, 0)? == 24,
            "unexpected DSP sample count"
        );
        for left in (0..24).rev() {
            let count = self.regs.read(true, 1)?;
            ensure!(
                (1..=16).contains(&count),
                "unexpected DSP stage count {count}"
            );
            self.pipeline(
                0x1180_7828,
                8,
                count,
                &[
                    (0x1180_77c4, 0x2ce7),
                    (0x1180_77c6, 0x97c1),
                    (0x1180_77c8, 0x031d_8058),
                    (0x1180_77d2, 0x2c67),
                    (0x1180_77d4, 0x04a0_0fd8),
                ],
            )?;
            self.until(0x1180_7830)?;
            ensure!(
                self.regs.read(true, 0)? == left,
                "DSP input counter changed"
            );
            let next = if left == 0 { 0x1180_7854 } else { 0x1180_77c0 };
            self.until(next)?;
        }
        // Extract every third sample and scale the resulting eight.
        self.pipeline(
            0x1180_7870,
            1,
            8,
            &[(0x1180_7866, 0xac66), (0x1180_7868, 0x5eb7)],
        )?;
        self.until(0x1180_788a)?;
        self.pipeline(0x1180_78ac, 2, 4, &[])?;
        self.until(0x1182_0228)
    }
}
