// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Build the 18 × 40 cosine table on task 0. The first 40 calls to
//! 0x11821560 produce the window on the stack. The other 680 combine
//! that window with the remaining rows of cosines.

use super::Cpu;
use anyhow::{Result, ensure};

const TABLE: u32 = 0x1182_a7e8;
const COLUMNS: u32 = 40;
const ROWS: u32 = 18;

impl Cpu {
    // SPLOOPD 2 loads one pair every other cycle. The two MPYSP
    // stages use a shared multiplier and keep each product rounded.
    // SPMASK executes the constants and destination setup only once.
    fn window_pairs(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let mut take = self.loop_schedule();
        let _start = take(0x0ce7, true)?;
        let setup = [take(0xdaef, true)?, take(0x03bd_1058, false)?];
        let load = take(0x1dec, false)?;
        let _nop = take(0x0c6e, false)?;
        let _mask = take(0x0023_0000, true)?;
        let factor_low = take(0x028e_dcaa, false)?;
        let _mask = take(0x0027_0000, true)?;
        let half = take(0x0438_0fd8, true)?;
        let factor_high = take(0x029e_a6ea, false)?;
        let _nop = take(0x0c6e, false)?;
        let _mask = take(0x2c67, true)?;
        let even = take(0x02a0_de02, true)?;
        let factor = take(0x0314_1fd8, false)?;
        let odd = take(0x019d_1e00, false)?;
        let _nop = take(0x0000_4000, false)?;
        let scale_even = take(0x0218_be02, false)?;
        let scale_odd = take(0x028c_ce00, false)?;
        let _nop = take(0x2c6e, false)?;
        let _mask = take(0x2e66, true)?;
        let base_low = take(0x0453_f42a, false)?;
        let _mask = take(0x2e66, true)?;
        let pack = take(0x9246, true)?;
        let base_high = take(0x0408_c16a, false)?;
        let _kernel = take(0x0003_4000, true)?;
        let store = take(0x0220_37c4, false)?;
        let row = take(0x0504_a358, true)?;
        let multiplier = take(0x0698_06a0, false)?;
        let _drain = take(0x0001_0000, false)?;
        let end = take(0x0000_8000, false)?;

        // SPLOOPD adds two iterations to ILC at II=2. SPKERNEL 0,0
        // overlaps row setup and NOP 9, NOP 5 with the pipeline drain.
        let cycles = COLUMNS + 15;
        self.check_budget(1 + cycles)?;
        self.shared_packet(setup)?;
        ensure!(
            self.regs.ilc == COLUMNS / 2 - 2,
            "unexpected DSP window size"
        );
        self.progress.compact += 4; // SPLOOPD and three compact NOPs
        self.progress.wide += 3; // NOP 3, NOP 9, NOP 5
        let stages = [
            (0, load),
            (5, even),
            (6, odd),
            (10, scale_even),
            (11, scale_odd),
            (15, pack),
            (16, store),
        ];
        for cycle in 0..cycles {
            let active = stages.iter().filter_map(|&(start, op)| {
                ((start..start + COLUMNS).contains(&cycle) && (cycle - start).is_multiple_of(2))
                    .then_some(op)
            });
            let once: &[_] = match cycle {
                2 => &[factor_low],
                3 => &[half, factor_high],
                5 => &[factor],
                14 => &[base_low],
                15 => &[base_high],
                COLUMNS => &[row, multiplier],
                _ => &[],
            };
            self.shared_packet(active.chain(once.iter().copied()))?;
        }
        self.regs.ilc = 0;
        self.pc = end.next;
        self.check_loop_entry()
    }

    pub(in crate::dsp::reset::engine) fn second_table(&mut self) -> Result<()> {
        ensure!(self.pc == 0xc203_5b00, "expected DSP cosine table call");
        self.check_loop_entry()?;
        let saved = self.regs;
        let sp = saved.read(true, 15)?;
        ensure!(sp == 0x1183_6650, "unexpected DSP cosine table stack");
        let start = self.memory.changes.len();
        self.issue()?;
        ensure!(
            self.pc == 0xc203_6420 && self.regs.read(true, 3)? == 0xc203_5b04,
            "invalid DSP cosine table call"
        );
        self.until(0xc203_6490)?;
        // Five pushes reserve 40 bytes, of which 32 are saved registers.
        // Forty window values occupy the 160 bytes just below that area.
        let window = sp - 40 - 4 * COLUMNS;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start + 32)
                .map(|&(a, _)| a)
                .eq(window..sp - 40),
            "unexpected DSP window stores"
        );
        let table_start = self.memory.changes.len();
        self.window_pairs()?;
        self.until(0xc203_5b04)?;
        self.check_loop_entry()?;
        for reg in 10..=15 {
            ensure!(
                self.regs.read(false, reg)? == saved.read(false, reg)?
                    && self.regs.read(true, reg)? == saved.read(true, reg)?,
                "DSP cosine table clobbered register {reg}"
            );
        }
        let table_bytes = ROWS * COLUMNS * 4;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(table_start)
                .map(|&(address, _)| address)
                .eq(TABLE..TABLE + table_bytes),
            "unexpected DSP cosine table stores"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn cosine_rows_match_the_window_and_reject_damaged_scaling()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                stack: 0x1183_6650,
                target: 0xc203_5b00,
                ..Trace::default()
            },
        )?;
        let mut damaged = cpu.clone();
        cpu.second_table()?;
        assert_eq!(cpu.pc, 0xc203_5b04);
        let bytes = cpu
            .memory
            .bytes
            .get(0x2a7e8..0x2b328)
            .context("missing cosine table")?;
        assert_eq!(
            crate::images::digest(bytes),
            "4aea4da5c7367aa0b345f4c4f8119ae76d4a840bed2d1f34cbdf755651912079"
        );
        // Compare with a direct f64 expression. The guest accumulates
        // angles in f32 and uses its own polynomial for each cosine.
        let factor = f64::from(f32::from_bits(0x3d4d_1db9));
        for row in 0..ROWS {
            for column in 0..COLUMNS {
                let angle = f64::from(column) * std::f64::consts::PI / f64::from(COLUMNS);
                let window = 0.5_f64.mul_add(angle.cos(), 0.5);
                let scale = if row == 0 { 0.5 } else { 1.0 };
                let expected = window * (2.0 * angle * f64::from(row)).cos() * scale * factor;
                let addr = TABLE + (row * COLUMNS + column) * 4;
                let actual = f64::from(f32::from_bits(super::super::word(&cpu.memory, addr)?));
                assert!(
                    (actual - expected).abs() < 4e-7,
                    "{row}/{column} {actual} vs {expected}"
                );
            }
        }
        *damaged
            .memory
            .bytes
            .get_mut(0x964cc)
            .context("missing scaling instruction")? = 0;
        assert!(damaged.second_table().is_err());
        Ok(())
    }
}
