// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR task 4 table loop at `0x1180_d6e2`.

use super::super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0x1180_d6e2;
const END: u32 = 0x1180_d70a;
const STEP: u32 = 2;
const COUNT: u32 = 20;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;
const HEADER: u32 = 0xe924_2082;
const HEADER2: u32 = 0xef80_08e0;

#[derive(Clone, Copy)]
struct ScheduleOp {
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    header: u32,
}

// The SPLOOPD marker, its parallel setup packet, the two body packets
// and the SPKERNEL. SPMASK S1,L1 masks the L1 and S1 setup adds in the
// first body packet; SPMASK L1 masks the L1 setup add in the second.
// The two D1 stores repeat on every iteration.
const SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d6e2,
        bits: 0x0ce7,
        short: true,
        parallel: true,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6e4,
        bits: 0x0890_0374,
        short: false,
        parallel: true,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6e8,
        bits: 0x0311_01a0,
        short: false,
        parallel: true,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6ec,
        bits: 0x0626,
        short: true,
        parallel: false,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6ee,
        bits: 0x2d67,
        short: true,
        parallel: true,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6f0,
        bits: 0x0acc_6078,
        short: false,
        parallel: true,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6f4,
        bits: 0x0199_01a0,
        short: false,
        parallel: true,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6f8,
        bits: 0x2d54,
        short: true,
        parallel: false,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d6fa,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: HEADER,
    },
    ScheduleOp {
        pc: 0x1180_d700,
        bits: 0x0b12_7078,
        short: false,
        parallel: true,
        header: HEADER2,
    },
    ScheduleOp {
        pc: 0x1180_d704,
        bits: 0x028c_5774,
        short: false,
        parallel: false,
        header: HEADER2,
    },
    ScheduleOp {
        pc: 0x1180_d708,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: HEADER2,
    },
];

const MASKED: &[(u32, u32)] = &[
    (0x1180_d6ee, 0x2d67),
    (0x1180_d6f0, 0x0acc_6078),
    (0x1180_d6f4, 0x0199_01a0),
    (0x1180_d6fa, 0x2c67),
    (0x1180_d700, 0x0b12_7078),
];

