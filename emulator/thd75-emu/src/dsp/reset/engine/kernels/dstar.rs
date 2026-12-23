// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR task 4 scatter loop at `0x1180_d6a0`.

#[cfg(test)]
use super::super::dstar::checkpoint;
use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0x1180_d6a6;
const END: u32 = 0x1180_d6c0;
const STEP: u32 = 6;
const COUNT: u32 = 660;
const HEADER: u32 = 0xe160_008b;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;

// The SPLOOPD marker, its parallel setup packet, the body through the
// SPKERNEL, and the final store. The setup packet copies B9 to B5 and
// loads ILC from the old B5 in parallel, so the loop reads from B9 and
// uses the old B5 as the iteration count minus the SPLOOPD bias.
const SCHEDULE: &[(u32, u32, bool, bool)] = &[
    (0x1180_d6a0, 0x0ee7, true, true),
    (0x1180_d6a2, 0xa487, true, true),
    (0x1180_d6a4, 0xdaef, true, false),
    (0x1180_d6a6, 0x1ecd, true, true),
    (0x1180_d6a8, 0x0190_3604, false, false),
    (0x1180_d6ac, 0x4c6e, true, false),
    (0x1180_d6ae, 0x2c67, true, true),
    (0x1180_d6b0, 0x02d8_1fd8, false, false),
    (0x1180_d6b4, 0x020c_aa36, false, false),
    (0x1180_d6b8, 0x0003_4000, false, false),
];

// D-STAR task 4 header copies. Band A runs at `0x1181_87c0` and band B
// at `0x1181_8900`. Each SPLOOPD marker and parallel setup packet at
// entry - 10 copies A5 to A6 and loads ILC from B4. SPLOOPD ii=2 adds
// two iterations to ILC, so B4 = 3 runs five doublewords. SPMASK S1 at
// entry + 6 masks MVK .S1 and SPMASK S1 at entry + 12 masks MVKH .S1;
// together they build the destination pointer once. The LDNDW and STNDW
// repeat. Band B uses the alternate destination immediate at entry + 8.
const COPY_STEP: u32 = 2;
const COPY_COUNT: u32 = 5;
const COPY_HEADER_A: u32 = 0xef06_9880;
const COPY_HEADER_B: u32 = 0xe440_0808;

struct CopyLoop {
    entry: u32,
    end: u32,
    destination: u32,
    schedule: &'static [(u32, u32, bool, bool, u32)],
}

const COPY_SCHEDULE_A: &[(u32, u32, bool, bool, u32)] = &[
    (0x1181_87b6, 0x0ce7, true, true, COPY_HEADER_A),
    (0x1181_87b8, 0xc2c6, true, true, COPY_HEADER_A),
    (0x1181_87ba, 0xda6f, true, false, COPY_HEADER_A),
    (0x1181_87c0, 0x0298_3724, false, false, COPY_HEADER_B),
    (0x1181_87c4, 0x0c6e, true, false, COPY_HEADER_B),
    (0x1181_87c6, 0x2d66, true, true, COPY_HEADER_B),
    (0x1181_87c8, 0x01d0_8428, false, false, COPY_HEADER_B),
    (0x1181_87cc, 0x0013_0000, false, true, COPY_HEADER_B),
    (0x1181_87d0, 0x0188_c168, false, false, COPY_HEADER_B),
    (0x1181_87d4, 0x0c6e, true, false, COPY_HEADER_B),
    (0x1181_87d6, 0x9c66, true, true, COPY_HEADER_B),
    (0x1181_87d8, 0x028c_3774, false, false, COPY_HEADER_B),
];

const COPY_SCHEDULE_B: &[(u32, u32, bool, bool, u32)] = &[
    (0x1181_88f6, 0x0ce7, true, true, COPY_HEADER_A),
    (0x1181_88f8, 0xc2c6, true, true, COPY_HEADER_A),
    (0x1181_88fa, 0xda6f, true, false, COPY_HEADER_A),
    (0x1181_8900, 0x0298_3724, false, false, COPY_HEADER_B),
    (0x1181_8904, 0x0c6e, true, false, COPY_HEADER_B),
    (0x1181_8906, 0x2d66, true, true, COPY_HEADER_B),
    (0x1181_8908, 0x01d1_4028, false, false, COPY_HEADER_B),
    (0x1181_890c, 0x0013_0000, false, true, COPY_HEADER_B),
    (0x1181_8910, 0x0188_c168, false, false, COPY_HEADER_B),
    (0x1181_8914, 0x0c6e, true, false, COPY_HEADER_B),
    (0x1181_8916, 0x9c66, true, true, COPY_HEADER_B),
    (0x1181_8918, 0x028c_3774, false, false, COPY_HEADER_B),
];

const COPY_LOOPS: &[CopyLoop] = &[
    CopyLoop {
        entry: 0x1181_87c0,
        end: 0x1181_87e0,
        destination: 0x1182_a108,
        schedule: COPY_SCHEDULE_A,
    },
    CopyLoop {
        entry: 0x1181_8900,
        end: 0x1181_8920,
        destination: 0x1182_a280,
        schedule: COPY_SCHEDULE_B,
    },
];

// The guest's valid D-STAR header notification builders at 0x80003d40
// (band A) and 0x80003dc0 (band B) copy 41 bytes from the L2 header
// buffer to the shared header buffer before writing the mailbox header.
// Each SPLOOPD marker and parallel setup packet at entry - 8 sets A6
// from two immediates and loads ILC from B4 = 3. SPLOOPD ii=2 adds two
// iterations, so the loop copies five doublewords. SPMASK S2 at entry
// and entry + 8 masks the two B5 immediates; SPMASK L1 at entry + 20
// masks the A3 = B5 move. The LDNDW and STNDW repeat. The final byte is
// copied after the loop.
const VALID_COPY_STEP: u32 = 2;
const VALID_COPY_COUNT: u32 = 5;
const VALID_COPY_BYTES: u32 = 41;
const VALID_HEADER_A: u32 = 0xe544_0888;
const VALID_HEADER_B: u32 = 0xe260_0102;
const SHARED_START: u32 = 0x8000_0000;
const SHARED_END: u32 = 0x8002_0000;
const VALID_MVK_OFFSET: u32 = 10;
const VALID_LOAD_OFFSET: u32 = 14;
const VALID_MVKH_OFFSET: u32 = 18;
const VALID_MV_OFFSET: u32 = 30;
const VALID_STORE_OFFSET: u32 = 38;

struct ValidHeaderLoop {
    entry: u32,
    end: u32,
    source: u32,
    destination: u32,
    mvk: u32,
}

const VALID_HEADER_LOOPS: &[ValidHeaderLoop] = &[
    ValidHeaderLoop {
        entry: 0x8000_3d4e,
        end: 0x8000_3d70,
        source: 0x1182_a108,
        destination: 0x8000_0c10,
        mvk: 0x0286_082a,
    },
    ValidHeaderLoop {
        entry: 0x8000_3dce,
        end: 0x8000_3df0,
        source: 0x1182_a280,
        destination: 0x8000_1010,
        mvk: 0x0288_082a,
    },
];

