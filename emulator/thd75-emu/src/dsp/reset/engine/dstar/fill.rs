// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR task 4 doubleword fill loops at `0x1180_d73a`, `0x1180_d78e`
//! and `0x1180_d7e2`.

use super::super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const STEP: u32 = 2;
const COUNT: u32 = 20;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;

#[derive(Clone, Copy)]
struct ScheduleOp {
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    header: u32,
}

// The SPLOOPD marker, its parallel setup packet, the two body packets
// and the SPKERNEL. SPMASK L1 masks the L3i pointer setup and the ADD
// in the two body packets; the two unaligned doubleword stores repeat.
const FIRST_SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d73a,
        bits: 0x0ce7,
        short: true,
        parallel: true,
        header: 0xe860_200e,
    },
    ScheduleOp {
        pc: 0x1180_d740,
        bits: 0x088c_0374,
        short: false,
        parallel: true,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d744,
        bits: 0x05e0,
        short: true,
        parallel: false,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d746,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d748,
        bits: 0x0298_5774,
        short: false,
        parallel: true,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d74c,
        bits: 0x0730,
        short: true,
        parallel: false,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d74e,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d750,
        bits: 0x0b92_7078,
        short: false,
        parallel: true,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d754,
        bits: 0x028c_5774,
        short: false,
        parallel: false,
        header: 0xe940_2088,
    },
    ScheduleOp {
        pc: 0x1180_d758,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: 0xe940_2088,
    },
];

const FIRST_MASKED: &[(u32, u32)] = &[
    (0x1180_d746, 0x2c67),
    (0x1180_d74c, 0x0730),
    (0x1180_d74e, 0x2c67),
    (0x1180_d750, 0x0b92_7078),
];

// The second fill loop uses the short unaligned doubleword store for
// its first body store and a wide SPMASK for the second masked ADD.
const SECOND_SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d78e,
        bits: 0x0ce7,
        short: true,
        parallel: true,
        header: 0xed04_1880,
    },
    ScheduleOp {
        pc: 0x1180_d790,
        bits: 0x088c_0374,
        short: false,
        parallel: true,
        header: 0xed04_1880,
    },
    ScheduleOp {
        pc: 0x1180_d794,
        bits: 0x05e0,
        short: true,
        parallel: false,
        header: 0xed04_1880,
    },
    ScheduleOp {
        pc: 0x1180_d796,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: 0xed04_1880,
    },
    ScheduleOp {
        pc: 0x1180_d798,
        bits: 0x0730,
        short: true,
        parallel: true,
        header: 0xed04_1880,
    },
    ScheduleOp {
        pc: 0x1180_d79a,
        bits: 0x2d54,
        short: true,
        parallel: false,
        header: 0xed04_1880,
    },
    ScheduleOp {
        pc: 0x1180_d7a0,
        bits: 0x0007_0000,
        short: false,
        parallel: true,
        header: 0xef00_2380,
    },
    ScheduleOp {
        pc: 0x1180_d7a4,
        bits: 0x0412_7078,
        short: false,
        parallel: true,
        header: 0xef00_2380,
    },
    ScheduleOp {
        pc: 0x1180_d7a8,
        bits: 0x028c_5774,
        short: false,
        parallel: false,
        header: 0xef00_2380,
    },
    ScheduleOp {
        pc: 0x1180_d7ac,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: 0xef00_2380,
    },
];

const SECOND_MASKED: &[(u32, u32)] = &[
    (0x1180_d796, 0x2c67),
    (0x1180_d798, 0x0730),
    (0x1180_d7a0, 0x0007_0000),
    (0x1180_d7a4, 0x0412_7078),
];

// The third fill loop repeats the first loop's wide stores with a
// different masked ADD destination and its own packet headers.
const THIRD_SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d7e2,
        bits: 0x0ce7,
        short: true,
        parallel: true,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7e4,
        bits: 0x088c_0374,
        short: false,
        parallel: true,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7e8,
        bits: 0x05e0,
        short: true,
        parallel: false,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7ea,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7ec,
        bits: 0x0298_5774,
        short: false,
        parallel: true,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7f0,
        bits: 0x0730,
        short: true,
        parallel: false,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7f2,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7f4,
        bits: 0x0912_7078,
        short: false,
        parallel: true,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d7f8,
        bits: 0x028c_5774,
        short: false,
        parallel: false,
        header: 0xe2a0_0222,
    },
    ScheduleOp {
        pc: 0x1180_d800,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: 0xe7e0_0e06,
    },
];

