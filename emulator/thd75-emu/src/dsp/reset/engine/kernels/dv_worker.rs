// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR worker slow-data frame copy loop at `0xc203_7a56`.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0xc203_7a56;
const END: u32 = 0xc203_7a74;
const STEP: u32 = 4;
const ILC: u32 = 8;
const COUNT: u32 = ILC + 1;
const HEADER_A: u32 = 0xee24_9b03;
const HEADER_B: u32 = 0xe1e4_008c;
const SOURCE_START: u32 = 0x1180_0000;
const SOURCE_END: u32 = 0x1184_0000;
const CHANNEL_BASE: u32 = 0xc203_0f60;
const CHANNEL_STRIDE: u32 = 0xfe8;
const CHANNEL_COUNT: u32 = 2;
const COPY_BYTES: u32 = COUNT * 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Marker,
    Setup,
    Mask,
    Once,
    Body,
    Nop,
    Kernel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScheduleOp {
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    header: u32,
    role: Role,
    offset: u32,
}

const fn op(
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    header: u32,
    role: Role,
    offset: u32,
) -> ScheduleOp {
    ScheduleOp {
        pc,
        bits,
        short,
        parallel,
        header,
        role,
        offset,
    }
}

// SPLOOPD ii=4 at 0xc203_7a50 with its parallel setup packet. The
// setup loads ILC from B4 = 8 and computes A4 = A5 + 8. SPMASK L2
// (`0x2ce6`) masks MV .L2 A5,B5 once; SPMASK L1,L2 (`0x2ce7`) masks
// MV .L2 A3,B4 and ADD 8,A3,A3 once. The two LDNDW and two STNDW
// instructions repeat. NOP 1 at 0xc203_7a6a places the stores at
// stages 6 and 7, five cycles after the loads at stages 0 and 1.
const SCHEDULE: &[ScheduleOp] = &[
    op(0xc203_7a50, 0x0de7, true, true, HEADER_A, Role::Marker, 0),
    op(0xc203_7a52, 0xda6f, true, true, HEADER_A, Role::Setup, 0),
    op(0xc203_7a54, 0x06c0, true, false, HEADER_A, Role::Setup, 0),
    op(0xc203_7a56, 0x2ce6, true, true, HEADER_A, Role::Mask, 0),
    op(0xc203_7a58, 0xb2c7, true, true, HEADER_A, Role::Once, 0),
    op(0xc203_7a5a, 0x2c7c, true, false, HEADER_A, Role::Body, 0),
    op(0xc203_7a60, 0x3cfd, true, false, HEADER_B, Role::Body, 1),
    op(0xc203_7a62, 0x0c6e, true, false, HEADER_B, Role::Nop, 2),
    op(0xc203_7a64, 0x2ce7, true, true, HEADER_B, Role::Mask, 3),
    op(0xc203_7a66, 0x91c7, true, true, HEADER_B, Role::Once, 3),
    op(0xc203_7a68, 0x05b0, true, false, HEADER_B, Role::Once, 3),
    op(0xc203_7a6a, 0x2c6e, true, false, HEADER_B, Role::Nop, 4),
    op(0xc203_7a6c, 0x3c75, true, false, HEADER_B, Role::Body, 6),
    op(0xc203_7a6e, 0x1c66, true, true, HEADER_B, Role::Kernel, 7),
    op(
        0xc203_7a70,
        0x038c_5774,
        false,
        false,
        HEADER_B,
        Role::Body,
        7,
    ),
];

// TI SPRUFE8B Appendix H-8: SPMASK unit mask fields. D2,D1 are bits
// 15:14, S2,S1 are bits 9:8, L2 is bit 7 and L1 is bit 0.
const fn spmask_units(bits: u32) -> (bool, bool, bool, bool, bool, bool) {
    (
        bits & 0x8000 != 0,
        bits & 0x4000 != 0,
        bits & 0x0200 != 0,
        bits & 0x0100 != 0,
        bits & 0x0080 != 0,
        bits & 0x0001 != 0,
    )
}

// TI SPRUFE8B Figures G-1/G-2: compact MV unit is bits 4:3 and side is
// bit 0. Figure D-5: L3i ADD is on the side selected by bit 0.
const fn mv_unit(bits: u32) -> (u32, bool) {
    ((bits >> 3) & 3, bits & 1 != 0)
}

