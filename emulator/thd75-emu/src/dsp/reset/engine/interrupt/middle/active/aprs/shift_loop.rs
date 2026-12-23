// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Bit-shift loop at 0x80008100.
//!
//! The guest sets B5 = 7 at 0x80008100, enters SPLOOPD II=7 at
//! 0x80008102, and runs eight iterations. Three SPMASK instructions
//! merge one-time setup into the pipeline: D1,L1 at 0x810a, S1 at
//! 0x8114 and L2 at 0x813a. The masked instructions are selected by
//! those unit masks and the TI SPRUFE8B unit selection of each opcode.

use super::super::super::ScheduledOp;
use super::Cpu;
use crate::dsp::reset::packet::fetch;
use anyhow::{Context as _, Result, ensure};

// SPLOOPD entry PC, end PC after the final store, iteration interval,
// and the V1.03 B5 + 1 iteration count.
const ENTRY: u32 = 0x8000_8102;
const END: u32 = 0x8000_818c;
const STEP: u32 = 7;
const COUNT: u32 = 8;

// The SPLOOPD marker, its parallel setup packet, the body through the
// parallel SPKERNEL, and the final store. The next entry's PC is the
// expected next PC.
const SCHEDULE: &[ScheduledOp] = &[
    ScheduledOp {
        pc: 0x8000_8102,
        bits: 0x0f67,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8104,
        bits: 0x01a0_8058,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8108,
        bits: 0xdaef,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_810a,
        bits: 0x6c67,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_810c,
        bits: 0x07a6,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_810e,
        bits: 0xc34a,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8110,
        bits: 0x028c_0216,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8114,
        bits: 0x0013_0000,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8118,
        bits: 0x0190_31a0,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8120,
        bits: 0x04a0_21a2,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8124,
        bits: 0x089c_e0d8,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8128,
        bits: 0x0496_29e0,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_812c,
        bits: 0x0020_9ad8,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8130,
        bits: 0xc80c_0204,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8134,
        bits: 0x08a4_2f58,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8138,
        bits: 0x0b67,
        short: true,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_813a,
        bits: 0x2ce6,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8140,
        bits: 0x03a0_905a,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8144,
        bits: 0x04c7_1808,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8148,
        bits: 0x26c1,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_814a,
        bits: 0x486f,
        short: true,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_814c,
        bits: 0x0245_3d82,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8150,
        bits: 0x0211_2ff8,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8154,
        bits: 0xc000_2042,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8158,
        bits: 0x3293_180a,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8160,
        bits: 0x321c_02b6,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8164,
        bits: 0x3311_2908,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8168,
        bits: 0x039c_2058,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_816c,
        bits: 0xc400_a35a,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8170,
        bits: 0x3320_0274,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8174,
        bits: 0xd413_180a,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8178,
        bits: 0xc20c_1fda,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_817c,
        bits: 0xd320_08f2,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8180,
        bits: 0x04c0_21a0,
        short: false,
        parallel: false,
    },
    ScheduledOp {
        pc: 0x8000_8184,
        bits: 0x0003_4000,
        short: false,
        parallel: true,
    },
    ScheduledOp {
        pc: 0x8000_8188,
        bits: 0xc490_02d4,
        short: false,
        parallel: false,
    },
];

// SPMASK markers and the instructions they mask, in schedule order.
// TI SPRUFE8B §7.5.3 masks only instructions in the same execute packet
// whose functional unit is named in the unitmask. The compact SPMASK at
// 0x810a (Figure H-8) selects D1 (bit 14) and L1 (bit 0); its packet
// holds MVK.L .L1 at 0x810c and LDBU .D1 at 0x8110. TI LDB(U) encodes
// y = 0 for .D1 and s = 1 for the B register file, matching B5. The
// wide SPMASK at 0x8114 selects S1 (bit 20) for ADD .S1 at 0x8118. The
// compact SPMASK at 0x813a selects L2 (bit 7) for ADD .L2 at 0x8140.
// The same packets also carry unmasked S1 at 0x810e, S2 at 0x8120,
// L1 at 0x8124 and S1 at 0x8144.
const MASKED: &[(u32, u32)] = &[
    (0x8000_810a, 0x6c67),
    (0x8000_810c, 0x07a6),
    (0x8000_8110, 0x028c_0216),
    (0x8000_8114, 0x0013_0000),
    (0x8000_8118, 0x0190_31a0),
    (0x8000_813a, 0x2ce6),
    (0x8000_8140, 0x03a0_905a),
];