const THIRD_MASKED: &[(u32, u32)] = &[
    (0x1180_d7ea, 0x2c67),
    (0x1180_d7f0, 0x0730),
    (0x1180_d7f2, 0x2c67),
    (0x1180_d7f4, 0x0912_7078),
];

struct FillLoop {
    entry: u32,
    end: u32,
    schedule: &'static [ScheduleOp],
    masked: &'static [(u32, u32)],
}

const LOOPS: &[FillLoop] = &[
    FillLoop {
        entry: 0x1180_d73a,
        end: 0x1180_d75a,
        schedule: FIRST_SCHEDULE,
        masked: FIRST_MASKED,
    },
    FillLoop {
        entry: 0x1180_d78e,
        end: 0x1180_d7ae,
        schedule: SECOND_SCHEDULE,
        masked: SECOND_MASKED,
    },
    FillLoop {
        entry: 0x1180_d7e2,
        end: 0x1180_d802,
        schedule: THIRD_SCHEDULE,
        masked: THIRD_MASKED,
    },
];

impl Cpu {
    // The guest computes A3 = A19 + B4, A4 = A16, A5 = A17 and
    // ILC = B5 = B31 - 2 before the marker. SPLOOPD ii=2 adds two
    // iterations to ILC, so the loop runs COUNT times. The setup
    // packet stores A17:A16 at A3 and sets A6 = A3 + 8. SPMASK L1
    // runs A3 = A6 + 8 and the ADD once; the repeating stores write
    // A4:A5 at A6 and A3, advancing both by 16. The 41 stores cover
    // 328 contiguous bytes from A3.
    pub(in crate::dsp::reset::engine) fn dstar_fill_loop(&mut self) -> Result<()> {
        let entry = LOOPS
            .iter()
            .find(|entry| entry.entry == self.pc)
            .with_context(|| format!("unexpected DSP D-STAR fill loop at {:#010x}", self.pc))?;
        for (index, expected) in entry.schedule.iter().enumerate() {
            let op = fetch(&self.memory.bytes, expected.pc)?;
            let next = entry
                .schedule
                .get(index + 1)
                .map_or(entry.end, |next| next.pc);
            ensure!(
                op.pc == expected.pc
                    && op.bits == expected.bits
                    && op.short == expected.short
                    && op.parallel == expected.parallel
                    && op.header == expected.header
                    && op.next == next,
                "unexpected DSP D-STAR fill op at {:#010x}",
                expected.pc
            );
        }
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP D-STAR fill loop count overflow")?;
        ensure!(
            count == COUNT,
            "unexpected DSP D-STAR fill loop count {}",
            self.regs.ilc
        );
        let base = self.regs.read(false, 3)?;
        let a19 = self.regs.read(false, 19)?;
        let b4 = self.regs.read(true, 4)?;
        ensure!(
            a19.checked_add(b4) == Some(base),
            "unexpected DSP D-STAR fill base {base:#010x}"
        );
        ensure!(
            self.regs.read(false, 4)? == self.regs.read(false, 16)?
                && self.regs.read(false, 5)? == self.regs.read(false, 17)?,
            "DSP D-STAR fill setup did not copy A16:A17 to A4:A5"
        );
        let span = 8 + 16 * COUNT;
        ensure!(
            base >= RAM_START && base.checked_add(span).is_some_and(|end| end <= RAM_END),
            "unexpected DSP D-STAR fill range {base:#010x}"
        );
        self.pipeline(entry.end, STEP, COUNT, entry.masked)
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, FillLoop, LOOPS, RAM_END, RAM_START};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::{Context as _, Result, bail};

    const BASE: u32 = 0x1182_fada;
    const A19: u32 = 0x1182_e9c0;
    const B4: u32 = BASE - A19;
    const A16: u32 = 0x1122_3344;
    const A17: u32 = 0x5566_7788;
    const SPAN: u32 = 8 + 16 * COUNT;

