// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Playback copy loop at `0x1182_524e`.

use super::{Cpu, fetch};
use crate::dsp::reset::memory::{PLAYBACK, PLAYBACK_BYTES};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0x1182_524e;
const END: u32 = 0x1182_5268;
const HEADER: u32 = 0xefe3_15a2;
const HEADER_ADDRESS: u32 = 0x1182_525c;
const SECOND_HEADER: u32 = 0xef62_3004;
const SECOND_HEADER_ADDRESS: u32 = 0x1182_527c;
const STEP: u32 = 2;
const COUNT: u32 = 8;
const ILC: u32 = COUNT - 2;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;
const SOURCE_BYTES: u32 = COUNT * 2;

// The SPLOOPD marker, its parallel setup packet, the SPMASKed move,
// the body through SPKERNEL, and the parallel store. SPLOOPD ii=2
// adds two iterations, so ILC = 6 runs eight halfwords. SPMASK masks
// the B4-to-A3 move once; the source advance, descriptor store, sample
// load and destination store repeat. The two NOPs separate the sample
// load from the destination store by five cycles.
const SCHEDULE: &[(u32, u32, bool, bool, u32)] = &[
    (0x1182_5240, 0xb247, true, false, HEADER),
    (0x1182_5242, 0xb246, true, true, HEADER),
    (0x1182_5244, 0x30cd, true, false, HEADER),
    (0x1182_5246, 0xc727, true, false, HEADER),
    (0x1182_5248, 0x2c6e, true, false, HEADER),
    (0x1182_524a, 0x0ce7, true, true, HEADER),
    (0x1182_524c, 0xdb6f, true, false, HEADER),
    (0x1182_524e, 0x2c67, true, true, HEADER),
    (0x1182_5250, 0x7246, true, true, HEADER),
    (0x1182_5252, 0x4641, true, false, HEADER),
    (0x1182_5254, 0x81c6, true, true, HEADER),
    (0x1182_5256, 0x30c5, true, false, HEADER),
    (0x1182_5258, 0x45b0, true, true, HEADER),
    (0x1182_525a, 0x024c, true, false, HEADER),
    (0x1182_5260, 0x4c6e, true, false, SECOND_HEADER),
    (0x1182_5262, 0x0c6e, true, false, SECOND_HEADER),
    (0x1182_5264, 0x1c66, true, true, SECOND_HEADER),
    (0x1182_5266, 0x0ec4, true, false, SECOND_HEADER),
];