impl Cpu {
    /// Execute the APRS bit-shift software pipeline at 0x80008102.
    pub(in crate::dsp::reset::engine::interrupt::middle::active) fn aprs_shift_loop(
        &mut self,
    ) -> Result<()> {
        ensure!(self.pc == ENTRY, "unexpected DSP APRS shift loop entry");
        let count = self
            .regs
            .read(true, 5)?
            .checked_add(1)
            .context("DSP APRS shift loop count overflow")?;
        // V1.03 sets B5 = 7 at 0x80008100, so the loop runs eight times.
        ensure!(
            count == COUNT,
            "unexpected DSP APRS shift loop count {count}"
        );
        for (index, entry) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, entry.pc)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |next| next.pc);
            ensure!(
                op.pc == entry.pc
                    && op.bits == entry.bits
                    && op.short == entry.short
                    && op.parallel == entry.parallel
                    && op.next == next,
                "unexpected DSP APRS shift op at {:#010x}",
                entry.pc
            );
        }
        self.pipeline(END, STEP, count, MASKED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use std::{env, path::PathBuf};

    fn sections(target: u32) -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        Cpu::start(
            &data,
            &Trace {
                target,
                ..Trace::default()
            },
        )
    }

    fn setup(b5: u32, b8: u32, b4: u32, a8: u32) -> Result<Cpu> {
        let mut cpu = sections(ENTRY)?;
        cpu.regs.write(false, 5, 0x00f0)?;
        cpu.regs.write(false, 6, 0)?;
        cpu.regs.write(false, 7, 0)?;
        cpu.regs.write(false, 8, a8)?;
        cpu.regs.write(false, 16, 0)?;
        cpu.regs.write(true, 4, b4)?;
        cpu.regs.write(true, 5, b5)?;
        cpu.regs.write(true, 8, b8)?;
        cpu.regs.write(true, 0, 0)?;
        cpu.memory.store(a8 + 4, 1, 0x5a)?;
        cpu.memory.store(b4 + 1, 1, 0xa5)?;
        Ok(cpu)
    }

    #[test]
    fn masked_setup_matches_ti_spmask_units() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(&[0; 32], &Trace::default())?;
        cpu.memory.store(0x8000_810a, 2, 0x6c67)?;
        cpu.memory.store(0x8000_811c, 4, 0xe080_0020)?;
        let mask = fetch(&cpu.memory.bytes, 0x8000_810a)?;
        assert_eq!(mask.bits, 0x6c67, "compact SPMASK D1,L1");
        assert!(mask.short && mask.parallel, "compact SPMASK flags");
        assert_eq!(
            MASKED,
            &[
                (0x8000_810a, 0x6c67),
                (0x8000_810c, 0x07a6),
                (0x8000_8110, 0x028c_0216),
                (0x8000_8114, 0x0013_0000),
                (0x8000_8118, 0x0190_31a0),
                (0x8000_813a, 0x2ce6),
                (0x8000_8140, 0x03a0_905a),
            ],
            "SPMASK markers and selected instructions"
        );
        assert_eq!(0x6c67 & 0x4001, 0x4001, "compact SPMASK D1,L1");
        assert_eq!(0x0013_0000 & (1 << 20), 1 << 20, "wide SPMASK S1");
        assert_eq!(0x2ce6 & (1 << 7), 1 << 7, "compact SPMASK L2");
        assert_eq!(0x028c_0216 & (1 << 7), 0, "LDBU y=0 selects .D1");
        assert_eq!(0x028c_0216 & (1 << 1), 1 << 1, "LDBU s=1 selects B5");
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_shift_loop_masks_match_spmask_units() -> Result<(), Box<dyn std::error::Error>> {
        let base = 0x1183_0000;
        // Four-iteration diagnostic probe through the raw pipeline; the
        // production entry point accepts only the V1.03 B5 = 7 count.
        let mut cpu = setup(3, 0, base + 0x2000, base + 0x1000)?;
        cpu.pipeline(END, STEP, 4, MASKED)?;
        assert_eq!(cpu.pc, END, "shift loop end");
        assert_eq!(cpu.regs.read(true, 9)?, 4, "B9 repeats ADDK .S2");
        assert_eq!(cpu.regs.read(true, 8)?, 4, "B8 repeats");
        assert_eq!(cpu.regs.read(true, 5)?, 0x5e, "B5 masked load");
        assert_eq!(cpu.regs.read(true, 4)?, 4, "B4 repeats");
        assert_eq!(cpu.regs.read(false, 7)?, 4, "A7 increments");
        assert_eq!(cpu.regs.read(false, 3)?, base + 0x2001, "A3 masked setup");
        assert_eq!(cpu.regs.read(true, 7)?, base + 0x1004, "B7 masked setup");
        assert_eq!(cpu.regs.read(false, 4)?, 0xf, "A4 accumulates");
        assert_eq!(cpu.regs.read(false, 9)?, 1, "A9 bit");

        let mut cpu = setup(7, 0, base + 0x2000, base + 0x1000)?;
        cpu.aprs_shift_loop()?;
        assert_eq!(cpu.pc, END, "shift loop eight end");
        assert_eq!(cpu.regs.read(false, 7)?, 8, "A7 eight increments");
        assert_eq!(cpu.regs.read(true, 9)?, 1, "B9 eight iterations");
        assert_eq!(cpu.regs.read(true, 5)?, 0x62, "B5 eight masked load");
        assert_eq!(cpu.regs.read(false, 3)?, base + 0x2001, "A3 eight setup");
        assert_eq!(cpu.regs.read(true, 7)?, base + 0x1004, "B7 eight setup");
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_shift_loop_signed_and_unsigned_paths() -> Result<(), Box<dyn std::error::Error>> {
        let base = 0x1183_0000;
        let b4 = base + 0x2101;
        let a8 = base + 0x1200;
        let mut cpu = setup(7, 5, b4, a8)?;
        cpu.memory.store(b4 + 1, 2, 0x8001)?;
        cpu.aprs_shift_loop()?;
        assert_eq!(
            cpu.regs.read(false, 16)?,
            0x8001,
            "LDHU zero-extends the halfword"
        );
        assert_eq!(
            cpu.memory.load(b4 + 1, 2)?,
            0x8002,
            "STH stores the incremented halfword"
        );
        assert_eq!(cpu.regs.read(false, 3)?, b4 + 1, "A3 pointer increment");
        assert_eq!(cpu.regs.read(true, 7)?, a8 + 4, "B7 pointer increment");
        assert_eq!(cpu.regs.read(false, 7)?, 8, "A7 increments");

        let mut cpu = setup(7, u32::MAX, b4, a8)?;
        cpu.memory.store(b4 + 1, 2, 0x8001)?;
        cpu.aprs_shift_loop()?;
        assert_eq!(
            cpu.regs.read(false, 16)?,
            0,
            "negative B8 skips the halfword load"
        );
        assert_eq!(
            cpu.memory.load(b4 + 1, 2)?,
            0x8001,
            "negative B8 skips the halfword store"
        );
        let b8 = cpu.regs.read(true, 8)?;
        assert_eq!(
            cpu.regs.read(true, 6)?,
            b8 & 0xff,
            "negative B8 copies the final B8 byte"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_shift_loop_rejects_wrong_setup_and_count() -> Result<(), Box<dyn std::error::Error>> {
        let base = 0x1183_0000;
        for bad in [0_u32, 1, 2, 3, 4, 5, 6, 0x1000] {
            let mut cpu = setup(bad, 0, base + 0x2000, base + 0x1000)?;
            assert!(
                cpu.aprs_shift_loop().is_err(),
                "accepted wrong shift loop count {bad}"
            );
        }
        let mut cpu = setup(7, 0, base + 0x2000, base + 0x1000)?;
        cpu.pc = ENTRY + 1;
        assert!(
            cpu.aprs_shift_loop().is_err(),
            "accepted wrong shift loop entry"
        );

        for entry in SCHEDULE {
            let mut cpu = setup(7, 0, base + 0x2000, base + 0x1000)?;
            let width = if entry.short { 2 } else { 4 };
            let damaged = if entry.short {
                entry.bits ^ 1
            } else {
                entry.bits ^ 0x100
            };
            cpu.memory.store(entry.pc, width, u64::from(damaged))?;
            assert!(
                cpu.aprs_shift_loop().is_err(),
                "accepted damaged shift op at {:#010x}",
                entry.pc
            );
        }
        Ok(())
    }
}
