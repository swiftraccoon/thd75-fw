// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Interleave the four existing output lanes into the selected transmit
//! buffer. This checks the DSP stores independently of audio processing.

use super::{Cpu, word};
use anyhow::{Result, ensure};

// Byte address of the ten-entry output lane pointer table.
const TABLE: u32 = 0x1182_d1b8;
// Number of 16-byte transmit rows in each output bank.
const ROWS: u32 = 24;
// Return PC after the interleaved output stores.
const RETURN: u32 = 0x1181_4d4c;

impl Cpu {
    // Both branches use SPLOOPD 3. The two load pairs start at cycles
    // 0 and 2, their stores at 7. SPMASK sets the output pointers once
    // at cycle 5. Drain the last pair before following the return link.
    fn interleave_output(&mut self, high: bool) -> Result<()> {
        self.check_loop_entry()?;
        let mut take = self.loop_schedule();
        let _marker = take(if high { 0x0d67 } else { 0x0103_a000 }, true)?;
        let count = take(if high { 0xdaef } else { 0x068c_13a2 }, false)?;
        let first = [take(0x0490_36e6, true)?, take(0x0d5c, false)?];
        let _first_nop = take(0x0c6e, false)?;
        let second = [take(0x0418_36e6, true)?, take(0x0dcc, false)?];
        let _delay = take(0x2c6e, false)?;
        let _mask = take(if high { 0x2ce7 } else { 0x2c67 }, true)?;
        let base = take(if high { 0xb1c7 } else { 0x16b0 }, high)?;
        let offset = if high {
            Some(take(0x018d_0058, false)?)
        } else {
            None
        };
        let _nop = take(if high { 0 } else { 0x0c6e }, false)?;
        let _kernel = take(if high { 0x0003_4000 } else { 0x1c66 }, true)?;
        let low_pair = take(0x0414_57c6, true)?;
        let high_pair = take(0x020c_5744, false)?;
        let cycles = (ROWS - 1) * 3 + 8;
        self.check_budget(1 + cycles)?;
        self.shared_packet([count])?;
        // SPRUFE8B Table 7-4 adds two iterations for SPLOOPD at II=3.
        ensure!(self.regs.ilc == ROWS - 2, "wrong DSP output loop count");
        let rows = self.regs.ilc + 2;
        if high {
            self.progress.compact += 1;
        } else {
            self.progress.wide += 1;
        }
        for cycle in 0..cycles {
            let active = |start| {
                (start..start + 3 * rows).contains(&cycle) && (cycle - start).is_multiple_of(3)
            };
            if active(0) {
                self.shared_packet(first)?;
            } else if cycle == 5 {
                self.shared_packet(second.into_iter().chain([base]).chain(offset))?;
            } else if active(2) {
                self.shared_packet(second)?;
            } else if active(7) {
                self.shared_packet([low_pair, high_pair])?;
            } else {
                self.shared_packet([])?;
            }
        }
        self.regs.ilc = 0;
        self.pc = high_pair.next;
        Ok(())
    }

    pub(super) fn output_frame(&mut self) -> Result<u32> {
        let select = self.regs.read(true, 4)?;
        ensure!(
            self.pc == 0x1181_8e80
                && self.regs.read(false, 4)? == TABLE
                && select <= 1
                && self.regs.read(true, 3)? == RETURN,
            "invalid DSP output arguments or link"
        );
        self.check_outputs()?;
        let high = select == 1;
        let target = if high { 0x1182_c7f8 } else { 0x1182_c678 };
        let start = self.memory.changes.len();
        self.until(if high { 0x1181_90c4 } else { 0x1181_8fa4 })?;
        self.interleave_output(high)?;
        self.issue()?; // BNOP B3,5
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(self.pc == RETURN, "DSP output did not return");
        let mut writes = self.memory.changes.iter().skip(start).copied();
        for row in 0..ROWS {
            for (column, lane) in (0..).zip([6, 8, 7, 9]) {
                let pointer = word(&self.memory, TABLE + lane * 4)?;
                let bytes = word(&self.memory, pointer + row * 4)?.to_le_bytes();
                let output = target + row * 16 + column * 4;
                ensure!(
                    writes.by_ref().take(4).eq((output..).zip(bytes)),
                    "incorrect DSP output at row {row} lane {lane}"
                );
            }
        }
        ensure!(writes.next().is_none(), "unexpected DSP output stores");
        Ok(target)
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
    fn interleaves_tagged_output_lanes_and_rejects_damaged_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let trace = Trace {
            target: 0x1181_8e80,
            link: RETURN,
            table: TABLE,
            ..Trace::default()
        };
        let mut base = Cpu::start(&data, &trace)?;
        for lane in 0..10 {
            let pointer = 0x1182_cdf8 + lane * 96;
            base.memory.store(TABLE + lane * 4, 4, u64::from(pointer))?;
            for row in 0..ROWS {
                base.memory
                    .store(pointer + row * 4, 4, u64::from(lane << 24 | row))?;
            }
        }
        base.memory.changes.clear();
        for (select, target, store) in
            [(0, 0x1182_c678, 0x1181_8fc8), (1, 0x1182_c7f8, 0x1181_90f0)]
        {
            let mut cpu = base.clone();
            cpu.regs.write(true, 4, select)?;
            let mut damaged = cpu.clone();
            damaged.memory.store(store, 4, 0)?;
            assert!(
                damaged.output_frame().is_err(),
                "accepted missing store at {store:#010x}"
            );
            assert!(
                damaged
                    .memory
                    .changes
                    .iter()
                    .all(|&(a, _)| !(target..target + 384).contains(&a)),
                "partial output before schedule validation"
            );
            assert_eq!(cpu.output_frame()?, target);
            assert_eq!(cpu.pc, RETURN);
            assert_eq!(cpu.memory.changes.len(), 384);
            for (word_index, channel) in (0..).zip([6, 8, 7, 9].into_iter().cycle()).take(96) {
                assert_eq!(
                    word(&cpu.memory, target + word_index * 4)?,
                    (channel << 24) | (word_index / 4)
                );
            }
        }
        Ok(())
    }
}
