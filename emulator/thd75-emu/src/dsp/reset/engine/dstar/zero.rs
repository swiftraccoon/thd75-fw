// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR task 4 byte clear loops at `0x1180_d716`, `0x1180_d76a`,
//! `0x1180_d7ba` and `0x1180_d80c`.

use super::super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const STEP: u32 = 1;
const COUNT: u32 = 2;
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

// The plain SPLOOP marker, its parallel setup packet, the repeated byte
// store and the SPKERNEL. SPLOOP takes ILC literally, so the two
// iterations clear two bytes at A4. The setup packet runs once and
// clears A3; the body stores A3 and postincrements A4 by one byte.
const FIRST_SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d716,
        bits: 0x0c66,
        short: true,
        parallel: true,
        header: 0xef80_08e0,
    },
    ScheduleOp {
        pc: 0x1180_d718,
        bits: 0x05a6,
        short: true,
        parallel: false,
        header: 0xef80_08e0,
    },
    ScheduleOp {
        pc: 0x1180_d71a,
        bits: 0x0e34,
        short: true,
        parallel: false,
        header: 0xef80_08e0,
    },
    ScheduleOp {
        pc: 0x1180_d720,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: 0xe860_200e,
    },
];

// The second plain SPLOOP byte clear loop in the same task 4 handler.
// Its setup packet copies A6 to A4; A3 was cleared before the marker.
// The body stores A3 and postincrements A4 by one byte.
const SECOND_SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d76a,
        bits: 0x0c66,
        short: true,
        parallel: true,
        header: 0xe7e0_0e23,
    },
    ScheduleOp {
        pc: 0x1180_d76c,
        bits: 0x8346,
        short: true,
        parallel: false,
        header: 0xe7e0_0e23,
    },
    ScheduleOp {
        pc: 0x1180_d76e,
        bits: 0x0e34,
        short: true,
        parallel: false,
        header: 0xe7e0_0e23,
    },
    ScheduleOp {
        pc: 0x1180_d770,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: 0xe7e0_0e23,
    },
];

// The third loop repeats the second loop's shape after the next fill
// pass, with its own packet headers.
const THIRD_SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d7ba,
        bits: 0x0c66,
        short: true,
        parallel: true,
        header: 0xef00_2380,
    },
    ScheduleOp {
        pc: 0x1180_d7c0,
        bits: 0x8346,
        short: true,
        parallel: false,
        header: 0xe0e0_0038,
    },
    ScheduleOp {
        pc: 0x1180_d7c2,
        bits: 0x0e34,
        short: true,
        parallel: false,
        header: 0xe0e0_0038,
    },
    ScheduleOp {
        pc: 0x1180_d7c4,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: 0xe0e0_0038,
    },
];

// The fourth loop has no setup packet after its non-parallel marker.
// The preceding packet already copied A6 to A4 and cleared A3.
const FOURTH_SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_d80c,
        bits: 0x0c66,
        short: true,
        parallel: false,
        header: 0xe7e0_0e06,
    },
    ScheduleOp {
        pc: 0x1180_d80e,
        bits: 0x0e34,
        short: true,
        parallel: false,
        header: 0xe7e0_0e06,
    },
    ScheduleOp {
        pc: 0x1180_d810,
        bits: 0x1c66,
        short: true,
        parallel: false,
        header: 0xe7e0_0e06,
    },
];

struct ZeroLoop {
    entry: u32,
    end: u32,
    schedule: &'static [ScheduleOp],
    destination: Destination,
}

#[derive(Clone, Copy)]
enum Destination {
    A4,
    A6,
    A4FromA6,
}

const LOOPS: &[ZeroLoop] = &[
    ZeroLoop {
        entry: 0x1180_d716,
        end: 0x1180_d722,
        schedule: FIRST_SCHEDULE,
        destination: Destination::A4,
    },
    ZeroLoop {
        entry: 0x1180_d76a,
        end: 0x1180_d772,
        schedule: SECOND_SCHEDULE,
        destination: Destination::A6,
    },
    ZeroLoop {
        entry: 0x1180_d7ba,
        end: 0x1180_d7c6,
        schedule: THIRD_SCHEDULE,
        destination: Destination::A6,
    },
    ZeroLoop {
        entry: 0x1180_d80c,
        end: 0x1180_d812,
        schedule: FOURTH_SCHEDULE,
        destination: Destination::A4FromA6,
    },
];

