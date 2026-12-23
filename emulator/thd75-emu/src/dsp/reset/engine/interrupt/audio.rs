// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Task 0 filter setup beginning at the call to 0xC2035060.

mod input;
mod loopback;

use super::{Cpu, word};
use anyhow::{Result, ensure};

impl Cpu {
    pub(super) fn init_audio(&mut self) -> Result<()> {
        ensure!(self.pc == 0xc203_5b90, "missing audio setup call");
        let saved = self.regs;
        self.issue()?;
        ensure!(
            self.pc == 0xc203_5060 && self.regs.read(true, 3)? == 0xc203_5b94,
            "wrong DSP filter initializer"
        );
        self.until(0x1181_f040)?;
        ensure!(
            word(&self.memory, 0x1183_3684)? == 0x1183_3db0
                && word(&self.memory, 0x1183_3688)? == 0x1183_4030
                && word(&self.memory, 0x1183_368c)? == 0x0050_0008,
            "incorrect FIR descriptor"
        );
        self.equalizer()?;
        self.until(0x1182_45ca)?;
        self.level_curve()?;
        self.until(0xc203_53ba)?;
        self.clear_audio_records()?;
        self.until(0x1181_c0e0)?;
        self.until(0xc203_548c)?;
        self.audio_filters()?;
        self.until(0xc203_550a)?;
        self.clear_audio_frames()?;
        self.until(0xc203_5b94)?;
        for reg in 10..=15 {
            ensure!(
                self.regs.read(false, reg)? == saved.read(false, reg)?
                    && self.regs.read(true, reg)? == saved.read(true, reg)?,
                "DSP filter clobbered register {reg}"
            );
        }
        self.check_loop_entry()
    }

    // 0x118245C0 evaluates a sixth-degree polynomial. SPLOOPD 8
    // initiates a pair of coefficients every eight cycles. The final
    // sum overlaps the next pair's products. Inputs and coefficients
    // are read by the firmware instructions themselves.
    fn level_curve(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        self.check_budget(1 + 31)?;
        let mut take = self.loop_schedule();
        let _marker = take(0x0fe7, true)?;
        let setup = [take(0xda6f, true)?, take(0x95d1, false)?];
        let _mask = take(0x2ce6, true)?;
        let base = take(0xd247, true)?;
        let load = take(0x0494_37a6, false)?;
        let _mask = take(0x2ce6, true)?;
        let x = take(0xf247, false)?;
        let power = take(0x0318_ee02, false)?;
        let _mask = take(0x0043_0000, true)?;
        let constant = take(0x020c_0264, false)?;
        let _nop = take(0, false)?;
        let first = take(0x0220_ce02, false)?;
        let advance = take(0x0318_ee02, false)?;
        let second = take(0x0224_ce02, false)?;
        let _nop = take(0x2000, false)?;
        let sum = take(0x0190_9218, false)?;
        let _nop = take(0x2c6e, false)?;
        let _nop = take(0x0c6e, false)?;
        let _end = take(0x0003_4000, true)?;
        let last = take(0x0210_7218, false)?;
        self.shared_packet(setup)?;
        ensure!(self.regs.ilc == 2, "wrong DSP level curve length");
        self.progress.compact += 3;
        self.progress.wide += 2;
        let stages = [
            (0, load),
            (2, power),
            (5, first),
            (6, advance),
            (7, second),
            (10, sum),
            (14, last),
        ];
        for cycle in 0_u32..31 {
            let active = stages.iter().filter_map(|&(start, op)| {
                let delay = cycle.checked_sub(start)?;
                (delay % 8 == 0 && delay < 24).then_some(op)
            });
            let once = match cycle {
                0 => Some(base),
                1 => Some(x),
                3 => Some(constant),
                _ => None,
            };
            self.shared_packet(once.into_iter().chain(active))?;
        }
        self.regs.ilc = 0;
        self.pc = last.next;
        Ok(())
    }

