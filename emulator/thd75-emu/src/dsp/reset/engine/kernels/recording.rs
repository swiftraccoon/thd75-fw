// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Recording copy loop at `0x1182_52c6`.

use super::{Cpu, fetch};
use crate::dsp::reset::memory::{RECORDING_BUFFER_BYTES, RECORDING_BYTES, RECORDING_DDR};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0x1182_52c6;
const END: u32 = 0x1182_52da;
const HEADER: u32 = 0xefe3_251a;
const HEADER_ADDRESS: u32 = 0x1182_52dc;
const STEP: u32 = 7;
const COUNT: u32 = 8;
const ILC: u32 = COUNT - 1;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;
const SOURCE_BYTES: u32 = COUNT * 2;

// The SPLOOPD marker, its parallel setup packet, the SPMASKed move,
// the body through SPKERNEL, and the final header. The setup packet
// copies B4 to B6 and loads ILC from B6. SPLOOPD ii=7 adds one
// iteration, so ILC = 7 runs eight halfwords. SPMASK L2 masks the
// B4-to-B6 move once; the descriptor load, source load, destination
// move, pointer advance and two stores repeat. The NOP 2 at
// 0x1182_52ce separates the source load from the destination move.
const SCHEDULE: &[(u32, u32, bool, bool)] = &[
    (0x1182_52c0, 0xe727, true, false),
    (0x1182_52c2, 0x0f67, true, true),
    (0x1182_52c4, 0xdb6f, true, false),
    (0x1182_52c6, 0x2ce6, true, true),
    (0x1182_52c8, 0xc247, true, true),
    (0x1182_52ca, 0x203c, true, false),
    (0x1182_52cc, 0x1f5d, true, false),
    (0x1182_52ce, 0x4c6e, true, false),
    (0x1182_52d0, 0x91c7, true, true),
    (0x1182_52d2, 0x45b0, true, false),
    (0x1182_52d4, 0x2034, true, true),
    (0x1182_52d6, 0x1255, true, false),
    (0x1182_52d8, 0x1c66, true, false),
];

