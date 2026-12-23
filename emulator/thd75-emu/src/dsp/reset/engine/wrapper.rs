// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03's one-byte message wrappers. The two-cycle SPLOOPW overlaps
//! the payload load and store with clearing the outgoing stack buffer.

use super::{Cpu, Op, fetch};
use anyhow::{Result, ensure};

const START: u32 = 0x8000_4148;
// The task 4 message builders at 0x8000_27c8 (band A) and 0x8000_28c8
// (band B) have the same 18-word schedule and three fetch headers as
// the other wrapper copies. Only the instruction after the loop differs
// (0x023d_0296 instead of 0x023c_9058), so the shared handler covers
// both builders without a new schedule.
const BUILDER: u32 = 0x8000_27c8;
const BUILDER_B: u32 = 0x8000_28c8;
const DV: u32 = 0x8000_43c8;
const DV_B: u32 = 0x8000_4448;
const MESSAGE: u32 = 0x8000_44c8;
const MESSAGE_B: u32 = 0x8000_4548;

pub(super) const fn is_wrapper_pc(pc: u32) -> bool {
    matches!(
        pc,
        0x8000_3f48
            | BUILDER
            | BUILDER_B
            | START
            | 0x8000_4248
            | 0x8000_42c8
            | 0x8000_4348
            | DV
            | DV_B
            | MESSAGE
            | MESSAGE_B
            | 0x8000_47c8
            | 0x8000_48c8
            | 0x8000_49c8
    )
}