// Offsets from the SPLOOPD marker at entry - 8. The MVK bits are zero
// because each band encodes its own destination low halfword.
const VALID_SCHEDULE: &[(u32, u32, bool, bool, u32)] = &[
    (0, 0x0000_0ce7, true, true, VALID_HEADER_A),
    (2, 0x0308_c168, false, true, VALID_HEADER_A),
    (6, 0x0000_da6f, true, false, VALID_HEADER_A),
    (8, 0x0000_2e66, true, true, VALID_HEADER_A),
    (VALID_MVK_OFFSET, 0, false, true, VALID_HEADER_A),
    (VALID_LOAD_OFFSET, 0x0000_0d5c, true, false, VALID_HEADER_A),
    (16, 0x0000_2e66, true, true, VALID_HEADER_A),
    (VALID_MVKH_OFFSET, 0x02c0_006a, false, false, VALID_HEADER_A),
    (26, 0x0000_0c6e, true, false, VALID_HEADER_B),
    (28, 0x0000_2c67, true, true, VALID_HEADER_B),
    (VALID_MV_OFFSET, 0x0000_72c6, true, false, VALID_HEADER_B),
    (32, 0x0000_0c6e, true, false, VALID_HEADER_B),
    (34, 0x0003_4000, false, true, VALID_HEADER_B),
    (
        VALID_STORE_OFFSET,
        0x028c_3774,
        false,
        false,
        VALID_HEADER_B,
    ),
];