impl Cpu {
    // The guest copies eight signed halfwords from the playback DDR
    // pointer held at *B5[1] to the L2 destination in A5, advancing the
    // descriptor by two bytes per iteration. The B4 source load at
    // 0x5244 retires at the first loop cycle, before the masked move
    // copies B4 to A3. The sample load at stage 2 retires at stage 7,
    // exactly when the parallel store consumes A4.
    pub(super) fn playback_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP playback loop at {:#010x}",
            self.pc
        );
        ensure!(
            self.memory.load(HEADER_ADDRESS, 4)? == u64::from(HEADER),
            "unexpected DSP playback header"
        );
        ensure!(
            self.memory.load(SECOND_HEADER_ADDRESS, 4)? == u64::from(SECOND_HEADER),
            "unexpected DSP playback second header"
        );
        for (index, &(address, bits, short, parallel, header)) in SCHEDULE.iter().enumerate() {
            let op = fetch(&self.memory.bytes, address)?;
            let next = SCHEDULE.get(index + 1).map_or(END, |&(next, ..)| next);
            ensure!(
                op.pc == address
                    && op.bits == bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.next == next
                    && op.header == header,
                "unexpected DSP playback op at {address:#010x}"
            );
        }
        self.retire()?;
        self.check_loop_entry()?;
        ensure!(
            self.regs.ilc == ILC && self.regs.read(true, 6)? == ILC,
            "unexpected DSP playback loop count {} B6 {:#010x}",
            self.regs.ilc,
            self.regs.read(true, 6)?
        );
        let source = self.regs.read(true, 4)?;
        let source_end = source
            .checked_add(SOURCE_BYTES)
            .context("DSP playback source overflow")?;
        ensure!(
            source.is_multiple_of(2)
                && source >= PLAYBACK
                && source_end <= PLAYBACK + PLAYBACK_BYTES,
            "unexpected DSP playback source range {source:#010x}"
        );
        let descriptor = self.regs.read(true, 5)?;
        ensure!(
            descriptor == self.regs.read(false, 4)?,
            "unexpected DSP playback descriptor {descriptor:#010x}"
        );
        let descriptor_address = descriptor
            .checked_add(4)
            .context("DSP playback descriptor overflow")?;
        let descriptor_end = descriptor_address
            .checked_add(4)
            .context("DSP playback descriptor overflow")?;
        ensure!(
            descriptor_address.is_multiple_of(4)
                && descriptor_address >= RAM_START
                && descriptor_end <= RAM_END,
            "unexpected DSP playback descriptor range {descriptor:#010x}"
        );
        ensure!(
            self.memory.load(descriptor_address, 4)? == u64::from(source),
            "DSP playback descriptor disagrees with the source pointer"
        );
        let destination = self.regs.read(false, 5)?;
        let destination_end = destination
            .checked_add(SOURCE_BYTES)
            .context("DSP playback destination overflow")?;
        ensure!(
            destination.is_multiple_of(2) && destination >= RAM_START && destination_end <= RAM_END,
            "unexpected DSP playback destination {destination:#010x}"
        );
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let masked = fetch(&self.memory.bytes, 0x1182_5250)?;
        let advance_source = fetch(&self.memory.bytes, 0x1182_5252)?;
        let copy_source = fetch(&self.memory.bytes, 0x1182_5254)?;
        let store_descriptor = fetch(&self.memory.bytes, 0x1182_5256)?;
        let advance_destination = fetch(&self.memory.bytes, 0x1182_5258)?;
        let load_sample = fetch(&self.memory.bytes, 0x1182_525a)?;
        let store_sample = fetch(&self.memory.bytes, 0x1182_5266)?;
        let once = [(0, masked)];
        let body = [
            (0, advance_source),
            (1, copy_source),
            (1, store_descriptor),
            (2, advance_destination),
            (2, load_sample),
            (7, store_sample),
        ];
        self.filter_loop(STEP, COUNT, &once, &body, store_sample)?;
        ensure!(
            self.regs.read(true, 4)? == source_end
                && self.regs.read(false, 3)? == source_end
                && self.regs.read(false, 5)? == destination_end
                && self.memory.load(descriptor_address, 4)? == u64::from(source_end),
            "DSP playback pointers did not advance"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COUNT, Cpu, END, ENTRY, HEADER_ADDRESS, ILC, RAM_END, RAM_START, SCHEDULE, SECOND_HEADER,
        SECOND_HEADER_ADDRESS, SOURCE_BYTES, STEP,
    };
    use crate::dsp::reset::memory::{PLAYBACK, PLAYBACK_BYTES, PLAYBACK_OFFSET};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::{Context as _, Result, ensure};

    const PACKET_BASE: u32 = 0x1182_5240;
    const DESCRIPTOR: u32 = 0x1183_3928;
    const DESCRIPTOR_ADDRESS: u32 = DESCRIPTOR + 4;
    const DESTINATION: u32 = 0x1183_4500;
    const SOURCE: u32 = PLAYBACK;

    const WORDS: [u32; 8] = [
        0xb246_b247,
        0xc727_30cd,
        0x0ce7_2c6e,
        0x2c67_db6f,
        0x4641_7246,
        0x30c5_81c6,
        0x024c_45b0,
        0xefe3_15a2,
    ];

    const SECOND_WORDS: [u32; 8] = [
        0x0c6e_4c6e,
        0x0ec4_1c66,
        0x0203_e82a,
        0x0626_6c6e,
        0x6c6e_92ed,
        0x1363_ef61,
        0x204f_4047,
        0xef62_3004,
    ];

    const HALFWORDS: [u16; 8] = [
        0x0000, 0x0001, 0x7fff, 0x8000, 0xffff, 0x1234, 0xabcd, 0x8001,
    ];