    fn cpu(entry: &FillLoop) -> Result<Cpu> {
        let mut data = vec![0; 0x4_0000];
        for expected in entry.schedule {
            let width = if expected.short { 2 } else { 4 };
            let value = if expected.short {
                u64::from(expected.bits)
            } else {
                u64::from(expected.bits | u32::from(expected.parallel))
            };
            let offset = usize::try_from(expected.pc - 0x1180_0000)?;
            let bytes = value.to_le_bytes();
            let source = bytes.get(..width).context("short D-STAR fill value")?;
            data.get_mut(offset..offset + width)
                .context("short D-STAR fill image")?
                .copy_from_slice(source);
            let header_offset = usize::try_from(((expected.pc & !31) + 28) - 0x1180_0000)?;
            data.get_mut(header_offset..header_offset + 4)
                .context("short D-STAR fill header")?
                .copy_from_slice(&expected.header.to_le_bytes());
        }
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: entry.entry,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 3, BASE)?;
        cpu.regs.write(false, 4, A16)?;
        cpu.regs.write(false, 5, A17)?;
        cpu.regs.write(false, 6, 0xdead_beef)?;
        cpu.regs.write(false, 8, 0xdead_beef)?;
        cpu.regs.write(false, 16, A16)?;
        cpu.regs.write(false, 17, A17)?;
        cpu.regs.write(false, 18, 0xdead_beef)?;
        cpu.regs.write(false, 19, A19)?;
        cpu.regs.write(false, 20, 0x1234_5678)?;
        cpu.regs.write(false, 23, 0xdead_beef)?;
        cpu.regs.write(true, 4, B4)?;
        cpu.regs.write(true, 5, 18)?;
        cpu.regs.write(true, 31, 20)?;
        cpu.regs.ilc = 18;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn add_register(entry: &FillLoop) -> Result<u32> {
        let &(_, bits) = entry
            .masked
            .iter()
            .find(|&&(_, bits)| bits & 0xffc == 0x078)
            .context("missing D-STAR fill add")?;
        Ok((bits >> 23) & 31)
    }