impl Cpu {
    // The wrapper copies share the same schedule and compact expansion
    // field. Include the message builder and the additional copies in
    // this region.
    fn wrapper_schedule(&self) -> impl FnMut(u32, bool) -> Result<Op> + Copy + '_ {
        let mut pc = self.pc;
        move |bits, parallel| {
            let op = fetch(&self.memory.bytes, pc)?;
            let expansion = match pc & !31 {
                0x8000_27c0 | 0x8000_28c0 | 0x8000_3f40 | 0x8000_4140 | 0x8000_4240
                | 0x8000_42c0 | 0x8000_4340 | 0x8000_43c0 | 0x8000_4440 | 0x8000_44c0
                | 0x8000_4540 | 0x8000_47c0 | 0x8000_48c0 | 0x8000_49c0 => 0x4_0000,
                _ => 0,
            };
            ensure!(
                op.bits == bits
                    && op.parallel == parallel
                    && op.short
                        == (!matches!(bits, 0 | 0x2000 | 0x4000 | 0x6000 | 0x8000)
                            && u16::try_from(bits).is_ok())
                    && op.header & 0x001f_c000 == expansion,
                "unexpected DSP loop instruction at {pc:#010x}"
            );
            pc = op.next;
            Ok(op)
        }
    }

    pub(super) fn wrapper_loop(&mut self) -> Result<()> {
        ensure!(
            is_wrapper_pc(self.pc) && self.regs.read(false, 1)? == 1,
            "unexpected DSP wrapper entry"
        );
        self.check_loop_entry()?;
        self.check_budget(9)?;
        let mut take = self.wrapper_schedule();
        let _start = take(0x8083_e000, true)?; // [A1] SPLOOPW 2
        let setup = [
            take(0x06a7, true)?,
            take(0x0213, true)?,
            take(0x4737, false)?,
        ];
        let _mask = take(0xad67, true)?; // L1, S1, D2
        let high = [
            take(0x0726, true)?,
            take(0x0392, true)?,
            take(0x1955, false)?,
        ];
        let _mask = take(0xace7, true)?; // L1, L2, D2
        let low = [
            take(0x0526, true)?,
            take(0xd247, true)?,
            take(0x0398_03f4, false)?,
        ];
        let load = take(0x8218_3696, true)?;
        let increment = take(0x252e, false)?;
        let _mask = take(0x2c67, true)?; // L1
        let stop = take(0xa080_0040, true)?;
        let enable = take(0x00c6, false)?;
        let first_nop = take(0x0c6e, false)?;
        let _mask = take(0x2ce6, true)?; // L2
        let save = take(0x60c6, true)?;
        let pointer = take(0x02bd_005a, false)?;
        let second_nop = take(0x0c6e, false)?;
        let _kernel = take(0x1c66, true)?; // SPKERNEL 0,0
        let store = take(0xc214_36b6, true)?;
        let restore = take(0x000c_06a0, false)?;

        // SPRUFE8B §§7.10.2, 7.11. The entry packet runs once and the
        // masks keep both clears, the A0 enable and the B5 setup out
        // of the replay buffer. All other operations recur every two
        // cycles, including the predicated loads and A2 increments.
        self.progress.wide += 1; // SPLOOPW
        self.shared_packet(setup)?;
        self.shared_packet(high)?;
        self.shared_packet(low)?;
        self.shared_packet([load, increment])?;
        self.shared_packet([stop, enable])?;

        // The stage boundary at cycle 8 sees A1 as it was at cycle 5.
        // The first LDBU also retires at cycle 8, before STB reads B4.
        ensure!(!self.regs.live(8)?, "wrapper loop still active");
        self.shared_packet([load, increment, first_nop])?;
        self.shared_packet([stop, save, pointer])?;
        self.shared_packet([load, increment, second_nop])?;
        self.shared_packet([stop, save, store, restore])?;
        self.pc = restore.next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{BUILDER, BUILDER_B, Cpu, DV, DV_B, MESSAGE, MESSAGE_B, START, is_wrapper_pc};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::Result;

    const SP: u32 = 0x1180_2200;
    const LINK: u32 = 0x8000_23b8;
    // Every supported wrapper copy in the V1.03 shared image.
    const SUPPORTED_ALIASES: [u32; 14] = [
        0x8000_3f48,
        BUILDER,
        BUILDER_B,
        START,
        0x8000_4248,
        0x8000_42c8,
        0x8000_4348,
        DV,
        DV_B,
        MESSAGE,
        MESSAGE_B,
        0x8000_47c8,
        0x8000_48c8,
        0x8000_49c8,
    ];
    // Copies that share the schedule but have unvalidated post-loop code.
    const UNSUPPORTED_ALIASES: [u32; 11] = [
        0x8000_32c8,
        0x8000_3368,
        0x8000_3fc8,
        0x8000_4048,
        0x8000_40c8,
        0x8000_41c8,
        0x8000_45c8,
        0x8000_46c8,
        0x8000_4748,
        0x8000_4848,
        0x8000_4948,
    ];
    // Three synthetic fetch packets. Only the loop slots are occupied.
    // The third fetch header sits at +84, outside the 18-word schedule.
    const SCHEDULE: [u32; 18] = [
        0x8083_e001,
        0x0213_06a7,
        0xad67_4737,
        0x0392_0726,
        0xace7_1955,
        0xef04_2ec0,
        0xd247_0526,
        0x0398_03f4,
        0x8218_3697,
        0x2c67_252e,
        0xa080_0041,
        0x0c6e_00c6,
        0x60c6_2ce6,
        0xed20_3083,
        0x02bd_005a,
        0x1c66_0c6e,
        0xc214_36b7,
        0x000c_06a0,
    ];
    const THIRD_HEADER: u32 = 0xe040_0008;
    const POST_LOOP: u32 = 0x023d_0296;
    const BUILDER_POST_A: u32 = 0x02f3_9a2a;
    const BUILDER_POST_B: u32 = 0x02f3_a42a;
    const POST_LOOP_NEXT: u32 = 0x0288_c1ea;

    fn prepare(cpu: &mut Cpu, entry: u32, source: u32, byte: u8) -> Result<()> {
        cpu.pc = entry;
        cpu.regs.write(false, 1, 1)?;
        cpu.regs.write(false, 4, source)?;
        cpu.regs.write(true, 15, SP)?;
        cpu.regs.ilc = u32::MAX; // SPLOOPW ignores the counted-loop register.
        for reg in 0..8 {
            if !matches!(reg, 1 | 4) {
                cpu.regs.write(false, reg, u32::MAX)?;
            }
            cpu.regs.write(true, reg, u32::MAX)?;
        }
        // Leave both the caller's link and the output buffer nonzero.
        cpu.memory.store(SP + 8, 8, u64::MAX)?;
        cpu.memory.store(SP + 16, 8, u64::MAX)?;
        cpu.memory.store(SP + 24, 4, u64::from(LINK))?;
        cpu.memory.store(source, 1, u64::from(byte))?;
        Ok(())
    }

    fn wrapper(entry: u32, source: u32, byte: u8) -> Result<Cpu> {
        let mut cpu = Cpu::start(&vec![0; 0x4_5000], &Trace::default())?;
        prepare(&mut cpu, entry, source, byte)?;
        for (address, word) in (entry..).step_by(4).zip(SCHEDULE) {
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        cpu.memory.store(entry + 84, 4, u64::from(THIRD_HEADER))?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn captured_cpu(data: &[u8], entry: u32, source: u32, byte: u8) -> Result<Cpu> {
        let mut cpu = Cpu::start(data, &Trace::default())?;
        prepare(&mut cpu, entry, source, byte)?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn wrapper_clears_both_halves_and_copies_one_guest_byte()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in SUPPORTED_ALIASES {
            for (source, byte) in [(SP + 28, 0), (SP + 28, 0xe1), (0x1183_ffff, 0x75)] {
                let mut cpu = wrapper(entry, source, byte)?;
                cpu.issue()?;
                assert_eq!(
                    (cpu.pc, cpu.clock, cpu.progress.packets),
                    (entry + 72, 9, 9)
                );
                assert_eq!(cpu.regs.read(true, 15)?, SP);
                assert_eq!(cpu.regs.read(true, 6)?, source + 1);
                assert_eq!(cpu.regs.read(true, 5)?, SP + 9);
                assert_eq!(cpu.regs.read(true, 4)?, u32::from(byte));
                assert_eq!(cpu.regs.read(false, 2)?, 3);
                for reg in [0, 1, 3] {
                    assert_eq!(cpu.regs.read(false, reg)?, 0);
                }
                assert!(cpu.loads.is_empty(), "load survived the kernel");
                let clear = (SP + 16..SP + 24).chain(SP + 8..SP + 16).map(|a| (a, 0));
                assert!(
                    cpu.memory
                        .changes
                        .iter()
                        .copied()
                        .eq(clear.chain([(SP + 8, byte)])),
                    "unexpected wrapper store addresses, order or data"
                );
                assert_eq!(cpu.memory.load(SP + 24, 4)?, u64::from(LINK));
            }
        }
        Ok(())
    }

    #[test]
    fn wrapper_rejects_unknown_schedules_and_incomplete_entry_before_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in SUPPORTED_ALIASES {
            // Every scheduled instruction and fetch header. Wide parallel
            // bits use mask 1, wide opcode bits mask 2, compact opcodes
            // mask 1, and headers flip an expansion or parallel bit.
            for (delta, mask) in [
                (0, 1),
                (4, 1),
                (6, 1),
                (8, 1),
                (10, 1),
                (12, 1),
                (14, 1),
                (16, 1),
                (18, 1),
                (20, 1 << 18),
                (24, 1),
                (26, 1),
                (28, 2),
                (32, 2),
                (36, 1),
                (38, 1),
                (40, 2),
                (44, 1),
                (46, 1),
                (48, 1),
                (50, 1),
                (52, 1 << 12),
                (56, 2),
                (60, 1),
                (62, 1),
                (64, 2),
                (68, 2),
                (84, 1 << 18),
            ] {
                let mut cpu = wrapper(entry, SP + 28, 1)?;
                let word = cpu.memory.load(entry + delta, 4)?;
                cpu.memory.store(entry + delta, 4, word ^ mask)?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.issue().is_err(),
                    "accepted wrapper edit at +{delta} from {entry:#010x}"
                );
                assert!(cpu.memory.changes.is_empty(), "partial stack clear");
            }
            let mut cpu = wrapper(entry, SP + 28, 1)?;
            cpu.progress.packets = ISSUE_LIMIT - 8;
            assert!(cpu.issue().is_err(), "wrapper exceeded issue limit");
            cpu.progress.packets = 0;
            cpu.regs.write(false, 1, 0)?;
            assert!(cpu.issue().is_err(), "missing wrapper predicate");
            cpu.regs.write(false, 1, 1)?;
            cpu.branch(LINK)?;
            assert!(cpu.issue().is_err(), "pending branch at wrapper");
            assert!(cpu.memory.changes.is_empty(), "partial stack clear");
            // The source load fails after the two stack clears; the stack
            // store fails before any memory change.
            let mut cpu = wrapper(entry, SP + 28, 1)?;
            cpu.regs.write(false, 4, 0x1184_0000)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.issue().is_err(),
                "accepted out-of-bounds wrapper source from {entry:#010x}"
            );
            let mut cpu = wrapper(entry, SP + 28, 1)?;
            cpu.regs.write(true, 15, 0x1184_0000 - 8)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.issue().is_err(),
                "accepted out-of-bounds wrapper stack from {entry:#010x}"
            );
            assert!(cpu.memory.changes.is_empty(), "partial stack clear");
        }
        for pc in [
            0x8000_27c0,
            0x8000_27d0,
            0x8000_28c0,
            0x8000_28d0,
            0x8000_4440,
            0x8000_4450,
            0x8000_4540,
            0x8000_4550,
            0x8000_45c8,
        ] {
            assert!(!is_wrapper_pc(pc), "unverified wrapper PC {pc:#010x}");
            let mut cpu = wrapper(DV_B, SP + 28, 1)?;
            cpu.pc = pc;
            assert!(
                cpu.wrapper_loop().is_err(),
                "accepted unverified wrapper PC {pc:#010x}"
            );
            assert!(cpu.memory.changes.is_empty(), "partial stack clear");
        }
        Ok(())
    }

    #[test]
    fn builders_execute_distinct_post_loop_immediate() -> Result<(), Box<dyn std::error::Error>> {
        for (entry, post_loop, expected) in [
            (BUILDER, BUILDER_POST_A, 0xffff_e734_u32),
            (BUILDER_B, BUILDER_POST_B, 0xffff_e748_u32),
        ] {
            let mut cpu = wrapper(entry, SP + 28, 0xe1)?;
            for (offset, word) in [(72, POST_LOOP), (76, post_loop), (80, POST_LOOP_NEXT)] {
                cpu.memory.store(entry + offset, 4, u64::from(word))?;
            }
            cpu.memory.changes.clear();
            cpu.issue()?;
            assert_eq!(cpu.pc, entry + 72, "wrong loop end at {entry:#010x}");
            assert_eq!(cpu.regs.read(true, 4)?, 0xe1, "wrong byte at {entry:#010x}");
            assert_eq!(
                cpu.regs.read(true, 5)?,
                SP + 9,
                "wrong stack pointer at {entry:#010x}"
            );
            cpu.memory.changes.clear();
            cpu.issue()?;
            assert_eq!(cpu.pc, entry + 76, "wrong reload PC at {entry:#010x}");
            assert_eq!(
                cpu.regs.read(true, 5)?,
                SP + 9,
                "reload changed B5 at {entry:#010x}"
            );
            cpu.issue()?;
            assert_eq!(cpu.pc, entry + 80, "wrong immediate PC at {entry:#010x}");
            assert_eq!(
                cpu.regs.read(true, 5)?,
                expected,
                "wrong post-loop immediate at {entry:#010x}"
            );
            assert_eq!(
                cpu.regs.read(false, 2)?,
                3,
                "post-loop changed A2 at {entry:#010x}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "post-loop wrote memory at {entry:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn captured_wrapper_aliases_share_schedule_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        use anyhow::Context as _;
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let base = Cpu::start(&data, &Trace::default())?;
        for entry in SUPPORTED_ALIASES.into_iter().chain(UNSUPPORTED_ALIASES) {
            for (index, &word) in SCHEDULE.iter().enumerate() {
                let offset = u32::try_from(index * 4)?;
                assert_eq!(
                    base.memory.load(entry + offset, 4)?,
                    u64::from(word),
                    "captured wrapper word {index} at {entry:#010x}"
                );
            }
            assert_eq!(
                base.memory.load(entry + 84, 4)?,
                u64::from(THIRD_HEADER),
                "captured wrapper header at {entry:#010x}"
            );
        }
        for entry in SUPPORTED_ALIASES {
            assert!(
                is_wrapper_pc(entry),
                "supported wrapper alias {entry:#010x} rejected"
            );
        }
        for entry in UNSUPPORTED_ALIASES {
            assert!(
                !is_wrapper_pc(entry),
                "unsupported wrapper alias {entry:#010x} accepted"
            );
        }
        for (entry, post_loop) in [(BUILDER, BUILDER_POST_A), (BUILDER_B, BUILDER_POST_B)] {
            assert_eq!(
                base.memory.load(entry + 72, 4)?,
                u64::from(POST_LOOP),
                "captured post-loop instruction at {entry:#010x}"
            );
            assert_eq!(
                base.memory.load(entry + 76, 4)?,
                u64::from(post_loop),
                "captured post-loop immediate at {entry:#010x}"
            );
            assert_eq!(
                base.memory.load(entry + 80, 4)?,
                u64::from(POST_LOOP_NEXT),
                "captured post-loop successor at {entry:#010x}"
            );
        }
        let mut differences = Vec::new();
        for offset in (0..0x60_u32).step_by(4) {
            let left = base.memory.load(BUILDER + offset, 4)?;
            let right = base.memory.load(BUILDER_B + offset, 4)?;
            if left != right {
                differences.push((offset, left, right));
            }
        }
        assert_eq!(
            differences,
            vec![(0x4c, u64::from(BUILDER_POST_A), u64::from(BUILDER_POST_B))],
            "band A and band B builders differ outside the post-loop immediate"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn captured_builders_execute_same_loop_and_distinct_immediate()
    -> Result<(), Box<dyn std::error::Error>> {
        use anyhow::Context as _;
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        for (entry, expected) in [(BUILDER, 0xffff_e734_u32), (BUILDER_B, 0xffff_e748_u32)] {
            let mut cpu = captured_cpu(&data, entry, SP + 28, 0xe1)?;
            cpu.issue()?;
            assert_eq!(
                (cpu.pc, cpu.clock, cpu.progress.packets),
                (entry + 72, 9, 9),
                "wrong loop state at {entry:#010x}"
            );
            assert_eq!(cpu.regs.read(true, 4)?, 0xe1, "wrong byte at {entry:#010x}");
            assert_eq!(
                cpu.regs.read(true, 5)?,
                SP + 9,
                "wrong stack pointer at {entry:#010x}"
            );
            assert_eq!(cpu.regs.read(false, 2)?, 3, "wrong A2 at {entry:#010x}");
            let clear = (SP + 16..SP + 24).chain(SP + 8..SP + 16).map(|a| (a, 0));
            assert!(
                cpu.memory
                    .changes
                    .iter()
                    .copied()
                    .eq(clear.chain([(SP + 8, 0xe1)])),
                "unexpected wrapper stores at {entry:#010x}"
            );
            cpu.memory.changes.clear();
            cpu.issue()?;
            assert_eq!(cpu.pc, entry + 76, "wrong reload PC at {entry:#010x}");
            assert_eq!(
                cpu.regs.read(true, 5)?,
                SP + 9,
                "reload changed B5 at {entry:#010x}"
            );
            cpu.issue()?;
            assert_eq!(cpu.pc, entry + 80, "wrong immediate PC at {entry:#010x}");
            assert_eq!(
                cpu.regs.read(true, 5)?,
                expected,
                "wrong post-loop immediate at {entry:#010x}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "post-loop wrote memory at {entry:#010x}"
            );
        }
        Ok(())
    }
}
