// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The EDMA link selects one of two input buffers. Compare each DSP
//! store with a separate reading of the corresponding input word.

use super::Cpu;
use crate::dsp::reset::engine::post::word;
use anyhow::{Result, ensure};

const POINTERS: u32 = 0x1182_d1b8;
const FIRST: u32 = 0x1182_cdf8;
const STRIDE: u32 = 24 * 4;

impl Cpu {
    pub(super) fn check_outputs(&self) -> Result<()> {
        for i in 0..10 {
            ensure!(
                word(&self.memory, POINTERS + i * 4)? == FIRST + i * STRIDE,
                "invalid DSP output pointer {i}"
            );
        }
        Ok(())
    }

    pub(super) fn split_samples(&mut self, link: u16) -> Result<u32> {
        self.until(0x1182_22a0)?;
        let high = link == 0x4400;
        ensure!(
            self.regs.read(false, 4)? == POINTERS && self.regs.read(true, 4)? == u32::from(high),
            "DSP buffer selection disagrees with EDMA link"
        );
        let source = if high { 0x1182_cbb8 } else { 0x1182_c978 };
        let start = self.memory.changes.len();
        self.until(if high { 0x1182_2340 } else { 0x1182_22d4 })?;
        ensure!(
            self.regs.read(true, 16)?.checked_add(24) == Some(source),
            "wrong DSP input base"
        );
        self.until(0x1181_4bd4)?;
        ensure!(
            self.regs.read(true, 16)? == source + 23 * 24,
            "wrong final DSP input row"
        );
        let mut writes = self.memory.changes.iter().skip(start).copied();
        for row in 0..24 {
            for (column, lane) in (0..).zip([0, 2, 4, 1, 3, 5]) {
                let input = source + 4 * (row * 6 + column);
                let output = FIRST + lane * STRIDE + row * 4;
                let bytes = word(&self.memory, input)?.to_le_bytes();
                ensure!(
                    writes.by_ref().take(4).eq((output..).zip(bytes)),
                    "incorrect DSP sample store at row {row} lane {lane}"
                );
            }
        }
        ensure!(writes.next().is_none(), "unexpected DSP sample writes");
        Ok(source)
    }
}
