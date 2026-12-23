// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The EDMA link selects one of two input buffers. Compare each DSP
//! store with a separate reading of the corresponding input word.

use super::Cpu;
use crate::dsp::reset::engine::post::word;
use anyhow::{Result, ensure};

// Byte address of the ten-entry output row pointer table.
const POINTERS: u32 = 0x1182_d1b8;
// Byte address of the first 24-word output row.
const FIRST: u32 = 0x1182_cdf8;
// Byte stride between consecutive 24-word output rows.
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
        ensure!(matches!(link, 0x4400 | 0x4420), "invalid DSP RX link");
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

impl Cpu {
    // The stock branch selects two banks each of 24 four-word
    // transmit rows and 24 six-word receive rows. Each iteration
    // covers 32 bytes, in two pairs of parallel doubleword stores.
    pub(in crate::dsp::reset::engine) fn clear_frames(&mut self) -> Result<()> {
        let writes = self.memory.changes.len();
        self.until(0xc203_5c34)?;
        let mode = u8::try_from(self.memory.load(0x1182_9d52, 1)?)?;
        ensure!(
            self.regs.read(false, 3)? == u32::from(mode),
            "incorrect DSP mode"
        );
        self.until(if mode == 1 { 0xc203_5c68 } else { 0xc203_5cb0 })?;
        ensure!(
            self.memory.changes.len() == writes + 1
                && self.memory.changes.last() == Some(&(0x1183_ebaa, mode)),
            "invalid DSP buffer mode store"
        );
        if mode == 1 {
            let start = self.memory.changes.len();
            self.pipeline(
                0xc203_5c82,
                1,
                8,
                &[(0xc203_5c70, 0xac66), (0xc203_5c74, 0x0280_543e)],
            )?;
            self.setup_extra_pins()?;
            let expected = [(0x1183_eb75, 0), (0x1183_eb74, 0)]
                .into_iter()
                .chain((0x1182_c370..0x1182_c3b0).map(|a| (a, 0xff)))
                .chain([(0x1183_eba9, 0), (0x1183_eba8, 0), (0x1183_eb74, 1)]);
            ensure!(
                self.memory.changes.iter().skip(start).copied().eq(expected),
                "invalid DSP mode 1 stores"
            );
        }
        for (base, rows, marker, mask, add, end) in [
            (
                0x1182_c678,
                24,
                0xc203_5cb0,
                0xc203_5cc0,
                0xc203_5ccc,
                0xc203_5cda,
            ),
            (
                0x1182_c978,
                36,
                0xc203_5cf0,
                0xc203_5cf8,
                0xc203_5d08,
                0xc203_5d16,
            ),
        ] {
            self.until(marker)?;
            let start = self.memory.changes.len();
            self.pipeline(
                end,
                2,
                rows,
                &[(mask, 0x2de6), (mask + 2, 0x0771), (add, 0x0180_0c50)],
            )?;
            let expected = (0..rows).flat_map(|row| {
                [16, 0, 8, 24].into_iter().flat_map(move |offset| {
                    let address = base + 32 * row + offset;
                    (address..address + 8).map(|a| (a, 0))
                })
            });
            ensure!(
                self.memory.changes.iter().skip(start).copied().eq(expected),
                "invalid DSP frame clears at {base:#010x}"
            );
        }
        self.until(0xc203_7430)?;
        self.check_outputs()
    }
}