impl Cpu {
    // The guest sets A4 = A6, A17 = A5, A16 = A4, B4 = 2 and ILC = B4
    // before the marker. The loop clears COUNT bytes at A4 and leaves
    // A4 advanced by COUNT. Check the complete schedule, count and
    // destination range before the first store.
    pub(in crate::dsp::reset::engine) fn dstar_zero_loop(&mut self) -> Result<()> {
        let entry = LOOPS
            .iter()
            .find(|entry| entry.entry == self.pc)
            .with_context(|| format!("unexpected DSP D-STAR zero loop at {:#010x}", self.pc))?;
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
                "unexpected DSP D-STAR zero op at {:#010x}",
                expected.pc
            );
        }
        let count = self.regs.ilc;
        ensure!(
            count == COUNT,
            "unexpected DSP D-STAR zero loop count {count}"
        );
        let destination = match entry.destination {
            Destination::A4 | Destination::A4FromA6 => self.regs.read(false, 4)?,
            Destination::A6 => self.regs.read(false, 6)?,
        };
        let end = destination
            .checked_add(COUNT)
            .context("DSP D-STAR zero pointer overflow")?;
        ensure!(
            destination >= RAM_START && end <= RAM_END,
            "unexpected DSP D-STAR zero range {destination:#010x}"
        );
        match entry.destination {
            Destination::A4 => {}
            Destination::A6 => ensure!(
                self.regs.read(false, 3)? == 0,
                "unexpected DSP D-STAR zero value {:#010x}",
                self.regs.read(false, 3)?
            ),
            Destination::A4FromA6 => {
                ensure!(
                    self.regs.read(false, 3)? == 0,
                    "unexpected DSP D-STAR zero value {:#010x}",
                    self.regs.read(false, 3)?
                );
                ensure!(
                    destination == self.regs.read(false, 6)?,
                    "DSP D-STAR zero setup did not copy A6 to A4"
                );
            }
        }
        self.pipeline(entry.end, STEP, COUNT, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, Destination, LOOPS, RAM_END, RAM_START, ZeroLoop};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::{Context as _, Result, ensure};

    const DESTINATION: u32 = 0x1182_0000;

    fn cpu(entry: &ZeroLoop, destination: u32) -> Result<Cpu> {
        let mut cpu = Cpu::start(
            &vec![0; 0x40000],
            &Trace {
                target: entry.entry,
                ..Trace::default()
            },
        )?;
        for expected in entry.schedule {
            let width = if expected.short { 2 } else { 4 };
            let value = if expected.short {
                u64::from(expected.bits)
            } else {
                u64::from(expected.bits | u32::from(expected.parallel))
            };
            cpu.memory.store(expected.pc, width, value)?;
            let packet = expected.pc & !31;
            cpu.memory
                .store(packet + 28, 4, u64::from(expected.header))?;
        }
        cpu.regs.write(
            false,
            3,
            match entry.destination {
                Destination::A4 => 0xdead_beef,
                Destination::A6 | Destination::A4FromA6 => 0,
            },
        )?;
        cpu.regs.write(
            false,
            4,
            match entry.destination {
                Destination::A4 | Destination::A4FromA6 => destination,
                Destination::A6 => 0xdead_beef,
            },
        )?;
        cpu.regs.write(false, 5, 0x1111_2222)?;
        cpu.regs.write(
            false,
            6,
            match entry.destination {
                Destination::A6 | Destination::A4FromA6 => destination,
                Destination::A4 => 0x3333_4444,
            },
        )?;
        cpu.regs.write(false, 16, 0x5555_6666)?;
        cpu.regs.write(false, 17, 0x7777_8888)?;
        cpu.regs.write(true, 4, 0x9999_aaaa)?;
        cpu.regs.write(true, 31, 0xbbbb_cccc)?;
        cpu.regs.ilc = COUNT;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn set_destination(cpu: &mut Cpu, entry: &ZeroLoop, destination: u32) -> Result<()> {
        match entry.destination {
            Destination::A4 | Destination::A4FromA6 => {
                cpu.regs.write(false, 4, destination)?;
                if matches!(entry.destination, Destination::A4FromA6) {
                    cpu.regs.write(false, 6, destination)?;
                }
            }
            Destination::A6 => cpu.regs.write(false, 6, destination)?,
        }
        Ok(())
    }

    fn expected_compact(entry: &ZeroLoop) -> Result<u32> {
        let marker = entry
            .schedule
            .first()
            .context("missing D-STAR zero marker")?;
        let kernel = entry
            .schedule
            .last()
            .context("missing D-STAR zero kernel")?;
        let body = entry
            .schedule
            .get(
                entry
                    .schedule
                    .len()
                    .checked_sub(2)
                    .context("short D-STAR zero schedule")?,
            )
            .context("missing D-STAR zero body")?;
        let setup = entry
            .schedule
            .get(1..entry.schedule.len().saturating_sub(2))
            .context("short D-STAR zero setup")?;
        let mut compact = u32::from(marker.short) + u32::from(body.short) * COUNT;
        for expected in setup {
            compact += u32::from(expected.short);
        }
        ensure!(
            kernel.pc != entry.entry && kernel.bits == 0x1c66,
            "unexpected D-STAR zero kernel"
        );
        Ok(compact)
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "table-driven loop coverage")]
    fn dstar_zero_loops_clear_count_bytes_and_advance_pointer()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in LOOPS {
            for destination in [DESTINATION, RAM_START, RAM_END - COUNT] {
                let mut cpu = cpu(entry, destination)?;
                for offset in 0..COUNT {
                    cpu.memory.store(destination + offset, 1, 0xaa)?;
                }
                if destination > RAM_START {
                    cpu.memory.store(destination - 1, 1, 0xaa)?;
                }
                if destination + COUNT < RAM_END {
                    cpu.memory.store(destination + COUNT, 1, 0xaa)?;
                }
                cpu.memory.changes.clear();
                cpu.dstar_zero_loop()?;
                assert_eq!(
                    cpu.pc, entry.end,
                    "wrong D-STAR zero return PC at {:#010x}",
                    entry.entry
                );
                assert_eq!(cpu.regs.ilc, 0, "ILC not cleared at {:#010x}", entry.entry);
                assert_eq!(
                    cpu.regs.read(false, 3)?,
                    0,
                    "setup did not clear A3 at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.regs.read(false, 4)?,
                    destination + COUNT,
                    "destination pointer did not advance at {:#010x}",
                    entry.entry
                );
                let expected_a6 = match entry.destination {
                    Destination::A4 => 0x3333_4444,
                    Destination::A6 | Destination::A4FromA6 => destination,
                };
                assert_eq!(
                    cpu.regs.read(false, 6)?,
                    expected_a6,
                    "source pointer changed at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.clock, 3,
                    "wrong D-STAR zero cycles at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.progress.packets, 3,
                    "wrong D-STAR zero packet count at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.progress.compact,
                    expected_compact(entry)?,
                    "wrong D-STAR zero compact count at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.progress.wide, 0,
                    "wrong D-STAR zero wide count at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.progress.loops, 0,
                    "wrong D-STAR zero loop count at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.progress.iterations, 0,
                    "wrong D-STAR zero iteration count at {:#010x}",
                    entry.entry
                );
                assert_eq!(
                    cpu.wait, 0,
                    "wrong D-STAR zero wait at {:#010x}",
                    entry.entry
                );
                assert!(cpu.loads.is_empty(), "D-STAR zero left pending loads");
                assert!(cpu.branches.is_empty(), "D-STAR zero left pending branches");
                assert!(cpu.link.is_none(), "D-STAR zero left a link");
                assert!(cpu.loop_start.is_none(), "D-STAR zero left a loop start");
                if destination > RAM_START {
                    assert_eq!(
                        cpu.memory.load(destination - 1, 1)?,
                        0xaa,
                        "wrote before destination at {:#010x}",
                        entry.entry
                    );
                }
                for offset in 0..COUNT {
                    assert_eq!(
                        cpu.memory.load(destination + offset, 1)?,
                        0,
                        "destination byte {offset} not cleared at {:#010x}",
                        entry.entry
                    );
                }
                if destination + COUNT < RAM_END {
                    assert_eq!(
                        cpu.memory.load(destination + COUNT, 1)?,
                        0xaa,
                        "wrote after destination at {:#010x}",
                        entry.entry
                    );
                }
                let expected: Vec<_> = (0..COUNT).map(|offset| (destination + offset, 0)).collect();
                assert_eq!(
                    cpu.memory.changes, expected,
                    "wrong D-STAR zero store trace at {:#010x}",
                    entry.entry
                );
                for (bank, reg, value) in [
                    (false, 5, 0x1111_2222),
                    (false, 16, 0x5555_6666),
                    (false, 17, 0x7777_8888),
                    (true, 4, 0x9999_aaaa),
                    (true, 31, 0xbbbb_cccc),
                ] {
                    assert_eq!(
                        cpu.regs.read(bank, reg)?,
                        value,
                        "clobbered register {bank}/{reg} at {:#010x}",
                        entry.entry
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_zero_loops_reject_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in LOOPS {
            for (mutation, expected) in entry.schedule.iter().enumerate() {
                let mut cpu = cpu(entry, DESTINATION)?;
                let width = if expected.short { 2 } else { 4 };
                let current = cpu.memory.load(expected.pc, width)?;
                cpu.memory.store(expected.pc, width, current ^ 2)?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_zero_loop().is_err(),
                    "accepted changed D-STAR zero op {mutation} at {:#010x}",
                    entry.entry
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR zero op {mutation} wrote memory at {:#010x}",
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
                let mut cpu = cpu(entry, DESTINATION)?;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ 2)?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_zero_loop().is_err(),
                    "accepted changed D-STAR zero header at {header:#010x}"
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR zero header wrote memory at {header:#010x}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_zero_loops_reject_bad_operands_and_budget() -> Result<(), Box<dyn std::error::Error>> {
        for entry in LOOPS {
            let extra = match entry.destination {
                Destination::A4 => 0,
                Destination::A6 => 1,
                Destination::A4FromA6 => 2,
            };
            for mutation in 0..8 + extra {
                let mut cpu = cpu(entry, DESTINATION)?;
                match mutation {
                    0 => cpu.regs.ilc = COUNT - 1,
                    1 => cpu.regs.ilc = COUNT + 1,
                    2 => set_destination(&mut cpu, entry, RAM_START - 1)?,
                    3 => set_destination(&mut cpu, entry, RAM_END - 1)?,
                    4 => set_destination(&mut cpu, entry, RAM_END)?,
                    5 => cpu.pc = entry.entry + 1,
                    6 => cpu.progress.packets = ISSUE_LIMIT - 2,
                    7 => cpu.progress.packets = ISSUE_LIMIT,
                    8 => cpu.regs.write(false, 3, 1)?,
                    _ => {
                        cpu.regs.write(false, 4, DESTINATION + 8)?;
                        cpu.regs.write(false, 6, DESTINATION)?;
                    }
                }
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_zero_loop().is_err(),
                    "accepted bad D-STAR zero operand {mutation} at {:#010x}",
                    entry.entry
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "bad D-STAR zero operand {mutation} wrote memory at {:#010x}",
                    entry.entry
                );
            }
            let mut cpu = cpu(entry, DESTINATION)?;
            cpu.progress.packets = ISSUE_LIMIT - 3;
            cpu.memory.changes.clear();
            cpu.dstar_zero_loop()?;
            assert_eq!(
                cpu.progress.packets, ISSUE_LIMIT,
                "exact D-STAR zero budget did not finish at {:#010x}",
                entry.entry
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    #[expect(clippy::too_many_lines, reason = "table-driven loop coverage")]
    fn dstar_zero_loops_match_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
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
            cpu.regs.write(
                false,
                3,
                match entry.destination {
                    Destination::A4 => 0xdead_beef,
                    Destination::A6 | Destination::A4FromA6 => 0,
                },
            )?;
            cpu.regs.write(
                false,
                4,
                match entry.destination {
                    Destination::A4 | Destination::A4FromA6 => DESTINATION,
                    Destination::A6 => 0xdead_beef,
                },
            )?;
            cpu.regs.write(
                false,
                6,
                match entry.destination {
                    Destination::A6 | Destination::A4FromA6 => DESTINATION,
                    Destination::A4 => 0x3333_4444,
                },
            )?;
            cpu.regs.ilc = COUNT;
            for offset in 0..COUNT + 2 {
                cpu.memory.store(DESTINATION - 1 + offset, 1, 0xaa)?;
            }
            cpu.memory.changes.clear();
            cpu.dstar_zero_loop()?;
            assert_eq!(
                cpu.pc, entry.end,
                "actual D-STAR zero return PC at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.ilc, 0,
                "actual D-STAR zero ILC at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.read(false, 3)?,
                0,
                "actual D-STAR zero A3 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.regs.read(false, 4)?,
                DESTINATION + COUNT,
                "actual D-STAR zero A4 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.clock, 3,
                "actual D-STAR zero cycles at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.packets, 3,
                "actual D-STAR zero packets at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.progress.compact,
                expected_compact(entry)?,
                "actual D-STAR zero compact at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.memory.load(DESTINATION - 1, 1)?,
                0xaa,
                "actual D-STAR zero before at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.memory.load(DESTINATION, 1)?,
                0,
                "actual D-STAR zero byte 0 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.memory.load(DESTINATION + 1, 1)?,
                0,
                "actual D-STAR zero byte 1 at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.memory.load(DESTINATION + 2, 1)?,
                0xaa,
                "actual D-STAR zero after at {:#010x}",
                entry.entry
            );
            assert_eq!(
                cpu.memory.changes,
                vec![(DESTINATION, 0), (DESTINATION + 1, 0)],
                "actual D-STAR zero trace at {:#010x}",
                entry.entry
            );
            assert!(cpu.loads.is_empty(), "actual D-STAR zero loads");
            assert!(cpu.branches.is_empty(), "actual D-STAR zero branches");
        }
        Ok(())
    }
}