impl Cpu {
    // The guest computes A4 = A19 + B4, ILC = B5 = 18 and A5 = 0 before
    // the marker. SPLOOPD ii=2 adds two iterations to ILC, so the loop
    // writes COUNT 16-byte records. The setup packet stores A16:A17 at
    // A4, sets A6 = A4 + 8 and clears A4. The masked adds compute
    // A21 = A19 + A3 and A3 = A6 + 8 once; the repeating stores write
    // A4:A5 at A6 and A3, advancing both pointers by 16.
    pub(in crate::dsp::reset::engine) fn dstar_table_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR table loop at {:#010x}",
            self.pc
        );
        for (index, expected) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, expected.pc)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |next| next.pc);
            ensure!(
                op.pc == expected.pc
                    && op.bits == expected.bits
                    && op.short == expected.short
                    && op.parallel == expected.parallel
                    && op.next == next
                    && op.header == expected.header,
                "unexpected DSP D-STAR table op at {:#010x}",
                expected.pc
            );
        }
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP D-STAR table loop count overflow")?;
        ensure!(
            count == COUNT,
            "unexpected DSP D-STAR table loop count {}",
            self.regs.ilc
        );
        let base = self.regs.read(false, 4)?;
        let a19 = self.regs.read(false, 19)?;
        let a3 = self.regs.read(false, 3)?;
        let b4 = self.regs.read(true, 4)?;
        ensure!(
            a19.checked_add(b4) == Some(base),
            "unexpected DSP D-STAR table base {base:#010x}"
        );
        ensure!(
            (RAM_START..RAM_END).contains(&a19),
            "unexpected DSP D-STAR table base pointer {a19:#010x}"
        );
        let a21 = a19
            .checked_add(a3)
            .context("DSP D-STAR table pointer overflow")?;
        ensure!(
            (RAM_START..RAM_END).contains(&a21),
            "unexpected DSP D-STAR table pointer {a21:#010x}"
        );
        let first = base
            .checked_add(8)
            .context("DSP D-STAR table pointer overflow")?;
        let second = first
            .checked_add(8)
            .context("DSP D-STAR table pointer overflow")?;
        let span = 16 * (COUNT - 1) + 8;
        ensure!(
            base >= RAM_START && base.checked_add(8).is_some_and(|end| end <= RAM_END),
            "unexpected DSP D-STAR table setup range {base:#010x}"
        );
        for (address, name) in [(first, "even"), (second, "odd")] {
            ensure!(
                address >= RAM_START && address.checked_add(span).is_some_and(|end| end <= RAM_END),
                "unexpected DSP D-STAR table {name} range {address:#010x}"
            );
        }
        self.pipeline(END, STEP, COUNT, MASKED)
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, END, ENTRY, SCHEDULE};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::{Context as _, Result};

    const A19: u32 = 0x1181_f000;
    const B4: u32 = 0xfd0;
    const BASE: u32 = A19 + B4;
    const A3: u32 = 0x2c4;
    const B5: u32 = 18;
    const B31: u32 = 20;
    const A16: u32 = 0x1122_3344;
    const A17: u32 = 0x5566_7788;

    fn cpu() -> Result<Cpu> {
        let mut data = vec![0; 0x3_0010];
        for expected in SCHEDULE {
            let width = if expected.short { 2 } else { 4 };
            let value = if expected.short {
                u64::from(expected.bits)
            } else {
                u64::from(expected.bits | u32::from(expected.parallel))
            };
            let offset = usize::try_from(expected.pc - 0x1180_0000)?;
            let bytes = value.to_le_bytes();
            let source = bytes.get(..width).context("short D-STAR table value")?;
            data.get_mut(offset..offset + width)
                .context("short D-STAR table image")?
                .copy_from_slice(source);
        }
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        cpu.memory.store(0x1180_d6fc, 4, 0xe924_2082)?;
        cpu.memory.store(0x1180_d71c, 4, 0xef80_08e0)?;
        cpu.regs.write(false, 3, A3)?;
        cpu.regs.write(false, 4, BASE)?;
        cpu.regs.write(false, 5, 0)?;
        cpu.regs.write(false, 16, A16)?;
        cpu.regs.write(false, 17, A17)?;
        cpu.regs.write(false, 19, A19)?;
        cpu.regs.write(false, 21, 0xdead_beef)?;
        cpu.regs.write(false, 22, 0xdead_beef)?;
        cpu.regs.write(true, 4, B4)?;
        cpu.regs.write(true, 5, B5)?;
        cpu.regs.write(true, 31, B31)?;
        cpu.regs.ilc = 18;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn dstar_table_loop_fills_records_and_clears_ilc() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = cpu()?;
        let first = BASE + 8;
        let second = BASE + 16;
        for address in BASE..BASE + 8 + 16 * COUNT {
            cpu.memory.store(address, 1, 0xaa)?;
        }
        cpu.memory.changes.clear();
        cpu.dstar_table_loop()?;
        assert_eq!(cpu.pc, END, "wrong D-STAR table return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, 41, "wrong D-STAR table loop cycles");
        assert_eq!(cpu.progress.packets, 41, "wrong D-STAR table packet count");
        assert_eq!(cpu.progress.compact, 22, "wrong compact count");
        assert_eq!(cpu.progress.wide, 25, "wrong wide count");
        assert_eq!(cpu.regs.read(false, 3)?, second + 16 * COUNT);
        assert_eq!(cpu.regs.read(false, 4)?, 0, "A4 not cleared");
        assert_eq!(cpu.regs.read(false, 5)?, 0, "A5 changed");
        assert_eq!(cpu.regs.read(false, 6)?, first + 16 * COUNT);
        assert_eq!(cpu.regs.read(false, 16)?, A16, "A16 changed");
        assert_eq!(cpu.regs.read(false, 17)?, A17, "A17 changed");
        assert_eq!(cpu.regs.read(false, 21)?, A19 + A3, "wrong A21");
        assert_eq!(cpu.regs.read(false, 22)?, BASE, "wrong A22");
        assert_eq!(cpu.regs.read(true, 4)?, B4, "B4 changed");
        assert_eq!(cpu.regs.read(true, 5)?, B5, "B5 changed");
        assert_eq!(cpu.regs.read(true, 31)?, B31, "B31 changed");
        assert_eq!(
            cpu.memory.load(BASE, 8)?,
            u64::from(A16) | u64::from(A17) << 32
        );
        for index in 0..COUNT {
            let even = first + 16 * index;
            let odd = second + 16 * index;
            assert_eq!(cpu.memory.load(even, 8)?, 0, "wrong even record {index}");
            assert_eq!(cpu.memory.load(odd, 8)?, 0, "wrong odd record {index}");
        }
        assert_eq!(
            cpu.memory.changes.len(),
            usize::try_from(8 + 16 * COUNT)?,
            "unexpected D-STAR table write count"
        );
        Ok(())
    }

    #[test]
    fn dstar_table_loop_rejects_changed_instructions_and_bad_operands()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, expected) in SCHEDULE.iter().enumerate() {
            let mut cpu = cpu()?;
            let width = if expected.short { 2 } else { 4 };
            let current = cpu.memory.load(expected.pc, width)?;
            cpu.memory.store(expected.pc, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_table_loop().is_err(),
                "accepted changed D-STAR table op {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed D-STAR table op {mutation} wrote memory"
            );
        }
        for mutation in 0..7 {
            let mut cpu = cpu()?;
            match mutation {
                0 => cpu.regs.ilc = 17,
                1 => cpu.regs.write(false, 4, 0x1183_fffc)?,
                2 => cpu.regs.write(false, 4, 0x1183_ff00)?,
                3 => cpu.regs.write(false, 19, 0)?,
                4 => cpu.regs.write(false, 3, 0x0004_0000)?,
                5 => cpu.regs.write(true, 4, B4 + 1)?,
                _ => cpu.progress.packets = ISSUE_LIMIT,
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_table_loop().is_err(),
                "accepted bad D-STAR table operand {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "bad D-STAR table operand {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_table_loop_rejects_changed_headers_and_tail_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        for (address, value) in [
            (0x1180_d6fc, 0xe924_2002_u32),
            (0x1180_d71c, 0xef00_08e0_u32),
        ] {
            let mut cpu = cpu()?;
            cpu.memory.store(address, 4, u64::from(value))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_table_loop().is_err(),
                "accepted changed D-STAR table header at {address:#010x}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed D-STAR table header wrote memory"
            );
        }
        let mut cpu = cpu()?;
        cpu.progress.packets = ISSUE_LIMIT - 40;
        cpu.memory.changes.clear();
        assert!(cpu.dstar_table_loop().is_err(), "accepted over-budget loop");
        assert_eq!(
            cpu.memory.changes.len(),
            8,
            "over-budget loop did not stop after the setup store"
        );
        Ok(())
    }
}
