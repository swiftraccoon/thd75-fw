// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR shared frame copy loop at `0x8000_70b0`.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const MARKER: u32 = 0x8000_70ac;
const ENTRY: u32 = 0x8000_70b0;
const END: u32 = 0x8000_70c4;
const STEP: u32 = 2;
const ILC: u32 = 1;
const COUNT: u32 = 3;
const HEADER: u32 = 0xef04_2440;
const STORE_HEADER: u32 = 0xe080_0000;
const L2_START: u32 = 0x1180_0000;
const L2_END: u32 = 0x1184_0000;
const SHARED_START: u32 = 0x8000_0000;
const SHARED_END: u32 = 0x8002_0000;

// The SPLOOPD ii=2 marker, its parallel MVC B5,ILC setup, the LDNDW
// and the masked MV .L1X B4,A3 setup through the parallel SPKERNEL and
// STNDW. The NOP 1 after LDNDW puts the masked move at stage 3 and the
// STNDW at stage 5, so each store consumes the doubleword loaded five
// cycles earlier.
const SCHEDULE: &[(u32, u32, bool, bool, u32)] = &[
    (MARKER, 0x0ce7, true, true, HEADER),
    (0x8000_70ae, 0xdaef, true, false, HEADER),
    (0x8000_70b0, 0x0d5c, true, false, HEADER),
    (0x8000_70b2, 0x2c6e, true, false, HEADER),
    (0x8000_70b4, 0x2c67, true, true, HEADER),
    (0x8000_70b6, 0x7246, true, false, HEADER),
    (0x8000_70b8, 0x0c6e, true, false, HEADER),
    (0x8000_70ba, 0x1c66, true, true, HEADER),
    (0x8000_70c0, 0x028c_3774, false, false, STORE_HEADER),
];

const fn mapped(address: u32, span: u32) -> bool {
    match address.checked_add(span) {
        Some(end) => {
            (address >= L2_START && end <= L2_END) || (address >= SHARED_START && end <= SHARED_END)
        }
        None => false,
    }
}