const fn l3i_side(bits: u32) -> bool {
    bits & 1 != 0
}

impl Cpu {
    fn validate_worker_schedule(&self) -> Result<()> {
        for (index, &schedule) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, schedule.pc)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |&next| next.pc);
            ensure!(
                op.pc == schedule.pc
                    && op.bits == schedule.bits
                    && op.short == schedule.short
                    && op.parallel == schedule.parallel
                    && op.header == schedule.header
                    && op.next == next,
                "unexpected DSP worker frame op at {:#010x}",
                schedule.pc
            );
        }
        for &schedule in SCHEDULE {
            let header_address = (schedule.pc & !0x1f) + 0x1c;
            ensure!(
                self.memory.load(header_address, 4)? == u64::from(schedule.header),
                "unexpected DSP worker frame header at {header_address:#010x}"
            );
        }
        let (d2, d1, s2, s1, l2, l1) = spmask_units(0x2ce6);
        ensure!(
            !d2 && !d1 && !s2 && !s1 && l2 && !l1,
            "DSP worker frame SPMASK is not L2 only"
        );
        let (d2, d1, s2, s1, l2, l1) = spmask_units(0x2ce7);
        ensure!(
            !d2 && !d1 && !s2 && !s1 && l2 && l1,
            "DSP worker frame SPMASK is not L1,L2"
        );
        ensure!(
            mv_unit(0xb2c7) == (0, true) && mv_unit(0x91c7) == (0, true) && !l3i_side(0x05b0),
            "DSP worker frame masked instruction units changed"
        );
        Ok(())
    }

    fn worker_frame_setup(&mut self) -> Result<(u32, u32)> {
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.ilc == ILC && self.regs.read(true, 4)? == ILC,
            "unexpected DSP worker frame loop count {} from B4 {}",
            self.regs.ilc,
            self.regs.read(true, 4)?
        );
        let source = self.regs.read(false, 5)?;
        let source_end = source
            .checked_add(COPY_BYTES)
            .context("DSP worker frame source overflow")?;
        ensure!(
            source >= SOURCE_START && source_end <= SOURCE_END,
            "unexpected DSP worker frame source range {source:#010x}"
        );
        ensure!(
            self.regs.read(false, 4)? == source + 8,
            "DSP worker frame setup did not compute A4 = A5 + 8"
        );
        let destination = self.regs.read(false, 3)?;
        let destination_end = destination
            .checked_add(COPY_BYTES)
            .context("DSP worker frame destination overflow")?;
        ensure!(
            (0..CHANNEL_COUNT).any(|channel| {
                CHANNEL_BASE
                    .checked_add(channel * CHANNEL_STRIDE)
                    .is_some_and(|base| base == destination)
            }),
            "unexpected DSP worker frame channel"
        );
        ensure!(
            destination_end <= source || source_end <= destination,
            "DSP worker frame source overlaps destination"
        );
        Ok((source, destination))
    }

    fn check_worker_copy(&self, source: u32, destination: u32) -> Result<()> {
        ensure!(
            self.regs.read(false, 4)? == source + 8 + COUNT * 16
                && self.regs.read(true, 5)? == source + COUNT * 16
                && self.regs.read(true, 4)? == destination + COUNT * 16
                && self.regs.read(false, 3)? == destination + 8 + COUNT * 16,
            "DSP worker frame pointers did not advance"
        );
        let last_a = self.memory.load(source + 0x88, 8)?;
        let last_b = self.memory.load(source + 0x80, 8)?;
        let loaded_a =
            u64::from(self.regs.read(false, 6)?) | (u64::from(self.regs.read(false, 7)?) << 32);
        let loaded_b =
            u64::from(self.regs.read(true, 6)?) | (u64::from(self.regs.read(true, 7)?) << 32);
        ensure!(
            loaded_a == last_a && loaded_b == last_b,
            "DSP worker frame last loads disagree with source"
        );
        for offset in (0..COPY_BYTES).step_by(8) {
            ensure!(
                self.memory.load(destination + offset, 8)?
                    == self.memory.load(source + offset, 8)?,
                "DSP worker frame copy mismatch at offset {offset:#x}"
            );
        }
        Ok(())
    }

    // The guest's slow-data frame loop copies COUNT 16-byte chunks from
    // A5 to the channel's DDR scratch buffer at A3. The SPLOOPD ii=4
    // marker adds one iteration to ILC loaded from B4 = 8, so the loop
    // runs nine iterations. The masked setup instructions run once:
    // B5 = A5, B4 = A3 and A3 = A3 + 8. Each iteration loads two
    // doublewords and stores them interleaved, so the destination
    // receives the source bytes in order.
    pub(super) fn worker_frame_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP worker frame loop at {:#010x}",
            self.pc
        );
        self.validate_worker_schedule()?;
        let (source, destination) = self.worker_frame_setup()?;
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let mut once = Vec::new();
        let mut body = Vec::new();
        for &schedule in SCHEDULE {
            match schedule.role {
                Role::Once => once.push((schedule.offset, fetch(&self.memory.bytes, schedule.pc)?)),
                Role::Body => body.push((schedule.offset, fetch(&self.memory.bytes, schedule.pc)?)),
                Role::Marker | Role::Setup | Role::Mask | Role::Nop | Role::Kernel => {}
            }
        }
        let end = fetch(&self.memory.bytes, 0xc203_7a70)?;
        self.filter_loop(STEP, COUNT, &once, &body, end)?;
        self.check_worker_copy(source, destination)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::engine::Load;
    use crate::dsp::reset::prefix::Trace;

    const SOURCE: u32 = 0x1183_bbe0;
    const DESTINATION: u32 = CHANNEL_BASE;

    fn pattern() -> Result<[u8; 144]> {
        let mut bytes = [0_u8; 144];
        for (index, slot) in bytes.iter_mut().enumerate() {
            let i = u8::try_from(index)?;
            *slot = i.wrapping_mul(37).wrapping_add(0x5a).wrapping_mul(13) ^ (i << 3);
        }
        for (slot, value) in bytes.iter_mut().zip([0x00, 0xff, 0x80, 0x7f, 0x01, 0xfe]) {
            *slot = value;
        }
        for (slot, value) in bytes.iter_mut().rev().zip([0xff, 0x00, 0x7f, 0x80]) {
            *slot = value;
        }
        Ok(bytes)
    }

    fn file_offset(address: u32) -> Result<usize> {
        if address >= 0xc200_0000 {
            return Ok(0x60000 + usize::try_from(address - 0xc200_0000)?);
        }
        Ok(usize::try_from(address - 0x1180_0000)?)
    }

    fn put(image: &mut [u8], address: u32, width: usize, value: u64) -> Result<()> {
        let offset = file_offset(address)?;
        let bytes = value.to_le_bytes();
        let payload = bytes.get(..width).context("short worker test write")?;
        image
            .get_mut(offset..offset + width)
            .context("short worker test image")?
            .copy_from_slice(payload);
        Ok(())
    }

    fn install(image: &mut [u8]) -> Result<()> {
        for &schedule in SCHEDULE {
            let width = if schedule.short { 2 } else { 4 };
            let value = if schedule.short {
                u64::from(schedule.bits)
            } else {
                u64::from(schedule.bits | u32::from(schedule.parallel))
            };
            put(image, schedule.pc, width, value)?;
            let header_address = (schedule.pc & !0x1f) + 0x1c;
            put(image, header_address, 4, u64::from(schedule.header))?;
        }
        Ok(())
    }

    fn make_cpu(source: u32, destination: u32, bytes: &[u8; 144]) -> Result<Cpu> {
        let mut image = vec![0; 0x10_0000];
        install(&mut image)?;
        for (index, &byte) in bytes.iter().enumerate() {
            let address = source
                .checked_add(u32::try_from(index)?)
                .context("worker frame test source overflow")?;
            put(&mut image, address, 1, u64::from(byte))?;
        }
        for offset in 0..COPY_BYTES {
            put(&mut image, destination + offset, 1, 0xaa)?;
        }
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        cpu.ddr_scratch = true;
        cpu.regs.write(false, 5, source)?;
        cpu.regs.write(false, 4, source + 8)?;
        cpu.regs.write(false, 3, destination)?;
        cpu.regs.write(true, 4, ILC)?;
        cpu.regs.ilc = ILC;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 6, 0xdead_beef)?;
        cpu.regs.write(true, 7, 0xdead_beef)?;
        cpu.regs.write(false, 6, 0xdead_beef)?;
        cpu.regs.write(false, 7, 0xdead_beef)?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn check_copy(cpu: &Cpu, source: u32, destination: u32, bytes: &[u8; 144]) -> Result<()> {
        assert_eq!(cpu.pc, END, "wrong worker frame return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(
            cpu.clock,
            (COUNT - 1) * STEP + 7 + 1,
            "wrong worker frame cycle count"
        );
        assert_eq!(
            cpu.progress.packets,
            (COUNT - 1) * STEP + 7 + 1,
            "wrong worker frame packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong worker frame loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong worker frame iteration count"
        );
        assert_eq!(cpu.progress.compact, 30, "wrong worker frame compact count");
        assert_eq!(cpu.progress.wide, 9, "wrong worker frame wide count");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            source + 8 + COUNT * 16,
            "A4 did not advance"
        );
        assert_eq!(
            cpu.regs.read(true, 5)?,
            source + COUNT * 16,
            "B5 did not advance"
        );
        assert_eq!(
            cpu.regs.read(true, 4)?,
            destination + COUNT * 16,
            "B4 did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            destination + 8 + COUNT * 16,
            "A3 did not advance"
        );
        let tail_a = bytes.get(0x88..0x90).context("short worker tail A")?;
        let tail_b = bytes.get(0x80..0x88).context("short worker tail B")?;
        let low_a = u32::from_le_bytes(tail_a.get(..4).context("short low A")?.try_into()?);
        let high_a = u32::from_le_bytes(tail_a.get(4..).context("short high A")?.try_into()?);
        let low_b = u32::from_le_bytes(tail_b.get(..4).context("short low B")?.try_into()?);
        let high_b = u32::from_le_bytes(tail_b.get(4..).context("short high B")?.try_into()?);
        assert_eq!(cpu.regs.read(false, 6)?, low_a, "wrong final A6");
        assert_eq!(cpu.regs.read(false, 7)?, high_a, "wrong final A7");
        assert_eq!(cpu.regs.read(true, 6)?, low_b, "wrong final B6");
        assert_eq!(cpu.regs.read(true, 7)?, high_b, "wrong final B7");
        for (index, &byte) in bytes.iter().enumerate() {
            let address = destination + u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(address, 1)?,
                u64::from(byte),
                "wrong worker frame byte {index}"
            );
            let source_address = source + u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(source_address, 1)?,
                u64::from(byte),
                "changed worker frame source byte {index}"
            );
        }
        ensure!(cpu.loads.is_empty(), "pending worker frame load");
        ensure!(cpu.branches.is_empty(), "pending worker frame branch");
        Ok(())
    }

    #[test]
    fn worker_frame_loop_matches_scalar_copy_and_control() -> Result<(), Box<dyn std::error::Error>>
    {
        let bytes = pattern()?;
        for destination in [CHANNEL_BASE, CHANNEL_BASE + CHANNEL_STRIDE] {
            let mut cpu = make_cpu(SOURCE, destination, &bytes)?;
            cpu.worker_frame_loop()?;
            check_copy(&cpu, SOURCE, destination, &bytes)?;
        }
        Ok(())
    }

    #[test]
    fn worker_frame_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &schedule) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu(SOURCE, DESTINATION, &pattern()?)?;
            let width = if schedule.short { 2 } else { 4 };
            let offset = file_offset(schedule.pc)?;
            let current = cpu
                .memory
                .bytes
                .get(offset..offset + width)
                .context("short worker op")?;
            let mut changed = [0_u8; 4];
            changed
                .get_mut(..width)
                .context("short worker op width")?
                .copy_from_slice(current);
            let value = u32::from_le_bytes(changed) ^ 2;
            put(&mut cpu.memory.bytes, schedule.pc, width, u64::from(value))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.worker_frame_loop().is_err(),
                "accepted changed worker op {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed worker op {mutation} wrote memory"
            );
        }
        for &schedule in SCHEDULE {
            let mut cpu = make_cpu(SOURCE, DESTINATION, &pattern()?)?;
            let header_address = (schedule.pc & !0x1f) + 0x1c;
            let header = cpu.memory.load(header_address, 4)?;
            put(&mut cpu.memory.bytes, header_address, 4, header ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.worker_frame_loop().is_err(),
                "accepted changed worker header at {header_address:#010x}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed worker header wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn worker_frame_loop_rejects_bad_state_and_ranges() -> Result<(), Box<dyn std::error::Error>> {
        for mutation in 0..16 {
            let mut cpu = make_cpu(SOURCE, DESTINATION, &pattern()?)?;
            match mutation {
                0 => cpu.regs.ilc = ILC - 1,
                1 => cpu.regs.write(true, 4, ILC - 1)?,
                2 => cpu.regs.write(false, 4, SOURCE + 16)?,
                3 => cpu.regs.write(false, 5, SOURCE_END - COPY_BYTES + 8)?,
                4 => cpu.regs.write(false, 3, CHANNEL_BASE + 8)?,
                5 => cpu
                    .regs
                    .write(false, 3, CHANNEL_BASE + 2 * CHANNEL_STRIDE)?,
                6 => cpu.progress.packets = 1_250_000 - 40 + 1,
                7 => cpu.regs.write(false, 5, SOURCE_START - 8)?,
                8 => cpu.regs.write(false, 3, 0xc203_0000)?,
                9 => put(&mut cpu.memory.bytes, 0xc203_7a58, 2, 0xb2c6)?,
                10 => put(&mut cpu.memory.bytes, 0xc203_7a68, 2, 0x05b1)?,
                11 => put(&mut cpu.memory.bytes, 0xc203_7a70, 4, 0x038c_5775)?,
                12 => cpu.branches.push_back((0, 0)),
                13 => cpu.link = Some(false),
                14 => cpu.loop_start = Some(ENTRY),
                _ => cpu.loads.push_back(Load {
                    due: cpu.clock + 5,
                    bank: false,
                    reg: 0,
                    pair: false,
                    value: 0,
                }),
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.worker_frame_loop().is_err(),
                "accepted bad worker state {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "bad worker state {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn worker_frame_loop_units_and_masks_match_ti() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            spmask_units(0x2ce6),
            (false, false, false, false, true, false)
        );
        assert_eq!(
            spmask_units(0x2ce7),
            (false, false, false, false, true, true)
        );
        assert_eq!(mv_unit(0xb2c7), (0, true));
        assert_eq!(mv_unit(0x91c7), (0, true));
        assert!(!l3i_side(0x05b0));
        let masks = [0x2c7c_u32, 0x3cfd, 0x3c75, 0x038c_5774];
        let (a_load, rest) = masks.split_first().ok_or("missing LDNDW mask list")?;
        let (b_load, rest) = rest.split_first().ok_or("missing STNDW mask list")?;
        let (b_store, rest) = rest.split_first().ok_or("missing STNDW mask list")?;
        let a_store = rest.first().ok_or("missing STNDW A mask")?;
        assert_eq!(a_load & 1, 0, "LDNDW A6:A7,*A4++ must use the A side");
        assert_eq!(b_load & 1, 1, "LDNDW B6:B7,*B5++ must use the B side");
        assert_eq!(b_store & 1, 1, "STNDW B6:B7,*B4++ must use the B side");
        assert_eq!(a_store & 0x80, 0, "STNDW A6:A7,*A3++ must use the A side");
        assert_eq!(ILC + 1, COUNT);
        assert_eq!(COUNT, 9);
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS"]
    fn worker_frame_loop_matches_stock_v103_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        let cpu = Cpu::start(
            &data,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        for &schedule in SCHEDULE {
            let op = fetch(&cpu.memory.bytes, schedule.pc)?;
            assert_eq!(
                (op.bits, op.short, op.parallel, op.header),
                (
                    schedule.bits,
                    schedule.short,
                    schedule.parallel,
                    schedule.header
                ),
                "stock worker op at {:#010x}",
                schedule.pc
            );
        }
        Ok(())
    }
}