impl Cpu {
    // The guest scatters COUNT bytes from B5 into the table at B22
    // using the halfword offsets at A4. SPLOOPD ii=6 adds one
    // iteration to ILC, so the old B5 holds COUNT - 1. SPMASK at d6ae
    // masks the ALU move at d6b0, which initializes A5 = B22 once; the
    // store at stage 5 consumes the byte and offset loaded at stage 0.
    pub(super) fn dstar_scatter_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR scatter loop at {:#010x}",
            self.pc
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
                "unexpected DSP D-STAR scatter op at {address:#010x}"
            );
        }
        ensure!(
            self.memory.load(0x1180_d6bc, 4)? == u64::from(HEADER),
            "unexpected DSP D-STAR scatter header"
        );
        self.retire()?;
        self.check_loop_entry()?;
        let count = self
            .regs
            .ilc
            .checked_add(1)
            .context("DSP D-STAR scatter loop count overflow")?;
        ensure!(
            count == COUNT,
            "unexpected DSP D-STAR scatter loop count {}",
            self.regs.ilc
        );
        let source = self.regs.read(true, 5)?;
        ensure!(
            source == self.regs.read(true, 9)?,
            "DSP D-STAR scatter setup did not copy B9 to B5"
        );
        let source_end = source
            .checked_add(COUNT)
            .context("DSP D-STAR scatter source overflow")?;
        ensure!(
            source >= RAM_START && source_end <= RAM_END,
            "unexpected DSP D-STAR scatter source range {source:#010x}"
        );
        let offsets = self.regs.read(false, 4)?;
        let offsets_end = offsets
            .checked_add(COUNT * 2)
            .context("DSP D-STAR scatter offset overflow")?;
        ensure!(
            offsets.is_multiple_of(2) && offsets >= RAM_START && offsets_end <= RAM_END,
            "unexpected DSP D-STAR scatter offset range {offsets:#010x}"
        );
        let base = self.regs.read(true, 22)?;
        let base_end = base
            .checked_add(COUNT)
            .context("DSP D-STAR scatter base overflow")?;
        ensure!(
            base >= RAM_START && base_end <= RAM_END,
            "unexpected DSP D-STAR scatter base range {base:#010x}"
        );
        ensure!(
            base_end <= source || source_end <= base,
            "DSP D-STAR scatter source overlaps destination"
        );
        ensure!(
            base_end <= offsets || offsets_end <= base,
            "DSP D-STAR scatter offsets overlap destination"
        );
        for index in 0..COUNT {
            let address = offsets
                .checked_add(index * 2)
                .context("DSP D-STAR scatter offset address overflow")?;
            let offset = u32::try_from(self.memory.load(address, 2)?)?;
            ensure!(
                offset < COUNT,
                "unexpected DSP D-STAR scatter offset {offset:#x} at index {index}"
            );
        }
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let masked = fetch(&self.memory.bytes, 0x1180_d6b0)?;
        let load = fetch(&self.memory.bytes, 0x1180_d6a6)?;
        let offset = fetch(&self.memory.bytes, 0x1180_d6a8)?;
        let store = fetch(&self.memory.bytes, 0x1180_d6b4)?;
        let kernel = fetch(&self.memory.bytes, 0x1180_d6b8)?;
        let once = [(4, masked)];
        let body = [(0, load), (0, offset), (5, store)];
        self.filter_loop(STEP, COUNT, &once, &body, kernel)?;
        #[cfg(test)]
        checkpoint::check(checkpoint::Point::AfterScatter)?;
        Ok(())
    }

    // The guest copies five doublewords from A5 to the destination
    // built by the masked MVK/MVKH pair. The setup packet already ran
    // in `issue`, so A6 equals A5 and ILC equals B4 = 3. SPLOOPD ii=2
    // adds two iterations. The LDNDW at stage 0 matures five cycles
    // later, exactly when the STNDW at stage 5 consumes A4:A5.
    pub(super) fn dstar_header_copy_loop(&mut self) -> Result<()> {
        let entry = COPY_LOOPS
            .iter()
            .find(|entry| entry.entry == self.pc)
            .with_context(|| {
                format!(
                    "unexpected DSP D-STAR header copy loop at {:#010x}",
                    self.pc
                )
            })?;
        for (index, &(address, bits, short, parallel, header)) in entry.schedule.iter().enumerate()
        {
            let op = fetch(&self.memory.bytes, address)?;
            let next = entry
                .schedule
                .get(index + 1)
                .map_or(entry.end, |&(next, ..)| next);
            ensure!(
                op.pc == address
                    && op.bits == bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.next == next
                    && op.header == header,
                "unexpected DSP D-STAR header copy op at {address:#010x}"
            );
        }
        for &(address, _, _, _, header) in entry.schedule {
            let header_address = (address & !0x1f) + 0x1c;
            ensure!(
                self.memory.load(header_address, 4)? == u64::from(header),
                "unexpected DSP D-STAR header copy header at {header_address:#010x}"
            );
        }
        self.retire()?;
        self.check_loop_entry()?;
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP D-STAR header copy loop count overflow")?;
        ensure!(
            count == COPY_COUNT && self.regs.read(true, 4)? == COPY_COUNT - 2,
            "unexpected DSP D-STAR header copy loop count {}",
            self.regs.ilc
        );
        let source = self.regs.read(false, 5)?;
        ensure!(
            source == self.regs.read(false, 6)?,
            "DSP D-STAR header copy setup did not copy A5 to A6"
        );
        let source_end = source
            .checked_add(COPY_COUNT * 8)
            .context("DSP D-STAR header copy source overflow")?;
        ensure!(
            source >= RAM_START && source_end <= RAM_END,
            "unexpected DSP D-STAR header copy source range {source:#010x}"
        );
        let destination = entry.destination;
        let destination_end = destination
            .checked_add(COPY_COUNT * 8)
            .context("DSP D-STAR header copy destination overflow")?;
        ensure!(
            destination >= RAM_START && destination_end <= RAM_END,
            "unexpected DSP D-STAR header copy destination range {destination:#010x}"
        );
        ensure!(
            destination_end <= source || source_end <= destination,
            "DSP D-STAR header copy source overlaps destination"
        );
        self.progress.loops += 1;
        self.progress.iterations += COPY_COUNT;
        let load = fetch(&self.memory.bytes, entry.entry)?;
        let mvk = fetch(&self.memory.bytes, entry.entry + 8)?;
        let mvkh = fetch(&self.memory.bytes, entry.entry + 16)?;
        let store = fetch(&self.memory.bytes, entry.entry + 24)?;
        let once = [(2, mvk), (3, mvkh)];
        let body = [(0, load), (5, store)];
        self.filter_loop(COPY_STEP, COPY_COUNT, &once, &body, store)?;
        Ok(())
    }

    // The guest copies five doublewords from the L2 header buffer to
    // the shared header buffer. The setup packet already ran in `issue`,
    // so A6 holds the band source and ILC equals B4 = 3. SPLOOPD ii=2
    // adds two iterations. The masked MVK/MVKH pair builds B5 and the
    // masked move copies it to A3 once. The LDNDW at stage 0 matures
    // five cycles later, exactly when the STNDW at stage 5 consumes
    // A5:A4. The final byte is copied after the loop.
    pub(super) fn valid_header_copy_loop(&mut self) -> Result<()> {
        let entry = VALID_HEADER_LOOPS
            .iter()
            .find(|entry| entry.entry == self.pc)
            .with_context(|| {
                format!("unexpected DSP valid header copy loop at {:#010x}", self.pc)
            })?;
        let marker = entry.entry.wrapping_sub(8);
        for (index, &(offset, bits, short, parallel, header)) in VALID_SCHEDULE.iter().enumerate() {
            let address = marker.wrapping_add(offset);
            let expected_bits = if bits == 0 { entry.mvk } else { bits };
            let op = fetch(&self.memory.bytes, address)?;
            let next = VALID_SCHEDULE
                .get(index + 1)
                .map_or(entry.end, |&(next, ..)| marker.wrapping_add(next));
            ensure!(
                op.pc == address
                    && op.bits == expected_bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.next == next
                    && op.header == header,
                "unexpected DSP valid header copy op at {address:#010x}"
            );
        }
        for &(offset, _, _, _, header) in VALID_SCHEDULE {
            let address = marker.wrapping_add(offset);
            let header_address = (address & !0x1f) + 0x1c;
            ensure!(
                self.memory.load(header_address, 4)? == u64::from(header),
                "unexpected DSP valid header copy header at {header_address:#010x}"
            );
        }
        self.retire()?;
        self.check_loop_entry()?;
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP valid header copy loop count overflow")?;
        ensure!(
            count == VALID_COPY_COUNT && self.regs.read(true, 4)? == VALID_COPY_COUNT - 2,
            "unexpected DSP valid header copy loop count {}",
            self.regs.ilc
        );
        let source = self.regs.read(false, 6)?;
        ensure!(
            source == entry.source,
            "unexpected DSP valid header copy source {source:#010x}"
        );
        let source_end = source
            .checked_add(VALID_COPY_BYTES)
            .context("DSP valid header copy source overflow")?;
        ensure!(
            source >= RAM_START && source_end <= RAM_END,
            "unexpected DSP valid header copy source range {source:#010x}"
        );
        let destination = entry.destination;
        let destination_end = destination
            .checked_add(VALID_COPY_BYTES)
            .context("DSP valid header copy destination overflow")?;
        ensure!(
            destination >= SHARED_START && destination_end <= SHARED_END,
            "unexpected DSP valid header copy destination range {destination:#010x}"
        );
        self.progress.loops += 1;
        self.progress.iterations += VALID_COPY_COUNT;
        let mvk = fetch(&self.memory.bytes, marker + VALID_MVK_OFFSET)?;
        let load = fetch(&self.memory.bytes, marker + VALID_LOAD_OFFSET)?;
        let mvkh = fetch(&self.memory.bytes, marker + VALID_MVKH_OFFSET)?;
        let mv = fetch(&self.memory.bytes, marker + VALID_MV_OFFSET)?;
        let store = fetch(&self.memory.bytes, marker + VALID_STORE_OFFSET)?;
        let once = [(0, mvk), (1, mvkh), (3, mv)];
        let body = [(0, load), (5, store)];
        self.filter_loop(VALID_COPY_STEP, VALID_COPY_COUNT, &once, &body, store)?;
        ensure!(
            self.regs.read(true, 5)? == destination
                && self.regs.read(false, 6)? == source + VALID_COPY_COUNT * 8
                && self.regs.read(false, 3)? == destination + VALID_COPY_COUNT * 8,
            "DSP valid header copy pointers did not advance"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COPY_COUNT, COPY_LOOPS, COUNT, CopyLoop, Cpu, END, ENTRY, RAM_END, RAM_START, SCHEDULE,
        STEP, VALID_COPY_BYTES, VALID_COPY_COUNT, VALID_HEADER_LOOPS, VALID_MVK_OFFSET,
        VALID_SCHEDULE, ValidHeaderLoop,
    };
    use crate::dsp::reset::{
        engine::{Access, ISSUE_LIMIT},
        prefix::Trace,
    };
    use anyhow::{Context as _, Result, ensure};

    const BASE: u32 = 0x1182_e9ec;
    const SOURCE_ADDR: u32 = 0x1182_edce;
    const OFFSETS_ADDR: u32 = 0x1183_a958;
    const PACKET: [u32; 8] = [
        0xa487_0ee7,
        0x1ecd_daef,
        0x0190_3604,
        0x2c67_4c6e,
        0x02d8_1fd8,
        0x020c_aa36,
        0x0003_4000,
        0xe160_008b,
    ];

    // Inverse of `reception/dstar/header.rs::interleave_position`.
    // The transmitted position maps back to the coded bit index.
    const fn inverse_interleave(position: usize) -> usize {
        if position < 336 {
            let column = position / 28;
            let row = position % 28;
            row * 24 + column
        } else {
            let offset = position - 336;
            let column = 12 + offset / 27;
            let row = offset % 27;
            row * 24 + column
        }
    }

    fn synthetic_source() -> Result<Vec<u8>> {
        let mut source = Vec::with_capacity(usize::try_from(COUNT)?);
        for index in 0..COUNT {
            let byte = u8::try_from(index & 0xff)?;
            source.push(byte.wrapping_mul(73).wrapping_add(19));
        }
        for (slot, value) in source.iter_mut().zip([0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff]) {
            *slot = value;
        }
        for (slot, value) in source.iter_mut().rev().zip([0xff, 0x80, 0x7f, 0x00]) {
            *slot = value;
        }
        ensure!(
            source.len() == usize::try_from(COUNT)?,
            "short D-STAR source vector"
        );
        let mut seen = [false; 256];
        for &byte in &source {
            let slot = seen
                .get_mut(usize::from(byte))
                .context("short D-STAR byte coverage")?;
            *slot = true;
        }
        ensure!(
            seen.iter().all(|&present| present),
            "synthetic D-STAR source misses a byte value"
        );
        Ok(source)
    }

    fn synthetic_offsets() -> Result<Vec<u16>> {
        (0..usize::try_from(COUNT)?)
            .map(|position| {
                u16::try_from(inverse_interleave(position))
                    .context("D-STAR interleave inverse overflow")
            })
            .collect()
    }

    fn configure_cpu(mut cpu: Cpu, source: &[u8]) -> Result<Cpu> {
        ensure!(
            source.len() == usize::try_from(COUNT)?,
            "short D-STAR source vector"
        );
        for (index, &byte) in source.iter().enumerate() {
            let address = SOURCE_ADDR + u32::try_from(index)?;
            cpu.memory.store(address, 1, u64::from(byte))?;
        }
        for index in 0..COUNT {
            cpu.memory.store(BASE + index, 1, u64::from(0xaa_u8))?;
        }
        cpu.regs.write(true, 5, SOURCE_ADDR)?;
        cpu.regs.write(true, 9, SOURCE_ADDR)?;
        cpu.regs.write(false, 4, OFFSETS_ADDR)?;
        cpu.regs.write(true, 22, BASE)?;
        cpu.regs.write(true, 4, 0xdead_beef)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.regs.ilc = COUNT - 1;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn make_cpu() -> Result<Cpu> {
        let source = synthetic_source()?;
        let offsets = synthetic_offsets()?;
        let mut cpu = Cpu::start(
            &vec![0; 0x40000],
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        for (index, &word) in PACKET.iter().enumerate() {
            let address = 0x1180_d6a0 + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        for (index, &offset) in offsets.iter().enumerate() {
            let address = OFFSETS_ADDR + u32::try_from(index)? * 2;
            cpu.memory.store(address, 2, u64::from(offset))?;
        }
        configure_cpu(cpu, &source)
    }

    fn check_scatter_memory(cpu: &Cpu, source: &[u8], offsets: &[u16]) -> Result<()> {
        ensure!(
            source.len() == usize::try_from(COUNT)? && offsets.len() == usize::try_from(COUNT)?,
            "short D-STAR scatter vectors"
        );
        let mut expected = vec![0xaa_u8; usize::try_from(COUNT)?];
        for (&byte, &offset) in source.iter().zip(offsets) {
            let slot = expected
                .get_mut(usize::from(offset))
                .context("short expected destination")?;
            *slot = byte;
        }
        assert_eq!(
            cpu.memory.changes.len(),
            usize::try_from(COUNT)?,
            "wrong D-STAR scatter store count"
        );
        ensure!(
            cpu.memory
                .changes
                .iter()
                .all(|&(address, _)| (BASE..BASE + COUNT).contains(&address)),
            "D-STAR scatter wrote outside its destination"
        );
        for (index, &byte) in expected.iter().enumerate() {
            let address = BASE + u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(address, 1)?,
                u64::from(byte),
                "wrong D-STAR scatter byte {index}"
            );
        }
        for (index, &byte) in source.iter().enumerate() {
            let address = SOURCE_ADDR + u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(address, 1)?,
                u64::from(byte),
                "changed D-STAR source byte {index}"
            );
        }
        for (index, &offset) in offsets.iter().enumerate() {
            let address = OFFSETS_ADDR + u32::try_from(index)? * 2;
            assert_eq!(
                cpu.memory.load(address, 2)?,
                u64::from(offset),
                "changed D-STAR offset {index}"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_scatter_loop_matches_the_scalar_permutation() -> Result<(), Box<dyn std::error::Error>>
    {
        let source = synthetic_source()?;
        let offsets = synthetic_offsets()?;
        let mut seen = vec![false; usize::try_from(COUNT)?];
        for position in 0..usize::try_from(COUNT)? {
            let index = inverse_interleave(position);
            let slot = seen.get_mut(index).context("short inverse interleave")?;
            if *slot {
                return Err(format!("duplicate D-STAR interleave index {index}").into());
            }
            *slot = true;
        }
        if !seen.iter().all(|&present| present) {
            return Err("D-STAR interleave inverse is not a permutation".into());
        }
        let mut cpu = make_cpu()?;
        // The live path loads A4 from 0x1182f06c just before the loop.
        // Retire that pending load at the loop's first cycle.
        cpu.memory.store(0x1182_f06c, 4, u64::from(OFFSETS_ADDR))?;
        cpu.regs.write(false, 4, 0x1182_f06c)?;
        cpu.access(0x1182_f06c, 4, false, 4, true, Access::Aligned)?;
        cpu.clock = 5;
        cpu.memory.changes.clear();
        cpu.dstar_scatter_loop()?;
        assert_eq!(cpu.pc, END, "wrong D-STAR scatter return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(
            cpu.clock,
            5 + COUNT * STEP,
            "wrong D-STAR scatter cycle count"
        );
        assert_eq!(
            cpu.progress.packets,
            COUNT * STEP,
            "wrong D-STAR scatter packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong D-STAR scatter loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong D-STAR scatter iteration count"
        );
        assert_eq!(
            cpu.progress.compact, COUNT,
            "wrong D-STAR scatter compact count"
        );
        assert_eq!(
            cpu.progress.wide,
            COUNT * 2 + 1,
            "masked instruction did not run once"
        );
        assert_eq!(
            cpu.regs.read(true, 5)?,
            SOURCE_ADDR + COUNT,
            "source pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 4)?,
            OFFSETS_ADDR + COUNT * 2,
            "offset pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 5)?,
            BASE,
            "masked setup did not set A5"
        );
        assert_eq!(
            cpu.regs.read(true, 4)?,
            u32::from(*source.last().context("empty D-STAR source")?),
            "wrong final source byte"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            u32::from(*offsets.last().context("empty D-STAR offsets")?),
            "wrong final offset"
        );
        Ok(check_scatter_memory(&cpu, &source, &offsets)?)
    }

    #[test]
    fn dstar_scatter_loop_rejects_changed_instructions_and_bad_operands()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu()?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_scatter_loop().is_err(),
                "accepted changed D-STAR op {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed D-STAR op {mutation} wrote memory"
            );
        }
        let mut cpu = make_cpu()?;
        let header = cpu.memory.load(0x1180_d6bc, 4)?;
        cpu.memory.store(0x1180_d6bc, 4, header ^ 2)?;
        cpu.memory.changes.clear();
        assert!(
            cpu.dstar_scatter_loop().is_err(),
            "accepted changed D-STAR header"
        );
        assert!(
            cpu.memory.changes.is_empty(),
            "changed D-STAR header wrote memory"
        );
        for mutation in 0..11 {
            let mut cpu = make_cpu()?;
            match mutation {
                0 => cpu.regs.ilc = COUNT - 2,
                1 => cpu.regs.write(true, 9, SOURCE_ADDR + 1)?,
                2 => {
                    cpu.regs.write(true, 5, RAM_END - COUNT + 1)?;
                    cpu.regs.write(true, 9, RAM_END - COUNT + 1)?;
                }
                3 => cpu.regs.write(false, 4, OFFSETS_ADDR + 1)?,
                4 => cpu.regs.write(false, 4, RAM_END - COUNT * 2 + 2)?,
                5 => cpu.regs.write(true, 22, RAM_END - COUNT + 1)?,
                6 => cpu
                    .memory
                    .store(OFFSETS_ADDR, 2, u64::from(u16::try_from(COUNT)?))?,
                7 => cpu.progress.packets = ISSUE_LIMIT - COUNT * STEP + 1,
                8 => cpu.regs.write(true, 22, SOURCE_ADDR)?,
                9 => cpu.regs.write(true, 22, OFFSETS_ADDR)?,
                _ => cpu.memory.store(0x1180_d6a6, 2, 0x1ece)?,
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_scatter_loop().is_err(),
                "accepted bad D-STAR operand {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "bad D-STAR operand {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS"]
    fn dstar_scatter_loop_matches_stock_v103_offsets() -> Result<(), Box<dyn std::error::Error>> {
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
        let mut actual = Vec::with_capacity(usize::try_from(COUNT)?);
        for position in 0..COUNT {
            let address = OFFSETS_ADDR + position * 2;
            actual.push(u16::try_from(cpu.memory.load(address, 2)?)?);
        }
        let expected = synthetic_offsets()?;
        if actual != expected {
            return Err("stock V1.03 offsets do not match the FEC interleaver inverse".into());
        }
        let source = synthetic_source()?;
        let mut cpu = configure_cpu(cpu, &source)?;
        cpu.dstar_scatter_loop()?;
        assert_eq!(cpu.pc, END, "wrong stock D-STAR scatter return PC");
        assert_eq!(
            cpu.clock,
            COUNT * STEP,
            "wrong stock D-STAR scatter cycle count"
        );
        assert_eq!(
            cpu.progress.packets,
            COUNT * STEP,
            "wrong stock D-STAR scatter packet count"
        );
        assert_eq!(
            cpu.progress.wide,
            COUNT * 2 + 1,
            "stock masked instruction did not run once"
        );
        assert_eq!(
            cpu.regs.read(false, 5)?,
            BASE,
            "stock masked setup did not set A5"
        );
        Ok(check_scatter_memory(&cpu, &source, &actual)?)
    }

    const COPY_SOURCE: u32 = 0x1183_89e8;

    fn pattern(seed: u8) -> Result<[u8; 40]> {
        let mut bytes = [0_u8; 40];
        for (index, slot) in bytes.iter_mut().enumerate() {
            let i = u8::try_from(index)?;
            *slot = i.wrapping_mul(37).wrapping_add(seed).wrapping_mul(13) ^ (i << 3);
        }
        for (slot, value) in bytes.iter_mut().zip([0x00, 0xff, 0x80, 0x7f, 0x01, 0xfe]) {
            *slot = value;
        }
        for (slot, value) in bytes.iter_mut().rev().zip([0xff, 0x00, 0x7f, 0x80]) {
            *slot = value;
        }
        Ok(bytes)
    }

    fn install_copy(cpu: &mut Cpu, entry: &CopyLoop) -> Result<()> {
        for &(address, bits, short, parallel, header) in entry.schedule {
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

    fn make_copy_cpu_at(
        entry: &CopyLoop,
        target: u32,
        source: u32,
        bytes: &[u8; 40],
    ) -> Result<Cpu> {
        let image = vec![0; 0x40000];
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target,
                ..Trace::default()
            },
        )?;
        install_copy(&mut cpu, entry)?;
        for other in COPY_LOOPS {
            for offset in 0..COPY_COUNT * 8 {
                cpu.memory.store(other.destination + offset, 1, 0xaa)?;
            }
        }
        for (index, &byte) in bytes.iter().enumerate() {
            let address = source
                .checked_add(u32::try_from(index)?)
                .context("D-STAR header copy test source overflow")?;
            cpu.memory.store(address, 1, u64::from(byte))?;
        }
        cpu.regs.write(false, 5, source)?;
        cpu.regs.write(false, 6, source)?;
        cpu.regs.write(true, 4, COPY_COUNT - 2)?;
        cpu.regs.ilc = COPY_COUNT - 2;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn check_copy(
        cpu: &Cpu,
        entry: &CopyLoop,
        source: u32,
        bytes: &[u8; 40],
        clock: u32,
        packets: u32,
        compact: u32,
    ) -> Result<()> {
        assert_eq!(cpu.pc, entry.end, "wrong D-STAR header copy return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong D-STAR header copy cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong D-STAR header copy packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong D-STAR header copy loop count");
        assert_eq!(
            cpu.progress.iterations, COPY_COUNT,
            "wrong D-STAR header copy iteration count"
        );
        assert_eq!(
            cpu.progress.wide,
            COPY_COUNT * 2 + 2,
            "masked instructions did not run once"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "unexpected compact instruction count"
        );
        assert_eq!(
            cpu.regs.read(false, 6)?,
            source + COPY_COUNT * 8,
            "source pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            entry.destination + COPY_COUNT * 8,
            "destination pointer did not advance"
        );
        let tail = bytes.get(32..40).context("short D-STAR header copy tail")?;
        let low = u32::from_le_bytes(tail.get(..4).context("short low tail")?.try_into()?);
        let high = u32::from_le_bytes(tail.get(4..).context("short high tail")?.try_into()?);
        assert_eq!(cpu.regs.read(false, 4)?, low, "wrong final low doubleword");
        assert_eq!(
            cpu.regs.read(false, 5)?,
            high,
            "wrong final high doubleword"
        );
        assert_eq!(
            cpu.memory.changes.len(),
            40,
            "wrong D-STAR header copy store count"
        );
        for (index, &(address, byte)) in cpu.memory.changes.iter().enumerate() {
            let offset = u32::try_from(index)?;
            let expected = *bytes
                .get(index)
                .context("short D-STAR header copy pattern")?;
            assert_eq!(
                (address, byte),
                (entry.destination + offset, expected),
                "wrong D-STAR header copy write at index {index}"
            );
        }
        for (index, &byte) in bytes.iter().enumerate() {
            let address = entry.destination + u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(address, 1)?,
                u64::from(byte),
                "wrong D-STAR header copy byte {index}"
            );
            let source_address = source + u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(source_address, 1)?,
                u64::from(byte),
                "changed D-STAR header copy source byte {index}"
            );
        }
        for other in COPY_LOOPS {
            if other.entry == entry.entry {
                continue;
            }
            for offset in 0..COPY_COUNT * 8 {
                let address = other.destination + offset;
                assert_eq!(
                    cpu.memory.load(address, 1)?,
                    0xaa,
                    "changed other D-STAR header copy destination at {address:#010x}"
                );
            }
        }
        ensure!(cpu.loads.is_empty(), "pending D-STAR header copy load");
        Ok(())
    }

    #[test]
    fn dstar_header_copy_loops_copy_arbitrary_doublewords() -> Result<(), Box<dyn std::error::Error>>
    {
        for entry in COPY_LOOPS {
            for source in [
                RAM_START,
                0x1182_0000,
                COPY_SOURCE,
                entry.destination - COPY_COUNT * 8,
                entry.destination + COPY_COUNT * 8,
                RAM_END - COPY_COUNT * 8,
            ] {
                for seed in [0_u8, 1, 0x5a, 0xff] {
                    let bytes = pattern(seed)?;
                    let mut cpu = make_copy_cpu_at(entry, entry.entry, source, &bytes)?;
                    cpu.dstar_header_copy_loop()?;
                    check_copy(&cpu, entry, source, &bytes, 14, 14, 0)?;
                }
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_header_copy_loops_run_from_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        for entry in COPY_LOOPS {
            let bytes = pattern(0x5a)?;
            let setup = entry
                .schedule
                .first()
                .context("missing D-STAR header copy setup")?
                .0;
            let mut cpu = make_copy_cpu_at(entry, setup, COPY_SOURCE, &bytes)?;
            cpu.regs.write(false, 6, 0xdead_beef)?;
            cpu.regs.ilc = 0xdead_beef;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check_copy(&cpu, entry, COPY_SOURCE, &bytes, 15, 15, 3)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_header_copy_loops_reject_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes = pattern(0x5a)?;
        for entry in COPY_LOOPS {
            for (mutation, &(address, _, short, _, _)) in entry.schedule.iter().enumerate() {
                let mut cpu = make_copy_cpu_at(entry, entry.entry, COPY_SOURCE, &bytes)?;
                let width = if short { 2 } else { 4 };
                let current = cpu.memory.load(address, width)?;
                cpu.memory.store(address, width, current ^ 2)?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_header_copy_loop().is_err(),
                    "accepted changed D-STAR header copy op {mutation} at {:#010x}",
                    entry.entry
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR header copy op {mutation} wrote memory at {:#010x}",
                    entry.entry
                );
            }
            let mut headers = Vec::new();
            for &(address, _, _, _, _) in entry.schedule {
                let header = (address & !0x1f) + 0x1c;
                if !headers.contains(&header) {
                    headers.push(header);
                }
            }
            for header in headers {
                for mask in [2_u32, 1, 0x1000_0000] {
                    let mut cpu = make_copy_cpu_at(entry, entry.entry, COPY_SOURCE, &bytes)?;
                    let current = cpu.memory.load(header, 4)?;
                    cpu.memory.store(header, 4, current ^ u64::from(mask))?;
                    cpu.memory.changes.clear();
                    assert!(
                        cpu.dstar_header_copy_loop().is_err(),
                        "accepted changed D-STAR header copy header {mask:#x} at {header:#010x}"
                    );
                    assert!(
                        cpu.memory.changes.is_empty(),
                        "changed D-STAR header copy header {mask:#x} wrote memory at {header:#010x}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_header_copy_loops_reject_bad_operands_and_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes = pattern(0x5a)?;
        for entry in COPY_LOOPS {
            for mutation in 0..14 {
                let mut cpu = make_copy_cpu_at(entry, entry.entry, COPY_SOURCE, &bytes)?;
                match mutation {
                    0 => cpu.regs.ilc = COPY_COUNT - 3,
                    1 => cpu.regs.ilc = COPY_COUNT - 1,
                    2 => cpu.regs.write(true, 4, COPY_COUNT - 3)?,
                    3 => cpu.regs.write(false, 6, COPY_SOURCE + 8)?,
                    4 => {
                        let bad = RAM_END - COPY_COUNT * 8 + 1;
                        cpu.regs.write(false, 5, bad)?;
                        cpu.regs.write(false, 6, bad)?;
                    }
                    5 => {
                        let bad = RAM_START - 8;
                        cpu.regs.write(false, 5, bad)?;
                        cpu.regs.write(false, 6, bad)?;
                    }
                    6 => {
                        cpu.regs.write(false, 5, entry.destination)?;
                        cpu.regs.write(false, 6, entry.destination)?;
                    }
                    7 => {
                        let bad = entry.destination - 8;
                        cpu.regs.write(false, 5, bad)?;
                        cpu.regs.write(false, 6, bad)?;
                    }
                    8 => {
                        let bad = entry.destination + 8;
                        cpu.regs.write(false, 5, bad)?;
                        cpu.regs.write(false, 6, bad)?;
                    }
                    9 => cpu.progress.packets = ISSUE_LIMIT - 13,
                    10 => cpu.regs.write(true, 4, COPY_COUNT - 1)?,
                    11 => cpu.regs.ilc = 0,
                    12 => cpu.pc = entry.entry + 2,
                    _ => cpu.regs.write(false, 5, COPY_SOURCE + 1)?,
                }
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_header_copy_loop().is_err(),
                    "accepted bad D-STAR header copy operand {mutation} at {:#010x}",
                    entry.entry
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "bad D-STAR header copy operand {mutation} wrote memory at {:#010x}",
                    entry.entry
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_header_copy_loops_guard_the_alternate_destination_immediate()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes = pattern(0x5a)?;
        for (index, entry) in COPY_LOOPS.iter().enumerate() {
            let other = COPY_LOOPS
                .get((index + 1) % COPY_LOOPS.len())
                .context("missing alternate D-STAR header copy loop")?;
            let address = entry.entry + 8;
            let other_mvk = other
                .schedule
                .iter()
                .find(|&&(pc, _, _, _, _)| pc == other.entry + 8)
                .context("missing alternate D-STAR header copy MVK")?
                .1;
            let mut cpu = make_copy_cpu_at(entry, entry.entry, COPY_SOURCE, &bytes)?;
            cpu.memory.store(address, 4, u64::from(other_mvk))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_header_copy_loop().is_err(),
                "accepted alternate D-STAR header copy MVK at {address:#010x}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "alternate D-STAR header copy MVK wrote memory at {address:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_header_copy_loops_match_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        let bytes = pattern(0x5a)?;
        for entry in COPY_LOOPS {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: entry.entry,
                    ..Trace::default()
                },
            )?;
            for other in COPY_LOOPS {
                for offset in 0..COPY_COUNT * 8 {
                    cpu.memory.store(other.destination + offset, 1, 0xaa)?;
                }
            }
            for (index, &byte) in bytes.iter().enumerate() {
                let address = COPY_SOURCE + u32::try_from(index)?;
                cpu.memory.store(address, 1, u64::from(byte))?;
            }
            cpu.regs.write(false, 5, COPY_SOURCE)?;
            cpu.regs.write(false, 6, COPY_SOURCE)?;
            cpu.regs.write(true, 4, COPY_COUNT - 2)?;
            cpu.regs.ilc = COPY_COUNT - 2;
            cpu.regs.write(false, 3, 0xdead_beef)?;
            cpu.regs.write(false, 4, 0xdead_beef)?;
            cpu.memory.changes.clear();
            cpu.dstar_header_copy_loop()?;
            check_copy(&cpu, entry, COPY_SOURCE, &bytes, 14, 14, 0)?;
        }
        Ok(())
    }

    fn valid_pattern(seed: u8) -> Result<[u8; 41]> {
        let mut bytes = [0_u8; 41];
        for (index, slot) in bytes.iter_mut().enumerate() {
            let i = u8::try_from(index)?;
            *slot = i.wrapping_mul(37).wrapping_add(seed).wrapping_mul(13) ^ (i << 3);
        }
        for (slot, value) in bytes.iter_mut().zip([0x00, 0xff, 0x80, 0x7f, 0x01, 0xfe]) {
            *slot = value;
        }
        for (slot, value) in bytes.iter_mut().rev().zip([0xff, 0x00, 0x7f, 0x80]) {
            *slot = value;
        }
        Ok(bytes)
    }

    fn install_valid_header(cpu: &mut Cpu, entry: &ValidHeaderLoop) -> Result<()> {
        let marker = entry.entry.wrapping_sub(8);
        for &(offset, bits, short, parallel, header) in VALID_SCHEDULE {
            let address = marker.wrapping_add(offset);
            let width = if short { 2 } else { 4 };
            let expected_bits = if bits == 0 { entry.mvk } else { bits };
            let value = if short {
                u64::from(expected_bits)
            } else {
                u64::from(expected_bits | u32::from(parallel))
            };
            cpu.memory.store(address, width, value)?;
            let header_address = (address & !0x1f) + 0x1c;
            cpu.memory.store(header_address, 4, u64::from(header))?;
        }
        Ok(())
    }

    fn make_valid_cpu_at(entry: &ValidHeaderLoop, target: u32, bytes: &[u8; 41]) -> Result<Cpu> {
        let image = vec![0; 0x60000];
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target,
                ..Trace::default()
            },
        )?;
        install_valid_header(&mut cpu, entry)?;
        for other in VALID_HEADER_LOOPS {
            for offset in 0..VALID_COPY_BYTES {
                cpu.memory.store(other.destination + offset, 1, 0xaa)?;
            }
        }
        for (index, &byte) in bytes.iter().enumerate() {
            let address = entry
                .source
                .checked_add(u32::try_from(index)?)
                .context("valid header test source overflow")?;
            cpu.memory.store(address, 1, u64::from(byte))?;
        }
        cpu.regs.write(false, 6, entry.source)?;
        cpu.regs.write(true, 4, VALID_COPY_COUNT - 2)?;
        cpu.regs.ilc = VALID_COPY_COUNT - 2;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn check_valid_copy(
        cpu: &Cpu,
        entry: &ValidHeaderLoop,
        bytes: &[u8; 41],
        clock: u32,
        packets: u32,
        wide: u32,
        compact: u32,
    ) -> Result<()> {
        assert_eq!(cpu.pc, entry.end, "wrong valid header copy return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong valid header copy cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong valid header copy packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong valid header copy loop count");
        assert_eq!(
            cpu.progress.iterations, VALID_COPY_COUNT,
            "wrong valid header copy iteration count"
        );
        assert_eq!(
            cpu.progress.wide, wide,
            "wrong valid header copy wide count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong valid header copy compact count"
        );
        assert_eq!(
            cpu.regs.read(true, 5)?,
            entry.destination,
            "destination register did not hold the destination"
        );
        assert_eq!(
            cpu.regs.read(false, 6)?,
            entry.source + VALID_COPY_COUNT * 8,
            "source pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            entry.destination + VALID_COPY_COUNT * 8,
            "destination pointer did not advance"
        );
        for (index, &byte) in bytes.iter().enumerate() {
            let offset = u32::try_from(index)?;
            let expected = if offset < VALID_COPY_COUNT * 8 {
                byte
            } else {
                0xaa
            };
            assert_eq!(
                cpu.memory.load(entry.destination + offset, 1)?,
                u64::from(expected),
                "wrong valid header copy byte {index}"
            );
        }
        for other in VALID_HEADER_LOOPS {
            if other.entry == entry.entry {
                continue;
            }
            for offset in 0..VALID_COPY_BYTES {
                assert_eq!(
                    cpu.memory.load(other.destination + offset, 1)?,
                    0xaa,
                    "changed other valid header copy destination at {:#010x}",
                    other.destination + offset
                );
            }
        }
        Ok(())
    }

    #[test]
    fn valid_header_copy_loops_copy_five_doublewords() -> Result<(), Box<dyn std::error::Error>> {
        for entry in VALID_HEADER_LOOPS {
            for seed in [0_u8, 1, 0x5a, 0xff] {
                let bytes = valid_pattern(seed)?;
                let mut cpu = make_valid_cpu_at(entry, entry.entry, &bytes)?;
                cpu.valid_header_copy_loop()?;
                check_valid_copy(&cpu, entry, &bytes, 14, 14, 7, 6)?;
            }
        }
        Ok(())
    }

    #[test]
    fn valid_header_copy_loops_run_from_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        for entry in VALID_HEADER_LOOPS {
            let bytes = valid_pattern(0x5a)?;
            let marker = entry.entry.wrapping_sub(8);
            let mut cpu = make_valid_cpu_at(entry, marker, &bytes)?;
            cpu.issue()?;
            check_valid_copy(&cpu, entry, &bytes, 15, 15, 8, 8)?;
        }
        Ok(())
    }

    #[test]
    fn valid_header_copy_loops_reject_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes = valid_pattern(0x5a)?;
        for entry in VALID_HEADER_LOOPS {
            let marker = entry.entry.wrapping_sub(8);
            for &(offset, _, short, _, _) in VALID_SCHEDULE {
                let address = marker.wrapping_add(offset);
                let mut cpu = make_valid_cpu_at(entry, entry.entry, &bytes)?;
                let width = if short { 2 } else { 4 };
                let current = cpu.memory.load(address, width)?;
                cpu.memory.store(address, width, current ^ 2)?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.valid_header_copy_loop().is_err(),
                    "accepted changed valid header copy op at {address:#010x}"
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed valid header copy op at {address:#010x} wrote memory"
                );
            }
            let mut headers = Vec::new();
            for &(offset, _, _, _, _) in VALID_SCHEDULE {
                let address = marker.wrapping_add(offset);
                let header = (address & !0x1f) + 0x1c;
                if !headers.contains(&header) {
                    headers.push(header);
                }
            }
            for header in headers {
                for mask in [2_u32, 1, 0x1000_0000] {
                    let mut cpu = make_valid_cpu_at(entry, entry.entry, &bytes)?;
                    let current = cpu.memory.load(header, 4)?;
                    cpu.memory.store(header, 4, current ^ u64::from(mask))?;
                    cpu.memory.changes.clear();
                    assert!(
                        cpu.valid_header_copy_loop().is_err(),
                        "accepted changed valid header copy header {mask:#x} at {header:#010x}"
                    );
                    assert!(
                        cpu.memory.changes.is_empty(),
                        "changed valid header copy header {mask:#x} at {header:#010x} wrote memory"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn valid_header_copy_loops_reject_bad_operands_and_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes = valid_pattern(0x5a)?;
        for (index, entry) in VALID_HEADER_LOOPS.iter().enumerate() {
            let other = VALID_HEADER_LOOPS
                .get((index + 1) % VALID_HEADER_LOOPS.len())
                .context("missing alternate valid header loop")?;
            for mutation in 0..10 {
                let mut cpu = make_valid_cpu_at(entry, entry.entry, &bytes)?;
                match mutation {
                    0 => cpu.regs.ilc = VALID_COPY_COUNT - 3,
                    1 => cpu.regs.ilc = VALID_COPY_COUNT - 1,
                    2 => cpu.regs.write(true, 4, VALID_COPY_COUNT - 3)?,
                    3 => cpu.regs.write(false, 6, entry.source + 8)?,
                    4 => cpu.regs.write(false, 6, RAM_START - 8)?,
                    5 => cpu.regs.write(false, 6, RAM_END - VALID_COPY_BYTES + 1)?,
                    6 => cpu.progress.packets = ISSUE_LIMIT - 13,
                    7 => cpu.pc = entry.entry + 2,
                    8 => cpu.regs.write(false, 6, entry.source + 1)?,
                    _ => {
                        let marker = entry.entry.wrapping_sub(8);
                        cpu.memory
                            .store(marker + VALID_MVK_OFFSET, 4, u64::from(other.mvk | 1))?;
                    }
                }
                cpu.memory.changes.clear();
                assert!(
                    cpu.valid_header_copy_loop().is_err(),
                    "accepted bad valid header copy operand {mutation} at {:#010x}",
                    entry.entry
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "bad valid header copy operand {mutation} at {:#010x} wrote memory",
                    entry.entry
                );
            }
        }
        Ok(())
    }

    fn run_valid_builder(
        data: &[u8],
        target: u32,
        entry: &ValidHeaderLoop,
        bytes: &[u8; 41],
    ) -> Result<Cpu> {
        let mut cpu = Cpu::start(
            data,
            &Trace {
                target,
                link: 0x1180_f7b8,
                stack: 0x1183_8218,
                dp: 0x1183_eb20,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 3, 0x8000_97e4)?;
        cpu.regs.write(false, 4, 1)?;
        cpu.regs.write(false, 5, target)?;
        cpu.regs.write(false, 6, 0x1182_9d0c)?;
        cpu.regs.write(true, 4, 0x8000_97d4)?;
        cpu.regs.write(true, 5, 3)?;
        cpu.regs.write(true, 6, 0)?;
        cpu.memory.store(0x8000_0080, 4, 0x30)?;
        for (index, &byte) in bytes.iter().enumerate() {
            let address = entry
                .source
                .checked_add(u32::try_from(index)?)
                .context("valid header actual source overflow")?;
            cpu.memory.store(address, 1, u64::from(byte))?;
        }
        for other in VALID_HEADER_LOOPS {
            for offset in 0..VALID_COPY_BYTES {
                cpu.memory.store(other.destination + offset, 1, 0xaa)?;
            }
        }
        cpu.memory.changes.clear();
        for _ in 0..40 {
            if cpu.pc == 0x1180_f7b8 {
                break;
            }
            cpu.issue()?;
        }
        ensure!(cpu.pc == 0x1180_f7b8, "valid header builder did not return");
        Ok(cpu)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn valid_header_copy_loops_match_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        let bytes = valid_pattern(0x5a)?;
        for (target, entry) in [0x8000_3d40_u32, 0x8000_3dc0]
            .into_iter()
            .zip(VALID_HEADER_LOOPS)
        {
            let cpu = run_valid_builder(&data, target, entry, &bytes)?;
            let group = if target == 0x8000_3d40 { 4_u8 } else { 5 };
            let mut expected = Vec::new();
            for (index, &byte) in bytes.iter().enumerate() {
                let offset = u32::try_from(index)?;
                expected.push((entry.destination + offset, byte));
            }
            expected.push((0x8000_0080, 0x30 | group));
            expected.push((0x8000_0081, 0xa4));
            expected.push((0x8000_0083, 0x01));
            if cpu.memory.changes != expected {
                return Err(format!(
                    "unexpected valid header builder journal for {target:#010x}: {:?}",
                    cpu.memory.changes
                )
                .into());
            }
            for other in VALID_HEADER_LOOPS {
                if other.entry == entry.entry {
                    continue;
                }
                for offset in 0..VALID_COPY_BYTES {
                    if cpu.memory.load(other.destination + offset, 1)? != 0xaa {
                        return Err(format!(
                            "changed other valid header destination at {:#010x}",
                            other.destination + offset
                        )
                        .into());
                    }
                }
            }
            if cpu.memory.load(0x8000_0080, 1)? != u64::from(0x30 | group)
                || cpu.memory.load(0x8000_0081, 1)? != 0xa4
                || cpu.memory.load(0x8000_0083, 1)? != 1
            {
                return Err(format!("unexpected valid header mailbox for {target:#010x}").into());
            }
        }
        let mut corrupted = data;
        let offset = usize::try_from(0x4_0000_u32 + (0x8000_3d54_u32 - 0x8000_0000_u32))?;
        let byte = corrupted
            .get_mut(offset)
            .context("missing valid header builder byte")?;
        *byte ^= 2;
        let first = VALID_HEADER_LOOPS
            .first()
            .context("missing band A valid header loop")?;
        if run_valid_builder(&corrupted, 0x8000_3d40, first, &bytes).is_ok() {
            return Err("accepted corrupted valid header builder".into());
        }
        Ok(())
    }
}
