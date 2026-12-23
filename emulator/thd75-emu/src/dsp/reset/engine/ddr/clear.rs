// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The six SPLOOPD kernels in the first V1.03 DDR callback. Decode the
//! complete packet schedule before issuing each kernel. SPMASK selects
//! setup instructions that execute once alongside the first stores.

use super::super::{Cpu, Op};
use anyhow::{Result, ensure};

impl Cpu {
    // TI SPRUFE8B Table 7-4. With initiation intervals 1, 3 and 5 the
    // prolog adds four, two and one iterations respectively. MVC may
    // write ILC in the SPLOOPD packet itself.
    fn repeat_ddr<const N: usize>(&mut self, stores: [Op; N], end: Op) -> Result<()> {
        let (ilc, count) = match N {
            1 => (1, 5),
            3 => (507, 509),
            5 => (96, 97),
            _ => anyhow::bail!("unsupported DDR loop interval"),
        };
        ensure!(self.regs.ilc == ilc, "unexpected DSP DDR loop count");
        for _ in 1..count {
            for store in stores {
                self.shared_packet([store])?;
            }
        }
        self.pc = end.next;
        self.regs.ilc = 0;
        Ok(())
    }

    fn clear_ddr_records(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        self.check_budget(1 + 509 * 3)?;
        let mut take = self.loop_schedule();
        let _marker = take(0x0d67, true)?;
        let setup = [
            take(0x0626, true)?,
            take(0xdb6f, true)?,
            take(0x12c5, true)?,
            take(0x01bd_0940, true)?,
            take(0x03bd_01a0, false)?,
        ];
        let _mask = take(0x0017_0000, true)?;
        let base = take(0x01bd_0058, true)?;
        let offset = take(0x030d_01a0, true)?;
        let first = take(0x029c_7774, false)?;
        let _mask = take(0x2d66, true)?;
        let advance = take(0x15ae, true)?;
        let second = take(0x0298_7774, false)?;
        let _mask = take(0x2ce7, true)?;
        let save = take(0xa5c7, true)?;
        let argument = take(0x083d_0058, true)?;
        let third = take(0x028c_7774, false)?;
        let end = take(0x0003_4000, false)?;

        self.progress.compact += 1;
        self.shared_packet(setup)?;
        self.shared_packet([base, offset, first])?;
        self.shared_packet([advance, second])?;
        self.shared_packet([save, argument, third])?;
        self.repeat_ddr([first, second, third], end)
    }

    fn clear_ddr_header(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        self.check_budget(1 + 5)?;
        let (marker, setup, mask, argument, end) = match self.pc {
            0xc203_7f20 => (0x0003_a000, 0x0191_f078, 0x0007_0000, 0x0711_f078, 0x1c66),
            0xc203_7f46 => (0x0c67, 0x0730, 0x2c67, 0x0599_0058, 0x0003_4000),
            0xc203_7f68 => (0x0c67, 0xd230, 0x2ce7, 0x0510_d078, 0x1c66),
            _ => anyhow::bail!("unknown DSP DDR header loop"),
        };
        let mut take = self.loop_schedule();
        let marker = take(marker, true)?;
        let setup = take(setup, false)?;
        let _mask = take(mask, true)?;
        let save = (mask == 0x2ce7).then(|| take(0xb347, true)).transpose()?;
        let argument = take(argument, true)?;
        let store = take(0x028c_3774, false)?;
        let end = take(end, false)?;

        if marker.short {
            self.progress.compact += 1;
        } else {
            self.progress.wide += 1;
        }
        self.shared_packet([setup])?;
        self.shared_packet(save.into_iter().chain([argument, store]))?;
        self.repeat_ddr([store], end)
    }

    fn clear_ddr_bank(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        self.check_budget(1 + 97 * 5)?;
        let right = self.pc == 0xc203_7fd6;
        let mut take = self.loop_schedule();
        let _marker = take(0x0e67, true)?;
        let setup = if right {
            [
                Some(take(0x04a0_9ec0, true)?),
                Some(take(0xda6f, false)?),
                None,
            ]
        } else {
            [
                Some(take(0xda6f, true)?),
                Some(take(0x8406, true)?),
                Some(take(0x04a0_9ec0, false)?),
            ]
        };
        let _mask = take(0x2d67, true)?;
        let base = take(if right { 0x0246_4078 } else { 0x640e }, true)?;
        let offset = take(if right { 0x02a1_01a0 } else { 0x02a1_0058 }, true)?;
        let first = take(0x03a0_b774, false)?;
        let _mask = take(if right { 0x2d67 } else { 0x2d66 }, true)?;
        let advance = take(0x162e, true)?;
        let copy = right.then(|| take(0x01c6_4078, true)).transpose()?;
        let second = take(0x0394_b774, false)?;
        let _mask = take(0x2d66, true)?;
        let add = take(0x1dae, true)?;
        let third = take(0x0390_b774, false)?;
        let fourth = take(0x038c_b774, false)?;
        let tail = if right {
            let _mask = take(0x2ce7, true)?;
            Some([take(0xb887, true)?, take(0x0646_4078, true)?])
        } else {
            None
        };
        let fifth = take(0x03a4_b774, false)?;
        let end = take(0x1c66, false)?;

        self.progress.compact += 1;
        self.shared_packet(setup.into_iter().flatten())?;
        self.shared_packet([base, offset, first])?;
        self.shared_packet([Some(advance), copy, Some(second)].into_iter().flatten())?;
        self.shared_packet([add, third])?;
        self.shared_packet([fourth])?;
        self.shared_packet(tail.into_iter().flatten().chain([fifth]))?;
        self.repeat_ddr([first, second, third, fourth, fifth], end)
    }

    pub(super) fn clear_ddr(&mut self) -> Result<()> {
        let start = self.memory.changes.len();
        self.until(0xc203_7ed0)?;
        self.clear_ddr_records()?;
        for pc in [0xc203_7f20, 0xc203_7f46, 0xc203_7f68] {
            self.until(pc)?;
            self.clear_ddr_header()?;
        }
        for pc in [0xc203_7f92, 0xc203_7fd6] {
            self.until(pc)?;
            self.clear_ddr_bank()?;
        }
        // After saving B13 and A10..A15 on the stack, the worker first
        // zeroes two halfwords, then interleaves stores to six regions.
        let zeroes = [
            (0xc203_0000, 4),
            (0xc203_1fe0, 509 * 24),
            (0xc203_4f98, 40),
            (0xc203_0010, 40),
            (0xc203_0ff8, 40),
            (0xc203_0038, 97 * 40),
            (0xc203_1020, 97 * 40),
        ]
        .into_iter()
        .flat_map(|(address, len)| address..address + len)
        .map(|a| (a, 0));
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start + 28)
                .copied()
                .eq(zeroes),
            "invalid DSP DDR clear"
        );
        Ok(())
    }
}
