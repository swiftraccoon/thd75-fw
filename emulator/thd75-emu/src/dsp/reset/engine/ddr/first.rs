// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Task 0 builds two pairs of signed Q15 tables from single-precision
//! angle accumulators. Follow the two delayed branches at the end of
//! each iteration, including the sine call overlapping the loop back.

use super::{Cpu, TABLES_RETURN, WORKER_RETURN};
use anyhow::{Result, ensure};

const TABLES: [u32; 4] = [0x1182_bb70, 0x1182_b370, 0x1182_bf70, 0x1182_b770];
const ROWS: u32 = 512;

impl Cpu {
    fn first_table(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        ensure!(self.pc == WORKER_RETURN, "expected DSP sine table call");
        ensure!(
            super::fetch(&self.memory.bytes, 0x1182_17c4)?.bits == 0x0294_9e02,
            "unknown DSP sine kernel"
        );
        let saved = self.regs;
        let sp = saved.read(true, 15)?;
        let start = self.memory.changes.len();
        self.issue()?;
        ensure!(
            sp == 0x1183_6650 && self.pc == 0xc203_6ba0 && self.regs.read(true, 3)? == 0xc203_5b00,
            "invalid DSP sine table call"
        );
        self.until(0xc203_6c00)?;
        let pushes = [4, 8, 8, 8, 8, 4]
            .into_iter()
            .zip((0..).step_by(8))
            .flat_map(|(width, off)| sp - off..sp - off + width);
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .map(|&(a, _)| a)
                .eq(pushes),
            "invalid DSP sine table prologue"
        );
        let rows = self.memory.changes.len();
        for row in 0..ROWS {
            ensure!(
                self.regs.read(true, 12)? == ROWS - row,
                "wrong DSP angle count"
            );
            for (thunk, function, link, next) in [
                (0xc203_73c0, 0x1182_17b4, 0xc203_6c08, 0xc203_6c20),
                (0xc203_73f0, 0x1182_1560, 0xc203_6c28, 0xc203_6c38),
                (0xc203_73c0, 0x1182_17b4, 0xc203_6c44, 0xc203_6c58),
                (0xc203_73f0, 0x1182_1560, 0xc203_6c64, 0xc203_6c90),
            ] {
                self.issue()?;
                ensure!(
                    self.pc == thunk && self.regs.read(true, 3)? == link,
                    "wrong DSP angle call"
                );
                self.until(function)?;
                self.until(link)?;
                self.until(next)?;
            }
            self.issue()?;
            let target = if row + 1 == ROWS {
                0xc203_6c94
            } else {
                0xc203_6c00
            };
            ensure!(self.pc == target, "invalid DSP sine loop branch");
        }
        self.until(0xc203_5b00)?;
        self.check_loop_entry()?;
        let addresses = (0..ROWS).flat_map(|row| {
            TABLES.into_iter().flat_map(move |base| {
                let ptr = base + row * 2;
                [ptr, ptr + 1]
            })
        });
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(rows)
                .map(|&(a, _)| a)
                .eq(addresses),
            "unexpected DSP sine table stores"
        );
        for reg in 10..=15 {
            ensure!(
                self.regs.read(false, reg)? == saved.read(false, reg)?
                    && self.regs.read(true, reg)? == saved.read(true, reg)?,
                "DSP sine table clobbered register {reg}"
            );
        }
        Ok(())
    }

    pub(in crate::dsp::reset::engine) fn table_setup(&mut self) -> Result<()> {
        self.first_table()?;
        self.second_table()?;
        ensure!(self.pc == TABLES_RETURN, "DSP table setup did not return");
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
    fn each_angle_matches_the_signed_q15_reference() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: WORKER_RETURN,
                stack: 0x1183_6650,
                ..Trace::default()
            },
        )?;
        cpu.first_table()?;
        let [sin, cos, fine_sin, fine_cos] = TABLES;
        for (sine, cosine, period) in [(sin, cos, ROWS), (fine_sin, fine_cos, ROWS * ROWS)] {
            for i in 0..ROWS {
                let angle = std::f64::consts::TAU * f64::from(i) / f64::from(period);
                for (base, v) in [(sine, angle.sin()), (cosine, angle.cos())] {
                    let addr = base + 2 * i;
                    let actual = u16::try_from(cpu.memory.load(addr, 2)?)?.cast_signed();
                    // Guest angle accumulation is f32. The final right
                    // shift rounds down and the positive peak clips.
                    let expected = 32768.0 * v;
                    assert!(
                        (f64::from(actual) - expected).abs() < 2.0,
                        "Q15 at {addr:#010x}: {actual} vs {expected}"
                    );
                }
            }
        }
        Ok(())
    }
}