    fn store_playback(cpu: &mut Cpu, address: u32, value: u16) -> Result<()> {
        let relative = address
            .checked_sub(PLAYBACK)
            .context("short playback address")?;
        let offset = PLAYBACK_OFFSET + usize::try_from(relative)?;
        cpu.memory
            .bytes
            .get_mut(offset..offset + 2)
            .context("short playback buffer")?
            .copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn make_cpu() -> Result<Cpu> {
        let mut cpu = Cpu::start(
            &vec![0; 0x40000],
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        cpu.memory.ensure_playback();
        for (index, &word) in WORDS.iter().enumerate() {
            let address = PACKET_BASE + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        for (index, &word) in SECOND_WORDS.iter().enumerate() {
            let address = 0x1182_5260 + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = SOURCE + u32::try_from(index)? * 2;
            store_playback(&mut cpu, address, value)?;
            let destination = DESTINATION + u32::try_from(index)? * 2;
            cpu.memory.store(destination, 2, 0xaaaa)?;
        }
        cpu.memory.store(DESCRIPTOR_ADDRESS, 4, u64::from(SOURCE))?;
        cpu.regs.write(false, 4, DESCRIPTOR)?;
        cpu.regs.write(true, 4, SOURCE)?;
        cpu.regs.write(true, 5, DESCRIPTOR)?;
        cpu.regs.write(false, 5, DESTINATION)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(true, 6, ILC)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn check_copy(cpu: &Cpu) -> Result<()> {
        assert_eq!(cpu.pc, END, "wrong DSP playback return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(
            cpu.clock,
            (COUNT - 1) * STEP + 8,
            "wrong DSP playback cycle count"
        );
        assert_eq!(
            cpu.progress.packets,
            (COUNT - 1) * STEP + 8,
            "wrong DSP playback packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong DSP playback loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong DSP playback iteration count"
        );
        assert_eq!(
            cpu.progress.compact,
            COUNT * 6 + 1,
            "wrong DSP playback compact count"
        );
        assert_eq!(cpu.progress.wide, 0, "unexpected wide DSP playback op");
        assert_eq!(
            cpu.regs.read(true, 4)?,
            SOURCE + SOURCE_BYTES,
            "source pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            SOURCE + SOURCE_BYTES,
            "destination copy pointer did not advance"
        );
        assert_eq!(
            cpu.regs.read(false, 5)?,
            DESTINATION + SOURCE_BYTES,
            "destination pointer did not advance"
        );
        let last = *HALFWORDS.last().context("short playback halfwords")?;
        let expected_a4 = u32::from(last) | if last & 0x8000 != 0 { 0xffff_0000 } else { 0 };
        assert_eq!(
            cpu.regs.read(false, 4)?,
            expected_a4,
            "wrong final signed halfword"
        );
        ensure!(
            cpu.memory.changes.iter().all(|&(address, _)| {
                (DESCRIPTOR_ADDRESS..DESCRIPTOR_ADDRESS + 4).contains(&address)
                    || (DESTINATION..DESTINATION + SOURCE_BYTES).contains(&address)
            }),
            "DSP playback wrote outside descriptor and destination"
        );
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = DESTINATION + u32::try_from(index)? * 2;
            assert_eq!(
                cpu.memory.load(address, 2)?,
                u64::from(value),
                "wrong DSP playback destination halfword {index}"
            );
            let source_address = SOURCE + u32::try_from(index)? * 2;
            assert_eq!(
                cpu.memory.load(source_address, 2)?,
                u64::from(value),
                "changed DSP playback source halfword {index}"
            );
        }
        assert_eq!(
            cpu.memory.load(DESCRIPTOR_ADDRESS, 4)?,
            u64::from(SOURCE + SOURCE_BYTES),
            "descriptor did not advance"
        );
        ensure!(cpu.loads.is_empty(), "pending DSP playback load");
        Ok(())
    }

    #[test]
    fn playback_loop_copies_halfwords_and_advances_pointers()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = make_cpu()?;
        cpu.playback_loop()?;
        Ok(check_copy(&cpu)?)
    }

    #[test]
    fn playback_loop_retires_the_preloop_source_load() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(
            &vec![0; 0x40000],
            &Trace {
                target: PACKET_BASE,
                ..Trace::default()
            },
        )?;
        cpu.memory.ensure_playback();
        for (index, &word) in WORDS.iter().enumerate() {
            let address = PACKET_BASE + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        for (index, &word) in SECOND_WORDS.iter().enumerate() {
            let address = 0x1182_5260 + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = SOURCE + u32::try_from(index)? * 2;
            store_playback(&mut cpu, address, value)?;
            let destination = DESTINATION + u32::try_from(index)? * 2;
            cpu.memory.store(destination, 2, 0xaaaa)?;
        }
        cpu.memory.store(DESCRIPTOR_ADDRESS, 4, u64::from(SOURCE))?;
        cpu.regs.write(false, 4, DESCRIPTOR)?;
        cpu.regs.write(true, 4, DESTINATION)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 6, 0xdead_beef)?;
        cpu.memory.changes.clear();
        cpu.until(END)?;
        assert_eq!(
            cpu.regs.read(true, 4)?,
            SOURCE + SOURCE_BYTES,
            "preloop source load did not retire before the loop"
        );
        assert_eq!(
            cpu.regs.read(false, 3)?,
            SOURCE + SOURCE_BYTES,
            "masked move did not copy the loaded source pointer"
        );
        assert_eq!(
            cpu.regs.read(false, 5)?,
            DESTINATION + SOURCE_BYTES,
            "destination pointer did not advance"
        );
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = DESTINATION + u32::try_from(index)? * 2;
            assert_eq!(
                cpu.memory.load(address, 2)?,
                u64::from(value),
                "wrong DSP playback destination halfword {index}"
            );
        }
        Ok(())
    }