    // SPLOOPD 3. Three independent nonaligned store streams cover
    // 2,000 records of 24 bytes each. The first two stores also
    // initialize the third stream via SPMASK.
    fn clear_audio_records(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let first = self.memory.changes.len();
        self.pipeline(
            0xc203_53e2,
            3,
            2000,
            &[
                (0xc203_53c8, 0x2c67),
                (0xc203_53ca, 0x72c6),
                (0xc203_53d0, 0x2d66),
                (0xc203_53d2, 0x15ae),
            ],
        )?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .copied()
                .eq((0xc3d3_0000..0xc3d3_bb80).map(|a| (a, 0))),
            "incorrect DSP audio records"
        );
        Ok(())
    }

    // SPLOOPD 5. After one byte store in the setup packet, the five
    // unaligned stores fill each 40-byte frame in descending order.
    fn clear_audio_frames(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let first = self.memory.changes.len();
        let flag = self.regs.read(false, 7)?.wrapping_add(10);
        self.pipeline(0xc203_552e, 5, 1600, &[])?;
        let frames = (0xc3d2_0000..0xc3d2_fa00).step_by(40).flat_map(|base| {
            [32, 24, 16, 8, 0]
                .into_iter()
                .flat_map(move |offset| (base + offset..base + offset + 8).map(|a| (a, 0)))
        });
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .copied()
                .eq(std::iter::once((flag, 0)).chain(frames)),
            "incorrect DSP audio frames"
        );
        Ok(())
    }

    // Three paired store loops write interleaved filter records.
    // In each prologue SPMASK keeps the pointer setup and flag stores
    // out of later iterations. The 7-byte fill uses two byte lanes.
    fn audio_filters(&mut self) -> Result<()> {
        self.until(0xc203_6ff8)?;
        self.pipeline(
            0xc203_7018,
            2,
            8,
            &[
                (0xc203_7006, 0x6ce6),
                (0xc203_7008, 0x9247),
                (0xc203_700c, 0x04a0_0234),
            ],
        )?;
        self.until(0xc203_7094)?;
        self.pipeline(
            0xc203_70ba,
            2,
            4,
            &[
                (0xc203_70a8, 0x6ce6),
                (0xc203_70aa, 0x9247),
                (0xc203_70ac, 0x0390_9ab0),
            ],
        )?;
        self.until(0xc203_70cc)?;
        self.pipeline(0xc203_70da, 1, 7, &[])?;
        self.until(0xc203_7258)?;
        self.pipeline(
            0xc203_7284,
            2,
            10,
            &[
                (0xc203_726c, 0x6c66),
                (0xc203_7270, 0x04a0_2234),
                (0xc203_7276, 0x2c67),
                (0xc203_7278, 0x31c6),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;

    #[test]
    fn external_audio_clears_are_write_only_and_scoped_to_the_issuing_loop()
    -> Result<(), Box<dyn std::error::Error>> {
        for (target, base, limit, other) in [
            (0xc203_53ba, 0xc3d3_0000, 0xc3d3_bb80, 0xc3d2_0000),
            (0xc203_550a, 0xc3d2_0000, 0xc3d2_fa00, 0xc3d3_0000),
        ] {
            let mut cpu = Cpu::start(
                &[],
                &Trace {
                    target,
                    ..Trace::default()
                },
            )?;
            for (address, width, value) in [
                (base, 4, 0),
                (base, 8, 1),
                (base + 1, 8, 0),
                (limit, 8, 0),
                (other, 8, 0),
            ] {
                assert!(
                    cpu.write_data(address, width, value).is_err(),
                    "unexpected audio write at {address:#010x}"
                );
            }
            assert!(cpu.memory.changes.is_empty(), "failed write reached RAM");
            cpu.write_data(base, 8, 0)?;
            cpu.write_data(limit - 8, 8, 0)?;
            assert_eq!(cpu.memory.changes.len(), 16);
            assert!(
                cpu.read_data(base, 8).is_err(),
                "uncaptured DDR should remain unreadable"
            );
            cpu.pc = target + 2;
            assert!(
                cpu.write_data(base, 8, 0).is_err(),
                "unrelated code cleared audio RAM"
            );
        }
        Ok(())
    }
}