impl Cpu {
    // The guest loads B5 = 1 before the marker; the setup packet loads
    // ILC from B5 and SPLOOPD ii=2 adds two iterations, so the loop
    // copies COUNT doublewords from A6 to B4. The masked MV .L1X B4,A3
    // initializes the destination pointer once. The LDNDW and STNDW
    // repeat, advancing A6 and A3 by eight bytes.
    pub(super) fn shared_frame_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP shared frame loop at {:#010x}",
            self.pc
        );
        for (index, &(address, bits, short, parallel, header)) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, address)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |&(next, ..)| next);
            ensure!(
                op.pc == address
                    && op.bits == bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.header == header
                    && op.next == next,
                "unexpected DSP shared frame op at {address:#010x}"
            );
        }
        self.check_loop_entry()?;
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP shared frame loop count overflow")?;
        ensure!(
            self.regs.ilc == ILC && count == COUNT,
            "unexpected DSP shared frame loop count {}",
            self.regs.ilc
        );
        ensure!(
            self.regs.read(true, 5)? == ILC,
            "DSP shared frame setup did not load ILC from B5"
        );
        let source = self.regs.read(false, 6)?;
        let destination = self.regs.read(true, 4)?;
        let span = COUNT * 8;
        ensure!(
            mapped(source, span) && mapped(destination, span),
            "unexpected DSP shared frame range {source:#010x} -> {destination:#010x}"
        );
        let source_end = source + span;
        let destination_end = destination + span;
        ensure!(
            source_end <= destination || destination_end <= source,
            "DSP shared frame source overlaps destination"
        );
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let load = fetch(&self.memory.bytes, 0x8000_70b0)?;
        let mv = fetch(&self.memory.bytes, 0x8000_70b6)?;
        let store = fetch(&self.memory.bytes, 0x8000_70c0)?;
        let once = [(3, mv)];
        let body = [(0, load), (5, store)];
        self.filter_loop(STEP, COUNT, &once, &body, store)?;
        ensure!(
            self.regs.read(false, 6)? == source_end
                && self.regs.read(false, 3)? == destination_end
                && self.regs.read(true, 4)? == destination,
            "DSP shared frame pointers did not advance"
        );
        for index in 0..COUNT {
            let offset = index * 8;
            ensure!(
                self.memory.load(destination + offset, 8)?
                    == self.memory.load(source + offset, 8)?,
                "DSP shared frame copy mismatch at offset {offset}"
            );
        }
        let last = self.memory.load(source_end - 8, 8)?;
        let loaded =
            u64::from(self.regs.read(false, 4)?) | (u64::from(self.regs.read(false, 5)?) << 32);
        ensure!(
            loaded == last,
            "DSP shared frame last load mismatch at {source_end:#010x}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, END, ENTRY, ILC, MARKER, SCHEDULE, STEP};
    use crate::dsp::reset::{
        engine::{ISSUE_LIMIT, Load},
        prefix::Trace,
    };
    use anyhow::{Context as _, Result, ensure};

    const SOURCE: u32 = 0x1182_f7d8;
    const DESTINATION: u32 = 0x1183_e268;
    const WORDS: [u64; 3] = [
        0x0123_4567_89ab_cdef,
        0xfedc_ba98_7654_3210,
        0x0000_0000_0000_0000,
    ];

    fn install(cpu: &mut Cpu) -> Result<()> {
        for &(address, bits, short, parallel, header) in SCHEDULE {
            let width = if short { 2 } else { 4 };
            let value = if short {
                u64::from(bits)
            } else {
                u64::from(bits | u32::from(parallel))
            };
            cpu.memory.store(address, width, value)?;
            let header_address = (address & !0x1f) + 0x1c;
            cpu.memory.store(header_address, 4, u64::from(header))?;
        }
        Ok(())
    }

    fn make_cpu(source: u32, destination: u32, words: &[u64]) -> Result<Cpu> {
        let image = vec![0; 0x6_0000];
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        install(&mut cpu)?;
        for (index, &word) in words.iter().enumerate() {
            let offset = u32::try_from(index)? * 8;
            cpu.memory.store(source + offset, 8, word)?;
            cpu.memory
                .store(destination + offset, 8, 0xdead_beef_dead_beef)?;
        }
        cpu.regs.write(false, 6, source)?;
        cpu.regs.write(true, 4, destination)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 4, 0x1111_2222)?;
        cpu.regs.write(false, 5, 0x3333_4444)?;
        cpu.regs.write(true, 5, ILC)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn check(cpu: &Cpu, source: u32, destination: u32, words: &[u64], setup: bool) -> Result<()> {
        ensure!(
            words.len() == usize::try_from(COUNT)?,
            "short DSP shared frame words"
        );
        let span = COUNT * 8;
        let (clock, packets, compact, wide) = if setup {
            (2 * COUNT + 5, 2 * COUNT + 5, COUNT + 3, COUNT)
        } else {
            (2 * COUNT + 4, 2 * COUNT + 4, COUNT + 1, COUNT)
        };
        assert_eq!(cpu.pc, END, "wrong DSP shared frame return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong DSP shared frame cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong DSP shared frame packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong DSP shared frame loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong DSP shared frame iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong DSP shared frame compact count"
        );
        assert_eq!(cpu.progress.wide, wide, "wrong DSP shared frame wide count");
        assert_eq!(
            cpu.regs.read(false, 6)?,
            source + span,
            "wrong DSP shared frame source pointer"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            destination + span,
            "wrong DSP shared frame destination pointer"
        );
        assert_eq!(
            cpu.regs.read(true, 4)?,
            destination,
            "DSP shared frame changed B4"
        );
        let last = words.last().context("missing DSP shared frame last word")?;
        let loaded =
            u64::from(cpu.regs.read(false, 4)?) | (u64::from(cpu.regs.read(false, 5)?) << 32);
        assert_eq!(loaded, *last, "wrong DSP shared frame last load");
        for (index, &word) in words.iter().enumerate() {
            let offset = u32::try_from(index)? * 8;
            assert_eq!(
                cpu.memory.load(destination + offset, 8)?,
                word,
                "wrong DSP shared frame destination word {index}"
            );
            assert_eq!(
                cpu.memory.load(source + offset, 8)?,
                word,
                "changed DSP shared frame source word {index}"
            );
        }
        ensure!(cpu.loads.is_empty(), "DSP shared frame left pending loads");
        ensure!(
            cpu.branches.is_empty(),
            "DSP shared frame left pending branches"
        );
        ensure!(cpu.link.is_none(), "DSP shared frame left a link");
        ensure!(
            cpu.loop_start.is_none(),
            "DSP shared frame left a loop start"
        );
        Ok(())
    }

    #[test]
    fn shared_frame_loop_copies_arbitrary_doublewords() -> Result<(), Box<dyn std::error::Error>> {
        for (source, destination, words) in [
            (SOURCE, DESTINATION, WORDS),
            (SOURCE + 1, DESTINATION + 3, WORDS),
            (0x8000_1000, 0x8000_2000, [0; 3]),
            (0x8000_1001, 0x8000_2003, [u64::MAX; 3]),
        ] {
            let mut cpu = make_cpu(source, destination, &words)?;
            cpu.shared_frame_loop()?;
            check(&cpu, source, destination, &words, false)?;
        }
        Ok(())
    }

    #[test]
    fn shared_frame_loop_runs_from_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
        cpu.pc = MARKER;
        cpu.regs.ilc = 0;
        cpu.regs.write(true, 5, ILC)?;
        cpu.memory.changes.clear();
        cpu.issue()?;
        check(&cpu, SOURCE, DESTINATION, &WORDS, true)?;
        Ok(())
    }

    #[test]
    fn shared_frame_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            let error = cpu
                .shared_frame_loop()
                .err()
                .with_context(|| format!("accepted changed DSP shared frame op {mutation}"))?;
            if !error.to_string().contains("shared frame") {
                return Err(format!("unexpected error at {address:#010x}: {error}").into());
            }
        }
        for (mutation, &(address, _, _, _, header)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
            let header_address = (address & !0x1f) + 0x1c;
            cpu.memory
                .store(header_address, 4, u64::from(header ^ 0x100))?;
            cpu.memory.changes.clear();
            let error = cpu
                .shared_frame_loop()
                .err()
                .with_context(|| format!("accepted changed DSP shared frame header {mutation}"))?;
            if !error.to_string().contains("shared frame") {
                return Err(
                    format!("unexpected header error at {header_address:#010x}: {error}").into(),
                );
            }
        }
        Ok(())
    }

    #[test]
    fn shared_frame_loop_rejects_bad_count_setup_ranges_and_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        for count in [0, 2, 3, 4] {
            let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
            cpu.regs.ilc = count;
            assert!(
                cpu.shared_frame_loop().is_err(),
                "accepted DSP shared frame count {count}"
            );
        }
        let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
        cpu.regs.write(true, 5, 2)?;
        assert!(
            cpu.shared_frame_loop().is_err(),
            "accepted DSP shared frame B5 change"
        );
        for (source, destination) in [
            (0x1183_fff0, DESTINATION),
            (SOURCE, 0x1183_fff0),
            (SOURCE, SOURCE + 8),
            (0x8001_fff0, 0x8000_1000),
        ] {
            let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
            cpu.regs.write(false, 6, source)?;
            cpu.regs.write(true, 4, destination)?;
            assert!(
                cpu.shared_frame_loop().is_err(),
                "accepted DSP shared frame range {source:#010x} -> {destination:#010x}"
            );
        }
        let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
        cpu.loads.push_back(Load {
            due: cpu.clock + 1,
            bank: false,
            reg: 31,
            pair: false,
            value: 0,
        });
        assert!(
            cpu.shared_frame_loop().is_err(),
            "accepted pending DSP shared frame load"
        );
        let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
        cpu.progress.packets = ISSUE_LIMIT - (2 * COUNT + 3);
        assert!(
            cpu.shared_frame_loop().is_err(),
            "accepted exhausted DSP shared frame budget"
        );
        let mut cpu = make_cpu(SOURCE, DESTINATION, &WORDS)?;
        cpu.progress.packets = ISSUE_LIMIT - (2 * COUNT + 4);
        cpu.shared_frame_loop()?;
        assert_eq!(
            cpu.progress.packets, ISSUE_LIMIT,
            "wrong boundary DSP shared frame budget"
        );
        Ok(())
    }

    const fn spmask_units(op: u32) -> u32 {
        (op & 1)
            | (((op >> 7) & 1) << 1)
            | (((op >> 8) & 1) << 2)
            | (((op >> 9) & 1) << 3)
            | (((op >> 14) & 1) << 4)
            | (((op >> 15) & 1) << 5)
    }

    const fn sploopd_ii(op: u32) -> u32 {
        ((((op >> 14) & 1) << 3) | ((op >> 7) & 7)) + 1
    }

    const fn spkernel_field(op: u32) -> u32 {
        ((op & 1) << 5)
            | (((op >> 15) & 1) << 4)
            | (((op >> 14) & 1) << 3)
            | (((op >> 9) & 1) << 2)
            | (((op >> 8) & 1) << 1)
            | ((op >> 7) & 1)
    }

    #[test]
    fn shared_frame_loop_schedule_stages_match_ti() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(STEP, 2, "unexpected DSP shared frame step");
        assert_eq!(ILC + 2, COUNT, "unexpected DSP shared frame count");
        assert_eq!(COUNT, 3, "unexpected DSP shared frame count");
        assert_eq!(0x0ce7 & 0x0c66, 0x0c66, "0x0ce7 has SPLOOPD fixed bits");
        assert_eq!(0x0ce7 & 1, 1, "0x0ce7 is SPLOOPD");
        assert_eq!(sploopd_ii(0x0ce7), 2, "0x0ce7 is SPLOOPD ii=2");
        assert_eq!(spmask_units(0x2c67), 0x01, "0x2c67 is SPMASK L1");
        assert_eq!(0x2c67 & 0x2c66, 0x2c66, "0x2c67 has SPMASK fixed bits");
        assert_eq!(0x1c66 & 0x3c7e, 0x1c66, "0x1c66 has SPKERNEL fixed bits");
        assert_eq!(0x1c66 & 0xc381, 0, "0x1c66 is SPKERNEL 0,0");
        assert_eq!(spkernel_field(0x1c66), 0, "0x1c66 has zero stage/cycle");
        assert_eq!(0x7246 & 0x26, 0x06, "0x7246 is compact MV");
        assert_eq!(0x7246 & 0x1000, 0x1000, "0x7246 uses cross path");
        assert_eq!(0x7246 & 0x40, 0x40, "0x7246 moves from B4");
        assert_eq!((0x7246 >> 13) & 7, 3, "0x7246 writes A3");
        assert_eq!((0x7246 >> 7) & 7, 4, "0x7246 reads B4");
        assert_eq!(0x0d5c & 0xc000, 0, "0x0d5c is DincDW");
        assert_eq!(0x0d5c & 0x0c00, 0x0c00, "0x0d5c fixed bits");
        assert_eq!(0x0d5c & 0x0200, 0, "0x0d5c selects doubleword");
        assert_eq!((0x0d5c >> 7) & 3, 2, "0x0d5c base is A6");
        assert_eq!((0x0d5c >> 4) & 6, 4, "0x0d5c loads A5:A4");
        assert_eq!(0x0d5c & 0x10, 0x10, "0x0d5c is nonaligned");
        assert_eq!(0x0d5c & 0x08, 0x08, "0x0d5c is a load");
        assert_eq!(0x0d5c & 0x07, 0x04, "0x0d5c fixed low bits");
        assert_eq!((0x028c_3774 >> 24) & 0xf, 2, "0x028c3774 stores A5:A4");
        assert_eq!(
            0x028c_3774 & 0x0080_0000,
            0x0080_0000,
            "0x028c3774 scaled offset"
        );
        assert_eq!((0x028c_3774 >> 18) & 31, 3, "0x028c3774 base is A3");
        assert_eq!((0x028c_3774 >> 13) & 31, 1, "0x028c3774 offset is 1");
        assert_eq!((0x028c_3774 >> 9) & 15, 11, "0x028c3774 postincrements");
        assert_eq!(0x028c_3774 & 0x80, 0, "0x028c3774 uses .D1");
        assert_eq!(0x028c_3774 & 0x100, 0x100, "0x028c3774 is extended");
        assert_eq!((0x028c_3774 >> 4) & 7, 7, "0x028c3774 is STNDW");
        assert_eq!(0x028c_3774 & 2, 0, "0x028c3774 stores from A file");
        let spmask = SCHEDULE
            .iter()
            .find(|op| op.0 == 0x8000_70b4)
            .context("missing DSP shared frame SPMASK")?;
        assert!(spmask.2 && spmask.3, "SPMASK must be compact and parallel");
        let mv = SCHEDULE
            .iter()
            .find(|op| op.0 == 0x8000_70b6)
            .context("missing DSP shared frame MV")?;
        assert!(!mv.3, "MV must end the SPMASK packet");
        let kernel = SCHEDULE
            .iter()
            .find(|op| op.0 == 0x8000_70ba)
            .context("missing DSP shared frame SPKERNEL")?;
        assert!(
            kernel.2 && kernel.3,
            "SPKERNEL must be compact and parallel"
        );
        let store = SCHEDULE
            .iter()
            .find(|op| op.0 == 0x8000_70c0)
            .context("missing DSP shared frame STNDW")?;
        assert!(
            !store.2 && !store.3,
            "STNDW must be wide and end the packet"
        );
        let mut stages = Vec::new();
        let mut offset = 0_u32;
        let mut delay = 0_u32;
        for &(address, bits, short, parallel, _) in SCHEDULE.iter().skip(2) {
            let is_nop = short && (bits == 0x2c6e || bits == 0x0c6e);
            if is_nop {
                delay = delay.max(u32::from(bits == 0x2c6e));
            } else if bits != 0x2c67 && bits != 0x1c66 {
                stages.push((offset, address));
            }
            if !parallel {
                offset += 1 + delay;
                delay = 0;
            }
        }
        assert_eq!(
            stages,
            vec![(0, 0x8000_70b0), (3, 0x8000_70b6), (5, 0x8000_70c0),],
            "wrong DSP shared frame stages"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn shared_frame_loop_matches_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        for (source, destination, words) in [
            (SOURCE, DESTINATION, WORDS),
            (
                SOURCE + 1,
                DESTINATION + 3,
                [
                    0x1122_3344_5566_7788,
                    0x99aa_bbcc_ddee_ff00,
                    0x0f1e_2d3c_4b5a_6978,
                ],
            ),
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: MARKER,
                    ..Trace::default()
                },
            )?;
            for (index, &word) in words.iter().enumerate() {
                let offset = u32::try_from(index)? * 8;
                cpu.memory.store(source + offset, 8, word)?;
                cpu.memory.store(destination + offset, 8, 0)?;
            }
            cpu.regs.write(false, 6, source)?;
            cpu.regs.write(true, 4, destination)?;
            cpu.regs.write(false, 3, 0xdead_beef)?;
            cpu.regs.write(false, 4, 0x1111_2222)?;
            cpu.regs.write(false, 5, 0x3333_4444)?;
            cpu.regs.write(true, 5, ILC)?;
            cpu.regs.ilc = 0;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, source, destination, &words, true)?;
        }
        Ok(())
    }
}