impl Cpu {
    // The guest copies eight signed halfwords from B4 to the DDR
    // pointer held at *A4[1], advancing the descriptor by two bytes per
    // iteration. The destination load at stage 0 matures five cycles
    // later, exactly when the move and advance at stage 5 consume A3.
    // The source load at stage 1 matures at stage 6, when the store
    // writes B5 to the destination pointer copied to B4 at stage 5.
    pub(super) fn recording_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP recording loop at {:#010x}",
            self.pc
        );
        ensure!(
            self.memory.load(HEADER_ADDRESS, 4)? == u64::from(HEADER),
            "unexpected DSP recording header"
        );
        for (index, &(address, bits, short, parallel)) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, address)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |&(next, ..)| next);
            ensure!(
                op.pc == address
                    && op.bits == bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.next == next
                    && op.header == HEADER,
                "unexpected DSP recording op at {address:#010x}"
            );
        }
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.ilc == ILC && self.regs.read(true, 6)? == ILC,
            "unexpected DSP recording loop count {} B6 {:#010x}",
            self.regs.ilc,
            self.regs.read(true, 6)?
        );
        let source = self.regs.read(true, 4)?;
        let source_end = source
            .checked_add(SOURCE_BYTES)
            .context("DSP recording source overflow")?;
        ensure!(
            source.is_multiple_of(2) && source >= RAM_START && source_end <= RAM_END,
            "unexpected DSP recording source range {source:#010x}"
        );
        let descriptor = self.regs.read(false, 4)?;
        let descriptor_address = descriptor
            .checked_add(4)
            .context("DSP recording descriptor overflow")?;
        let descriptor_end = descriptor_address
            .checked_add(4)
            .context("DSP recording descriptor overflow")?;
        ensure!(
            descriptor_address.is_multiple_of(4)
                && descriptor_address >= RAM_START
                && descriptor_end <= RAM_END,
            "unexpected DSP recording descriptor range {descriptor:#010x}"
        );
        let destination = u32::try_from(self.memory.load(descriptor_address, 4)?)?;
        let destination_end = destination
            .checked_add(SOURCE_BYTES)
            .context("DSP recording destination overflow")?;
        let relative = destination
            .checked_sub(RECORDING_DDR)
            .context("DSP recording destination outside DDR")?;
        ensure!(
            destination.is_multiple_of(2)
                && relative
                    .checked_add(SOURCE_BYTES)
                    .is_some_and(|end| end <= RECORDING_BYTES)
                && relative % RECORDING_BUFFER_BYTES + SOURCE_BYTES <= RECORDING_BUFFER_BYTES,
            "unexpected DSP recording destination {destination:#010x}"
        );
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let masked = fetch(&self.memory.bytes, 0x1182_52c8)?;
        let load_destination = fetch(&self.memory.bytes, 0x1182_52ca)?;
        let load_source = fetch(&self.memory.bytes, 0x1182_52cc)?;
        let move_destination = fetch(&self.memory.bytes, 0x1182_52d0)?;
        let advance_destination = fetch(&self.memory.bytes, 0x1182_52d2)?;
        let store_destination = fetch(&self.memory.bytes, 0x1182_52d4)?;
        let store_source = fetch(&self.memory.bytes, 0x1182_52d6)?;
        let kernel = fetch(&self.memory.bytes, 0x1182_52d8)?;
        let once = [(0, masked)];
        let body = [
            (0, load_destination),
            (1, load_source),
            (5, move_destination),
            (5, advance_destination),
            (6, store_destination),
            (6, store_source),
        ];
        self.filter_loop(STEP, COUNT, &once, &body, kernel)?;
        ensure!(
            self.regs.read(true, 6)? == source_end
                && self.regs.read(false, 3)? == destination_end
                && self.memory.load(descriptor_address, 4)? == u64::from(destination_end),
            "DSP recording pointers did not advance"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COUNT, Cpu, END, ENTRY, HEADER_ADDRESS, ILC, RAM_END, RAM_START, SCHEDULE, SOURCE_BYTES,
        STEP,
    };
    use crate::dsp::reset::memory::{RECORDING_BUFFER_BYTES, RECORDING_BYTES, RECORDING_DDR};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::{Context as _, Result};

    const PACKET_BASE: u32 = 0x1182_52c0;
    const SOURCE: u32 = 0x1183_e4b8;
    const DESCRIPTOR: u32 = 0x1183_391c;
    const DESCRIPTOR_ADDRESS: u32 = DESCRIPTOR + 4;
    const DESTINATION: u32 = 0xc3d2_0000;

    const WORDS: [u32; 8] = [
        0x0f67_e727,
        0x2ce6_db6f,
        0x203c_c247,
        0x4c6e_1f5d,
        0x45b0_91c7,
        0x1255_2034,
        0x05a6_1c66,
        0xefe3_251a,
    ];

    const HALFWORDS: [u16; 8] = [
        0x0000, 0x0001, 0x7fff, 0x8000, 0xffff, 0x1234, 0xabcd, 0x8001,
    ];

    fn make_cpu() -> Result<Cpu> {
        let mut cpu = Cpu::start(
            &vec![0; 0x40000],
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        cpu.memory.ensure_recording();
        for (index, &word) in WORDS.iter().enumerate() {
            let address = PACKET_BASE + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = SOURCE + u32::try_from(index)? * 2;
            cpu.memory.store(address, 2, u64::from(value))?;
            let destination = DESTINATION + u32::try_from(index)? * 2;
            cpu.memory.store_recording_halfword(destination, 0xaaaa)?;
        }
        cpu.memory
            .store(DESCRIPTOR_ADDRESS, 4, u64::from(DESTINATION))?;
        cpu.regs.write(true, 4, SOURCE)?;
        cpu.regs.write(true, 6, ILC)?;
        cpu.regs.write(false, 4, DESCRIPTOR)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn check_copy(cpu: &Cpu) -> Result<()> {
        assert_eq!(cpu.pc, END, "wrong DSP recording return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, COUNT * STEP, "wrong DSP recording cycle count");
        assert_eq!(
            cpu.progress.packets,
            COUNT * STEP,
            "wrong DSP recording packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong DSP recording loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong DSP recording iteration count"
        );
        assert_eq!(
            cpu.progress.compact,
            COUNT * 6 + 1,
            "wrong DSP recording compact count"
        );
        assert_eq!(cpu.progress.wide, 0, "unexpected wide DSP recording op");
        assert_eq!(
            cpu.regs.read(true, 6)?,
            SOURCE + SOURCE_BYTES,
            "source pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            DESTINATION + SOURCE_BYTES,
            "destination pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(true, 4)?,
            DESTINATION + SOURCE_BYTES - 2,
            "wrong final destination copy pointer"
        );
        let last = *HALFWORDS.last().context("short recording halfwords")?;
        let expected_b5 = u32::from(last) | if last & 0x8000 != 0 { 0xffff_0000 } else { 0 };
        assert_eq!(
            cpu.regs.read(true, 5)?,
            expected_b5,
            "wrong final signed halfword"
        );
        assert_eq!(
            cpu.memory.changes.len(),
            usize::try_from(COUNT * 6)?,
            "wrong DSP recording store count"
        );
        assert!(
            cpu.memory.changes.iter().all(|&(address, _)| {
                (DESCRIPTOR_ADDRESS..DESCRIPTOR_ADDRESS + 4).contains(&address)
                    || (DESTINATION..DESTINATION + SOURCE_BYTES).contains(&address)
            }),
            "DSP recording wrote outside descriptor and destination"
        );
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = DESTINATION + u32::try_from(index)? * 2;
            assert_eq!(
                cpu.memory.load(address, 2)?,
                u64::from(value),
                "wrong DSP recording destination halfword {index}"
            );
            let source_address = SOURCE + u32::try_from(index)? * 2;
            assert_eq!(
                cpu.memory.load(source_address, 2)?,
                u64::from(value),
                "changed DSP recording source halfword {index}"
            );
        }
        assert_eq!(
            cpu.memory.load(DESCRIPTOR_ADDRESS, 4)?,
            u64::from(DESTINATION + SOURCE_BYTES),
            "descriptor did not advance"
        );
        assert!(cpu.loads.is_empty(), "pending DSP recording load");
        Ok(())
    }

    #[test]
    fn recording_loop_copies_halfwords_and_advances_descriptor()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = make_cpu()?;
        cpu.recording_loop()?;
        Ok(check_copy(&cpu)?)
    }

    #[test]
    fn recording_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu()?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.recording_loop().is_err(),
                "accepted changed DSP recording op {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed DSP recording op {mutation} wrote memory"
            );
        }
        let mut cpu = make_cpu()?;
        let header = cpu.memory.load(HEADER_ADDRESS, 4)?;
        cpu.memory.store(HEADER_ADDRESS, 4, header ^ 2)?;
        cpu.memory.changes.clear();
        assert!(
            cpu.recording_loop().is_err(),
            "accepted changed DSP recording header"
        );
        assert!(
            cpu.memory.changes.is_empty(),
            "changed DSP recording header wrote memory"
        );
        Ok(())
    }

    #[test]
    fn recording_loop_rejects_bad_operands_and_budget() -> Result<(), Box<dyn std::error::Error>> {
        for mutation in 0..16 {
            let mut cpu = make_cpu()?;
            match mutation {
                0 => cpu.regs.ilc = COUNT - 2,
                1 => cpu.regs.write(true, 6, ILC - 1)?,
                2 => cpu.regs.write(true, 4, SOURCE + 1)?,
                3 => cpu.regs.write(true, 4, RAM_START - 2)?,
                4 => cpu.regs.write(true, 4, RAM_END - SOURCE_BYTES + 2)?,
                5 => cpu.regs.write(false, 4, DESCRIPTOR + 1)?,
                6 => cpu.regs.write(false, 4, RAM_START - 8)?,
                7 => cpu.regs.write(false, 4, RAM_END - 4)?,
                8 => cpu
                    .memory
                    .store(DESCRIPTOR_ADDRESS, 4, u64::from(DESTINATION + 1))?,
                9 => cpu
                    .memory
                    .store(DESCRIPTOR_ADDRESS, 4, u64::from(0xffff_fff8_u32))?,
                10 => cpu.memory.store(DESCRIPTOR_ADDRESS, 4, u64::from(SOURCE))?,
                11 => cpu.progress.packets = ISSUE_LIMIT - COUNT * STEP + 1,
                12 => cpu.pc = ENTRY + 2,
                13 => cpu
                    .memory
                    .store(DESCRIPTOR_ADDRESS, 4, u64::from(RECORDING_DDR - 2))?,
                14 => cpu.memory.store(
                    DESCRIPTOR_ADDRESS,
                    4,
                    u64::from(RECORDING_DDR + RECORDING_BYTES - SOURCE_BYTES + 2),
                )?,
                _ => cpu.memory.store(
                    DESCRIPTOR_ADDRESS,
                    4,
                    u64::from(RECORDING_DDR + RECORDING_BUFFER_BYTES - SOURCE_BYTES + 2),
                )?,
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.recording_loop().is_err(),
                "accepted bad DSP recording operand {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "bad DSP recording operand {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS"]
    fn recording_loop_matches_stock_v103_packet() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        cpu.memory.ensure_recording();
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = SOURCE + u32::try_from(index)? * 2;
            cpu.memory.store(address, 2, u64::from(value))?;
            let destination = DESTINATION + u32::try_from(index)? * 2;
            cpu.memory.store_recording_halfword(destination, 0xaaaa)?;
        }
        cpu.memory
            .store(DESCRIPTOR_ADDRESS, 4, u64::from(DESTINATION))?;
        cpu.regs.write(true, 4, SOURCE)?;
        cpu.regs.write(true, 6, ILC)?;
        cpu.regs.write(false, 4, DESCRIPTOR)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        cpu.recording_loop()?;
        Ok(check_copy(&cpu)?)
    }
}