    fn expected_counts(entry: &FillLoop) -> Result<(u32, u32)> {
        match entry.entry {
            0x1180_d73a | 0x1180_d7e2 => Ok((3, 42)),
            0x1180_d78e => Ok((23, 22)),
            _ => bail!("unexpected D-STAR fill loop at {:#010x}", entry.entry),
        }
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "table-driven loop coverage")]
    fn dstar_fill_loops_fill_41_doublewords_and_clear_ilc() -> Result<(), Box<dyn std::error::Error>>
    {
        for entry in LOOPS {
            let mut cpu = cpu(entry)?;
            for offset in 0..SPAN + 16 {
                cpu.memory.store(BASE - 8 + offset, 1, 0xaa)?;
            }
            cpu.memory.changes.clear();
            cpu.dstar_fill_loop()?;
            let add = add_register(entry)?;
            let (compact, wide) = expected_counts(entry)?;
            assert_eq!(
                cpu.pc, entry.end,
                "wrong D-STAR fill return PC at {:#010x}",
                entry.entry
            );
            assert_eq!(cpu.regs.ilc, 0, "ILC not cleared at {:#010x}", entry.entry);
            assert_eq!(
                cpu.clock, 41,
                "wrong D-STAR fill loop cycles at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.packets, 41,
                "wrong D-STAR fill packet count at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.compact, compact,
                "wrong D-STAR fill compact count at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.wide, wide,
                "wrong D-STAR fill wide count at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.loops, 0,
                "wrong D-STAR fill loop count at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.iterations, 0,
                "wrong D-STAR fill iteration count at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.wait, 0,
                "wrong D-STAR fill wait at {:#010x}",
                entry.entry
            );
            assert!(cpu.loads.is_empty(), "D-STAR fill left pending loads");
            assert!(cpu.branches.is_empty(), "D-STAR fill left pending branches");
            assert!(cpu.link.is_none(), "D-STAR fill left a link");
            assert!(cpu.loop_start.is_none(), "D-STAR fill left a loop start");
            assert_eq!(
                cpu.regs.read(false, 3)?,
                BASE + SPAN + 8,
                "wrong final A3 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.read(false, 6)?,
                BASE + SPAN,
                "wrong final A6 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.read(false, add)?,
                BASE,
                "wrong final add register at {:#010x}",
                entry.entry
            );
            for (bank, reg, value) in [
                (false, 4, A16),
                (false, 5, A17),
                (false, 16, A16),
                (false, 17, A17),
                (false, 19, A19),
                (false, 20, 0x1234_5678),
                (true, 4, B4),
                (true, 5, 18),
                (true, 31, 20),
            ] {
                assert_eq!(
                    cpu.regs.read(bank, reg)?,
                    value,
                    "clobbered register {bank}/{reg} at {:#010x}",
                    entry.entry
                );
            }
            for reg in [8_u32, 18, 23] {
                if reg != add {
                    assert_eq!(
                        cpu.regs.read(false, reg)?,
                        0xdead_beef,
                        "clobbered add register {reg} at {:#010x}",
                        entry.entry
                    );
                }
            }
            let pattern = u64::from(A16) | u64::from(A17) << 32;
            let bytes = pattern.to_le_bytes();
            assert_eq!(
                cpu.memory.changes.len(),
                usize::try_from(SPAN)?,
                "wrong fill write count at {:#010x}",
                entry.entry
            );
            for (index, &(address, byte)) in cpu.memory.changes.iter().enumerate() {
                let offset = u32::try_from(index)?;
                let expected_byte = *bytes
                    .get(usize::try_from(offset % 8)?)
                    .context("short fill pattern")?;
                assert_eq!(
                    (address, byte),
                    (BASE + offset, expected_byte),
                    "wrong fill write at index {index} for {:#010x}",
                    entry.entry
                );
            }
            assert_eq!(
                cpu.memory.load(BASE - 8, 8)?,
                0xaaaa_aaaa_aaaa_aaaa,
                "wrote before fill range at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.memory.load(BASE + SPAN, 8)?,
                0xaaaa_aaaa_aaaa_aaaa,
                "wrote after fill range at {:#010x}",
                entry.entry
            );
            for chunk in 0..41_u32 {
                let address = BASE + 8 * chunk;
                assert_eq!(
                    cpu.memory.load(address, 8)?,
                    pattern,
                    "wrong fill chunk {chunk} at {:#010x}",
                    entry.entry
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_fill_loops_accept_both_range_edges() -> Result<(), Box<dyn std::error::Error>> {
        for entry in LOOPS {
            for base in [RAM_START, RAM_END - SPAN] {
                let mut cpu = cpu(entry)?;
                cpu.regs.write(false, 3, base)?;
                cpu.regs.write(false, 19, base - B4)?;
                cpu.memory.changes.clear();
                cpu.dstar_fill_loop()?;
                assert_eq!(
                    cpu.pc, entry.end,
                    "wrong edge return PC {base:#010x} at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.memory.changes.len(),
                    usize::try_from(SPAN)?,
                    "wrong edge fill count at {base:#010x} for {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.regs.read(false, 3)?,
                    base + SPAN + 8,
                    "wrong edge final A3 at {base:#010x} for {:#010x}",
                    entry.entry
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_fill_loops_reject_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in LOOPS {
            for (mutation, expected) in entry.schedule.iter().enumerate() {
                let mut cpu = cpu(entry)?;
                let width = if expected.short { 2 } else { 4 };
                let current = cpu.memory.load(expected.pc, width)?;
                cpu.memory.store(expected.pc, width, current ^ 2)?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_fill_loop().is_err(),
                    "accepted changed D-STAR fill op {mutation} at {:#010x}",
                    entry.entry
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR fill op {mutation} wrote memory at {:#010x}",
                    entry.entry
                );
            }
            let mut headers = Vec::new();
            for expected in entry.schedule {
                let header = (expected.pc & !31) + 28;
                if !headers.contains(&header) {
                    headers.push(header);
                }
            }
            for header in headers {
                let mut cpu = cpu(entry)?;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ 2)?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_fill_loop().is_err(),
                    "accepted changed D-STAR fill header at {header:#010x}"
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR fill header wrote memory at {header:#010x}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_fill_loops_reject_bad_operands_and_budget() -> Result<(), Box<dyn std::error::Error>> {
        for entry in LOOPS {
            for mutation in 0..12 {
                let mut cpu = cpu(entry)?;
                match mutation {
                    0 => cpu.regs.ilc = 17,
                    1 => cpu.regs.ilc = 19,
                    2 => cpu.regs.write(false, 3, BASE + 2)?,
                    3 => cpu.regs.write(false, 4, A16 + 1)?,
                    4 => cpu.regs.write(false, 5, A17 + 1)?,
                    5 => {
                        let base = RAM_START - 1;
                        cpu.regs.write(false, 3, base)?;
                        cpu.regs.write(false, 19, base - B4)?;
                    }
                    6 => {
                        let base = RAM_END - SPAN + 1;
                        cpu.regs.write(false, 3, base)?;
                        cpu.regs.write(false, 19, base - B4)?;
                    }
                    7 => {
                        let base = RAM_END;
                        cpu.regs.write(false, 3, base)?;
                        cpu.regs.write(false, 19, base - B4)?;
                    }
                    8 => {
                        let base = u32::MAX - 7;
                        cpu.regs.write(false, 3, base)?;
                        cpu.regs.write(false, 19, base - B4)?;
                    }
                    9 => cpu.pc = entry.entry + 2,
                    10 => cpu.progress.packets = ISSUE_LIMIT - 40,
                    _ => cpu.progress.packets = ISSUE_LIMIT,
                }
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_fill_loop().is_err(),
                    "accepted bad D-STAR fill operand {mutation} at {:#010x}",
                    entry.entry
                );
                if mutation == 10 {
                    assert_eq!(
                        cpu.memory.changes.len(),
                        8,
                        "over-budget loop did not stop after the setup store at {:#010x}",
                        entry.entry
                    );
                } else {
                    assert!(
                        cpu.memory.changes.is_empty(),
                        "bad D-STAR fill operand {mutation} wrote memory at {:#010x}",
                        entry.entry
                    );
                }
            }
            let mut cpu = cpu(entry)?;
            cpu.progress.packets = ISSUE_LIMIT - 41;
            cpu.memory.changes.clear();
            cpu.dstar_fill_loop()?;
            assert_eq!(
                cpu.progress.packets, ISSUE_LIMIT,
                "exact D-STAR fill budget did not finish at {:#010x}",
                entry.entry
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    #[expect(clippy::too_many_lines, reason = "table-driven loop coverage")]
    fn dstar_fill_loops_match_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        for entry in LOOPS {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: entry.entry,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 3, BASE)?;
            cpu.regs.write(false, 4, A16)?;
            cpu.regs.write(false, 5, A17)?;
            cpu.regs.write(false, 6, 0xdead_beef)?;
            cpu.regs.write(false, 8, 0xdead_beef)?;
            cpu.regs.write(false, 16, A16)?;
            cpu.regs.write(false, 17, A17)?;
            cpu.regs.write(false, 18, 0xdead_beef)?;
            cpu.regs.write(false, 19, A19)?;
            cpu.regs.write(false, 23, 0xdead_beef)?;
            cpu.regs.write(true, 4, B4)?;
            cpu.regs.write(true, 5, 18)?;
            cpu.regs.write(true, 31, 20)?;
            cpu.regs.ilc = 18;
            for offset in 0..SPAN + 16 {
                cpu.memory.store(BASE - 8 + offset, 1, 0xaa)?;
            }
            cpu.memory.changes.clear();
            cpu.dstar_fill_loop()?;
            let add = add_register(entry)?;
            let (compact, wide) = expected_counts(entry)?;
            assert_eq!(
                cpu.pc, entry.end,
                "actual D-STAR fill return PC at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.ilc, 0,
                "actual D-STAR fill ILC at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.clock, 41,
                "actual D-STAR fill cycles at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.packets, 41,
                "actual D-STAR fill packets at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.compact, compact,
                "actual D-STAR fill compact at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.wide, wide,
                "actual D-STAR fill wide at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.read(false, 3)?,
                BASE + SPAN + 8,
                "actual D-STAR fill A3 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.read(false, 6)?,
                BASE + SPAN,
                "actual D-STAR fill A6 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.read(false, add)?,
                BASE,
                "actual D-STAR fill add register at {:#010x}",
                entry.entry
            );
            let pattern = u64::from(A16) | u64::from(A17) << 32;
            for chunk in 0..41_u32 {
                let address = BASE + 8 * chunk;
                assert_eq!(
                    cpu.memory.load(address, 8)?,
                    pattern,
                    "actual D-STAR fill chunk {chunk} at {:#010x}",
                    entry.entry
                );
            }
            assert_eq!(
                cpu.memory.load(BASE - 8, 8)?,
                0xaaaa_aaaa_aaaa_aaaa,
                "actual D-STAR fill before at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.memory.load(BASE + SPAN, 8)?,
                0xaaaa_aaaa_aaaa_aaaa,
                "actual D-STAR fill after at {:#010x}",
                entry.entry
            );
        }
        Ok(())
    }
}