    #[test]
    fn playback_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu()?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.playback_loop().is_err(),
                "accepted changed DSP playback op {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed DSP playback op {mutation} wrote memory"
            );
        }
        for (address, header, what) in [
            (HEADER_ADDRESS, super::HEADER, "first header"),
            (SECOND_HEADER_ADDRESS, SECOND_HEADER, "second header"),
        ] {
            let mut cpu = make_cpu()?;
            let current = cpu.memory.load(address, 4)?;
            assert_eq!(current, u64::from(header), "wrong DSP playback {what}");
            cpu.memory.store(address, 4, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.playback_loop().is_err(),
                "accepted changed DSP playback {what}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed DSP playback {what} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn playback_loop_rejects_bad_operands_and_budget() -> Result<(), Box<dyn std::error::Error>> {
        for mutation in 0..17 {
            let mut cpu = make_cpu()?;
            match mutation {
                0 => cpu.regs.ilc = ILC - 1,
                1 => cpu.regs.write(true, 6, ILC - 1)?,
                2 => cpu.regs.write(true, 4, SOURCE + 1)?,
                3 => cpu.regs.write(true, 4, PLAYBACK - 2)?,
                4 => cpu
                    .regs
                    .write(true, 4, PLAYBACK + PLAYBACK_BYTES - SOURCE_BYTES + 2)?,
                5 => cpu.regs.write(true, 5, DESCRIPTOR + 1)?,
                6 => cpu.regs.write(false, 4, DESCRIPTOR + 4)?,
                7 => cpu.regs.write(true, 5, RAM_START - 8)?,
                8 => cpu.regs.write(true, 5, RAM_END - 4)?,
                9 => cpu
                    .memory
                    .store(DESCRIPTOR_ADDRESS, 4, u64::from(SOURCE + 2))?,
                10 => cpu.regs.write(false, 5, DESTINATION + 1)?,
                11 => cpu.regs.write(false, 5, RAM_START - 2)?,
                12 => cpu.regs.write(false, 5, RAM_END - SOURCE_BYTES + 2)?,
                13 => cpu.progress.packets = ISSUE_LIMIT - 22 + 1,
                14 => cpu.pc = ENTRY + 2,
                15 => cpu.regs.write(true, 5, RAM_START - 4)?,
                _ => cpu.regs.write(true, 6, ILC + 1)?,
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.playback_loop().is_err(),
                "accepted bad DSP playback operand {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "bad DSP playback operand {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS"]
    fn playback_loop_matches_stock_v103_packet() -> Result<(), Box<dyn std::error::Error>> {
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
        cpu.memory.ensure_playback();
        for (index, &value) in HALFWORDS.iter().enumerate() {
            let address = SOURCE + u32::try_from(index)? * 2;
            store_playback(&mut cpu, address, value)?;
            let destination = DESTINATION + u32::try_from(index)? * 2;
            cpu.memory.store(destination, 2, 0xaaaa)?;
        }
        cpu.memory.store(DESCRIPTOR_ADDRESS, 4, u64::from(SOURCE))?;
        cpu.regs.write(false, 4, DESCRIPTOR)?;
        cpu.regs.write(true, 4, SOURCE)?;
        cpu.regs.write(true, 5, DESCRIPTOR)?;
        cpu.regs.write(false, 5, DESTINATION)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(true, 6, ILC)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        cpu.playback_loop()?;
        Ok(check_copy(&cpu)?)
    }
}
