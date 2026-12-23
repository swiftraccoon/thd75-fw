// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! APRS 9600 demodulator loop at `0x11814796`.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, bail, ensure};

const ENTRY: u32 = 0x1181_4796;
const END: u32 = 0x1181_47b2;
const STEP: u32 = 2;
const COUNT: u32 = 256;
const HEADER: u32 = 0xec01_2000;
const BODY_HEADER: u32 = 0xe760_088e;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;

const COPY_ENTRY: u32 = 0x1181_48cc;
const COPY_END: u32 = 0x1181_48e0;
const COPY_STEP: u32 = 2;
const COPY_BIAS: u32 = 2;
const COPY_LIMIT: u32 = 4096;
const COPY_HEADER: u32 = 0xee74_130c;

const COPY_SCHEDULE: &[(u32, u32, bool, bool, u32, u32)] = &[
    (0x1181_48c4, 0x0ce7, true, true, 0x1181_48c6, COPY_HEADER),
    (0x1181_48c6, 0xda6f, true, true, 0x1181_48c8, COPY_HEADER),
    (
        0x1181_48c8,
        0x018d_5ec0,
        false,
        false,
        COPY_ENTRY,
        COPY_HEADER,
    ),
    (
        0x1181_48cc,
        0x020c_3764,
        false,
        false,
        0x1181_48d0,
        COPY_HEADER,
    ),
    (0x1181_48d0, 0xac66, true, true, 0x1181_48d2, COPY_HEADER),
    (0x1181_48d2, 0x5f37, true, true, 0x1181_48d4, COPY_HEADER),
    (0x1181_48d4, 0xb2c7, true, false, 0x1181_48d6, COPY_HEADER),
    (0x1181_48d6, 0x9247, true, false, 0x1181_48d8, COPY_HEADER),
    (0x1181_48d8, 0x1c66, true, true, 0x1181_48da, COPY_HEADER),
    (0x1181_48da, 0x1d45, true, false, COPY_END, COPY_HEADER),
];

const SCHEDULE: &[(u32, u32, bool, bool, u32, u32)] = &[
    (0x1181_4794, 0x0ce6, true, false, ENTRY, HEADER),
    (0x1181_4796, 0x0e6c, true, false, 0x1181_4798, HEADER),
    (0x1181_4798, 0x4c6e, true, false, 0x1181_479a, HEADER),
    (0x1181_479a, 0x2ce6, true, true, 0x1181_47a0, HEADER),
    (0x1181_47a0, 0x9407, true, false, 0x1181_47a2, BODY_HEADER),
    (0x1181_47a2, 0x2d66, true, true, 0x1181_47a4, BODY_HEADER),
    (0x1181_47a4, 0xa70e, true, true, 0x1181_47a6, BODY_HEADER),
    (0x1181_47a6, 0x9341, true, true, 0x1181_47a8, BODY_HEADER),
    (
        0x1181_47a8,
        0x0198_0a58,
        false,
        false,
        0x1181_47ac,
        BODY_HEADER,
    ),
    (0x1181_47ac, 0xf9e6, true, false, 0x1181_47ae, BODY_HEADER),
    (0x1181_47ae, 0x9c66, true, true, 0x1181_47b0, BODY_HEADER),
    (0x1181_47b0, 0x62da, true, false, END, BODY_HEADER),
];

impl Cpu {
    // The guest sums signed bytes and counts nonzero bytes in a
    // 256-byte buffer. SPLOOP ii=2 runs the signed byte load at stage 0,
    // a three-cycle NOP, the B4 initialization at stage 4, and the
    // add/compare/xor/accumulate chain at stages 5, 6 and 7. SPMASK L2
    // (0x2ce6) masks MV .L2X A8,B4 once. SPMASK S1 (0x2d66) masks
    // MV .S1 A14,A5 once; the L2 ADD .L2X B4,A6,B4 in the same packet
    // repeats, so B4 wraps the signed sum of all bytes. The compare,
    // toggle and final add repeat to count nonzero bytes in A5.
    pub(super) fn aprs_9600_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP APRS 9600 loop at {:#010x}",
            self.pc
        );
        let mut ops = Vec::with_capacity(SCHEDULE.len());
        for &(address, bits, short, parallel, next, header) in SCHEDULE {
            let op = fetch(&self.memory.bytes, address)?;
            ensure!(
                op.pc == address
                    && op.bits == bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.next == next
                    && op.header == header,
                "unexpected DSP APRS 9600 loop op at {address:#010x}"
            );
            ops.push(op);
        }
        let [
            _,
            load,
            _,
            copy_mask,
            copy_b4,
            reset_mask,
            reset_a5,
            add_b4,
            cmpeq,
            xor,
            _,
            last,
        ] = ops.as_slice()
        else {
            bail!("short DSP APRS 9600 schedule");
        };
        ensure!(
            copy_mask.bits == 0x2ce6 && reset_mask.bits == 0x2d66,
            "unexpected DSP APRS 9600 byte scan mask"
        );
        ensure!(
            self.regs.ilc == COUNT,
            "unexpected DSP APRS 9600 loop count {}",
            self.regs.ilc
        );
        let source = self.regs.read(false, 4)?;
        let source_end = source
            .checked_add(COUNT)
            .context("DSP APRS 9600 source overflow")?;
        ensure!(
            source >= RAM_START && source_end <= RAM_END,
            "unexpected DSP APRS 9600 source range {source:#010x}"
        );
        self.retire()?;
        self.check_loop_entry()?;
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let once = [(4, *copy_b4), (5, *reset_a5)];
        let body = [(0, *load), (5, *add_b4), (5, *cmpeq), (6, *xor), (7, *last)];
        self.filter_loop(STEP, COUNT, &once, &body, *last)
    }

    // The guest copies doublewords from A3 to a stack buffer at B15+104.
    // SPLOOPD ii=2 adds two iterations to ILC = B4. The protected LDDW at
    // stage 0 stalls the next packet by four cycles, so the SPMASK D2
    // packet is at stage 5, the A4->B4 move at stage 6, and the store at
    // stage 7. SPMASK D2 masks the ADDAW that sets B6 once; the A5->B5
    // move in the same packet and the later moves/store repeat.
    pub(super) fn aprs_9600_copy_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == COPY_ENTRY,
            "unexpected DSP APRS 9600 copy loop at {:#010x}",
            self.pc
        );
        let mut ops = Vec::with_capacity(COPY_SCHEDULE.len());
        for &(address, bits, short, parallel, next, header) in COPY_SCHEDULE {
            let op = fetch(&self.memory.bytes, address)?;
            ensure!(
                op.pc == address
                    && op.bits == bits
                    && op.short == short
                    && op.parallel == parallel
                    && op.next == next
                    && op.header == header,
                "unexpected DSP APRS 9600 copy loop op at {address:#010x}"
            );
            ops.push(op);
        }
        let [_, _, _, load, spmask, addaw, move_b5, move_b4, _, store] = ops.as_slice() else {
            bail!("short DSP APRS 9600 copy schedule");
        };
        ensure!(
            load.header & 0x10_0000 != 0,
            "missing DSP APRS 9600 copy load protection"
        );
        let mut load = *load;
        load.header &= !0x10_0000;
        ensure!(
            spmask.bits == 0xac66 && addaw.bits == 0x5f37,
            "unexpected DSP APRS 9600 copy mask"
        );
        let ilc = self.regs.ilc;
        ensure!(
            self.regs.read(true, 4)? == ilc,
            "unexpected DSP APRS 9600 copy loop count register"
        );
        let count = ilc
            .checked_add(COPY_BIAS)
            .context("DSP APRS 9600 copy loop count overflow")?;
        ensure!(
            (COPY_BIAS..=COPY_LIMIT).contains(&count),
            "unexpected DSP APRS 9600 copy loop count {ilc}"
        );
        let bytes = count
            .checked_mul(8)
            .context("DSP APRS 9600 copy size overflow")?;
        let source = self.regs.read(false, 3)?;
        let source_end = source
            .checked_add(bytes)
            .context("DSP APRS 9600 copy source overflow")?;
        ensure!(
            source.is_multiple_of(8) && source >= RAM_START && source_end <= RAM_END,
            "unexpected DSP APRS 9600 copy source range {source:#010x}"
        );
        let stack = self.regs.read(true, 15)?;
        let destination = stack
            .checked_add(104)
            .context("DSP APRS 9600 copy destination overflow")?;
        let destination_end = destination
            .checked_add(bytes)
            .context("DSP APRS 9600 copy destination overflow")?;
        ensure!(
            destination.is_multiple_of(8) && destination >= RAM_START && destination_end <= RAM_END,
            "unexpected DSP APRS 9600 copy destination range {destination:#010x}"
        );
        self.retire()?;
        self.check_loop_entry()?;
        self.progress.loops += 1;
        self.progress.iterations += count;
        let once = [(5, *addaw)];
        let body = [(0, load), (5, *move_b5), (6, *move_b4), (7, *store)];
        self.filter_loop(COPY_STEP, count, &once, &body, *store)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BODY_HEADER, COPY_BIAS, COPY_END, COPY_ENTRY, COPY_HEADER, COPY_LIMIT, COPY_SCHEDULE,
        COPY_STEP, COUNT, Cpu, END, ENTRY, HEADER, RAM_END, RAM_START, STEP,
    };
    use crate::dsp::reset::prefix::Trace;
    use anyhow::{Context as _, Result, ensure};

    const SOURCE_ADDR: u32 = 0x1183_0000;
    const PACKET: [u32; 16] = [
        0x3680_a359,
        0x8418_8a34,
        0x3600_a358,
        0x0090_09fa,
        0x5d8c_0254,
        0x0e6c_0ce6,
        0x2ce6_4c6e,
        0xec01_2000,
        0x2d66_9407,
        0x9341_a70e,
        0x0198_0a58,
        0x9c66_f9e6,
        0x8263_62da,
        0x9646_0c6e,
        0x0696_1048,
        0xe760_088e,
    ];

    fn make_cpu() -> Result<Cpu> {
        let mut cpu = Cpu::start(
            &vec![0; 0x40000],
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        for (index, &word) in PACKET.iter().enumerate() {
            let address = 0x1181_4780 + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        Ok(cpu)
    }

    fn configure_cpu(
        mut cpu: Cpu,
        source: &[u8],
        source_addr: u32,
        a14: u32,
        a8: u32,
    ) -> Result<Cpu> {
        ensure!(
            source.len() == usize::try_from(COUNT)?,
            "short APRS 9600 source"
        );
        for (index, &byte) in source.iter().enumerate() {
            let address = source_addr + u32::try_from(index)?;
            cpu.memory.store(address, 1, u64::from(byte))?;
        }
        cpu.regs.write(false, 4, source_addr)?;
        cpu.regs.write(false, 14, a14)?;
        cpu.regs.write(false, 8, a8)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.regs.write(false, 6, 0xdead_beef)?;
        cpu.regs.write(true, 4, 0xdead_beef)?;
        cpu.regs.ilc = COUNT;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn scalar(source: &[u8], source_addr: u32, a14: u32, a8: u32) -> Result<[u32; 5]> {
        ensure!(
            source.len() == usize::try_from(COUNT)?,
            "short APRS 9600 source"
        );
        let last = *source.last().context("empty APRS 9600 source")?;
        let nonzero = u32::try_from(source.iter().filter(|&&byte| byte != 0).count())?;
        let sum = source.iter().fold(0_u32, |acc, &byte| {
            acc.wrapping_add(i32::from(byte.cast_signed()).cast_unsigned())
        });
        let last = i32::from(last.cast_signed()).cast_unsigned();
        Ok([
            source_addr + COUNT,
            a14.wrapping_add(nonzero),
            u32::from(last != 0),
            last,
            a8.wrapping_add(sum),
        ])
    }

    fn check_loop(
        cpu: &Cpu,
        source: &[u8],
        source_addr: u32,
        a14: u32,
        a8: u32,
        clock: u32,
        setup: bool,
    ) -> Result<()> {
        let [a4, a5, a3, a6, b4] = scalar(source, source_addr, a14, a8)?;
        let cycles = (COUNT - 1) * STEP + 8;
        let (clock, packets, compact, wide) = if setup {
            (clock + 1 + cycles, 1 + cycles, COUNT * 4 + 3, COUNT)
        } else {
            (clock + cycles, cycles, COUNT * 4 + 2, COUNT)
        };
        assert_eq!(cpu.pc, END, "wrong APRS 9600 return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong APRS 9600 cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong APRS 9600 packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong APRS 9600 loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong APRS 9600 iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong APRS 9600 compact count"
        );
        assert_eq!(cpu.progress.wide, wide, "wrong APRS 9600 wide count");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            a4,
            "wrong APRS 9600 source pointer"
        );
        assert_eq!(
            cpu.regs.read(false, 5)?,
            a5,
            "wrong APRS 9600 nonzero count"
        );
        assert_eq!(cpu.regs.read(false, 3)?, a3, "wrong APRS 9600 final flag");
        assert_eq!(cpu.regs.read(false, 6)?, a6, "wrong APRS 9600 final byte");
        assert_eq!(cpu.regs.read(true, 4)?, b4, "wrong APRS 9600 signed sum");
        assert!(cpu.memory.changes.is_empty(), "APRS 9600 loop wrote memory");
        Ok(())
    }

    #[test]
    fn aprs_9600_loop_counts_nonzero_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let source: Vec<u8> = (0..=255_u8).collect();
        let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0, 0)?;
        cpu.aprs_9600_loop()?;
        Ok(check_loop(&cpu, &source, SOURCE_ADDR, 0, 0, 0, false)?)
    }

    #[test]
    fn aprs_9600_loop_runs_from_the_marker_packet() -> Result<(), Box<dyn std::error::Error>> {
        let source: Vec<u8> = (0..=255_u8).collect();
        let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0x1234, 0xffff_fff0)?;
        cpu.pc = 0x1181_4794;
        cpu.issue()?;
        Ok(check_loop(
            &cpu,
            &source,
            SOURCE_ADDR,
            0x1234,
            0xffff_fff0,
            0,
            true,
        )?)
    }

    #[test]
    fn aprs_9600_loop_honors_masked_setup_and_signed_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        let count = usize::try_from(COUNT)?;
        let mut pattern = vec![0_u8; count];
        for (index, byte) in pattern.iter_mut().enumerate() {
            *byte = u8::try_from((index * 37 + 11) & 0xff)?;
        }
        let cases: [(Vec<u8>, u32, u32); 8] = [
            (vec![0; count], 0, 0),
            (vec![0xff; count], 0, 0),
            (vec![0x80; count], 0xffff_ffff, 0x8000_0000),
            (vec![0x7f; count], 0x8000_0000, 0xffff_ffff),
            (pattern.clone(), 0x1234, 0xffff_fff0),
            (pattern, 0xffff_ffff, 0x1234_5678),
            ((0..=255_u8).collect(), 0, 0),
            ((0..=255_u8).rev().collect(), 0xdead_beef, 0x8000_0000),
        ];
        for (source, a14, a8) in cases {
            let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, a14, a8)?;
            cpu.aprs_9600_loop()?;
            check_loop(&cpu, &source, SOURCE_ADDR, a14, a8, 0, false)?;
        }
        Ok(())
    }

    #[test]
    fn aprs_9600_loop_sums_altered_late_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let count = usize::try_from(COUNT)?;
        let mut cases = Vec::new();
        for last in [0x01_u8, 0x7f, 0x80, 0xff] {
            let mut source = vec![0_u8; count];
            *source.last_mut().context("empty APRS 9600 source")? = last;
            cases.push((source, 0_u32, 0_u32));
        }
        let mut source = vec![0xff_u8; count];
        *source.last_mut().context("empty APRS 9600 source")? = 0;
        cases.push((source, 0xffff_ffff, 0x8000_0000));
        let mut source = vec![0_u8; count];
        *source.first_mut().context("empty APRS 9600 source")? = 0x7f;
        *source.last_mut().context("empty APRS 9600 source")? = 0x80;
        cases.push((source, 0x1234_5678, 0xffff_ffff));
        let mut source = vec![0xff_u8; count];
        *source
            .get_mut(count - 2)
            .context("short APRS 9600 source")? = 0x80;
        cases.push((source, 0, 0));
        for (source, a14, a8) in cases {
            let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, a14, a8)?;
            cpu.aprs_9600_loop()?;
            check_loop(&cpu, &source, SOURCE_ADDR, a14, a8, 0, false)?;
        }
        Ok(())
    }

    #[test]
    fn aprs_9600_loop_accepts_unaligned_and_last_ram_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let source: Vec<u8> = (0..=255_u8).rev().collect();
        let unaligned = SOURCE_ADDR + 1;
        let mut cpu = configure_cpu(make_cpu()?, &source, unaligned, 0, 0)?;
        cpu.aprs_9600_loop()?;
        check_loop(&cpu, &source, unaligned, 0, 0, 0, false)?;

        let last_window = RAM_END - COUNT;
        let mut cpu = configure_cpu(make_cpu()?, &source, last_window, 0, 0)?;
        cpu.aprs_9600_loop()?;
        Ok(check_loop(&cpu, &source, last_window, 0, 0, 0, false)?)
    }

    #[test]
    fn aprs_9600_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let source: Vec<u8> = (0..=255_u8).collect();
        for address in [
            0x1181_4794,
            0x1181_4796,
            0x1181_4798,
            0x1181_479a,
            0x1181_47a0,
            0x1181_47a2,
            0x1181_47a4,
            0x1181_47a6,
            0x1181_47a8,
            0x1181_47ac,
            0x1181_47ae,
            0x1181_47b0,
            0x1181_479c,
            0x1181_47bc,
        ] {
            let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0, 0)?;
            let width = if address == 0x1181_47a8 { 4 } else { 2 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.aprs_9600_loop().is_err(),
                "accepted changed APRS 9600 word at {address:#010x}"
            );
            assert_eq!(
                cpu.clock, 0,
                "changed APRS 9600 word at {address:#010x} advanced clock"
            );
            assert_eq!(
                cpu.progress.packets, 0,
                "changed APRS 9600 word at {address:#010x} issued packets"
            );
            assert_eq!(
                cpu.progress.loops, 0,
                "changed APRS 9600 word at {address:#010x} ran a loop"
            );
            assert_eq!(
                cpu.progress.iterations, 0,
                "changed APRS 9600 word at {address:#010x} ran iterations"
            );
            assert_eq!(
                cpu.regs.read(false, 4)?,
                SOURCE_ADDR,
                "changed APRS 9600 word at {address:#010x} wrote A4"
            );
            assert_eq!(
                cpu.regs.read(false, 5)?,
                0xdead_beef,
                "changed APRS 9600 word at {address:#010x} wrote A5"
            );
            assert_eq!(
                cpu.regs.read(true, 4)?,
                0xdead_beef,
                "changed APRS 9600 word at {address:#010x} wrote B4"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed APRS 9600 word at {address:#010x} wrote memory"
            );
        }
        for header in [HEADER ^ 2, HEADER ^ (1 << 16)] {
            let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0, 0)?;
            cpu.memory.store(0x1181_479c, 4, u64::from(header))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.aprs_9600_loop().is_err(),
                "accepted changed APRS 9600 packet header {header:#010x}"
            );
        }
        let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0, 0)?;
        cpu.memory
            .store(0x1181_47bc, 4, u64::from(BODY_HEADER ^ 2))?;
        cpu.memory.changes.clear();
        assert!(
            cpu.aprs_9600_loop().is_err(),
            "accepted changed APRS 9600 body header"
        );
        Ok(())
    }

    #[test]
    fn aprs_9600_loop_rejects_bad_entry_count_and_source() -> Result<(), Box<dyn std::error::Error>>
    {
        let source: Vec<u8> = (0..=255_u8).collect();
        let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0, 0)?;
        cpu.pc = ENTRY + 2;
        assert!(
            cpu.aprs_9600_loop().is_err(),
            "accepted wrong APRS 9600 entry"
        );
        for count in [0_u32, COUNT - 1, COUNT + 1, u32::MAX] {
            let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0, 0)?;
            cpu.regs.ilc = count;
            assert!(
                cpu.aprs_9600_loop().is_err(),
                "accepted wrong APRS 9600 count {count}"
            );
        }
        for source_addr in [RAM_START - 1, RAM_END - COUNT + 1, u32::MAX - 10] {
            let mut cpu = configure_cpu(make_cpu()?, &source, SOURCE_ADDR, 0, 0)?;
            cpu.regs.write(false, 4, source_addr)?;
            assert!(
                cpu.aprs_9600_loop().is_err(),
                "accepted APRS 9600 source {source_addr:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS"]
    fn aprs_9600_loop_matches_stock_v103_packet() -> Result<(), Box<dyn std::error::Error>> {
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
        for (index, &word) in PACKET.iter().enumerate() {
            let address = 0x1181_4780 + u32::try_from(index)? * 4;
            assert_eq!(
                cpu.memory.load(address, 4)?,
                u64::from(word),
                "stock V1.03 APRS 9600 word {index}"
            );
        }
        let source: Vec<u8> = (0..=255_u8).collect();
        let mut cpu = configure_cpu(cpu, &source, SOURCE_ADDR, 0, 0)?;
        cpu.aprs_9600_loop()?;
        Ok(check_loop(&cpu, &source, SOURCE_ADDR, 0, 0, 0, false)?)
    }

    const COPY_PACKET: [u32; 8] = [
        0x4c6e_4e27,
        0xda6f_0ce7,
        0x018d_5ec0,
        0x020c_3764,
        0x5f37_ac66,
        0x9247_b2c7,
        0x1d45_1c66,
        0xee74_130c,
    ];

    fn copy_cpu() -> Result<Cpu> {
        let mut cpu = Cpu::start(
            &vec![0; 0x40000],
            &Trace {
                target: COPY_ENTRY,
                ..Trace::default()
            },
        )?;
        for (index, &word) in COPY_PACKET.iter().enumerate() {
            let address = 0x1181_48c0 + u32::try_from(index)? * 4;
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        Ok(cpu)
    }

    const fn sentinel(bank: bool, reg: u32) -> u32 {
        let base = if bank { 0x5a5a_0100 } else { 0x5a5a_0000 };
        base ^ reg.wrapping_mul(0x0101_0101)
    }

    fn configure_copy(
        mut cpu: Cpu,
        source: &[u64],
        source_addr: u32,
        destination: u32,
        count: u32,
    ) -> Result<Cpu> {
        ensure!(
            source.len() == usize::try_from(count)?,
            "short APRS 9600 copy source"
        );
        for (index, &value) in source.iter().enumerate() {
            let address = source_addr + u32::try_from(index)? * 8;
            cpu.memory.store(address, 8, value)?;
        }
        let ilc = count
            .checked_sub(COPY_BIAS)
            .context("short APRS 9600 copy count")?;
        for reg in 0..32_u32 {
            if !matches!(reg, 3..=5) {
                cpu.regs.write(false, reg, sentinel(false, reg))?;
            }
            if !matches!(reg, 4 | 5 | 6 | 15) {
                cpu.regs.write(true, reg, sentinel(true, reg))?;
            }
        }
        cpu.regs.write(false, 3, source_addr)?;
        cpu.regs.write(true, 4, ilc)?;
        cpu.regs.write(
            true,
            15,
            destination
                .checked_sub(104)
                .context("short APRS 9600 copy stack")?,
        )?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 6, 0xdead_beef)?;
        cpu.regs.ilc = ilc;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn check_copy(
        cpu: &Cpu,
        source: &[u64],
        source_addr: u32,
        destination: u32,
        count: u32,
        setup: bool,
    ) -> Result<()> {
        let bytes = count.checked_mul(8).context("APRS 9600 copy size")?;
        let cycles = (count - 1) * COPY_STEP + 7 + 1;
        let (clock, packets, compact, wide) = if setup {
            (1 + cycles, 1 + cycles, count * 3 + 3, count + 1)
        } else {
            (cycles, cycles, count * 3 + 1, count)
        };
        assert_eq!(cpu.pc, COPY_END, "wrong APRS 9600 copy return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong APRS 9600 copy cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong APRS 9600 copy packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong APRS 9600 copy loop count");
        assert_eq!(
            cpu.progress.iterations, count,
            "wrong APRS 9600 copy iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong APRS 9600 copy compact count"
        );
        assert_eq!(cpu.progress.wide, wide, "wrong APRS 9600 copy wide count");
        assert_eq!(
            cpu.regs.read(false, 3)?,
            source_addr + bytes,
            "wrong APRS 9600 copy source pointer"
        );
        assert_eq!(
            cpu.regs.read(true, 6)?,
            destination + bytes,
            "wrong APRS 9600 copy destination pointer"
        );
        let last = *source.last().context("empty APRS 9600 copy source")?;
        let low = u32::try_from(last & 0xffff_ffff)?;
        let high = u32::try_from(last >> 32)?;
        assert_eq!(cpu.regs.read(false, 4)?, low, "wrong APRS 9600 copy A4");
        assert_eq!(cpu.regs.read(false, 5)?, high, "wrong APRS 9600 copy A5");
        assert_eq!(cpu.regs.read(true, 4)?, low, "wrong APRS 9600 copy B4");
        assert_eq!(cpu.regs.read(true, 5)?, high, "wrong APRS 9600 copy B5");
        assert_eq!(
            cpu.regs.read(true, 15)?,
            destination - 104,
            "wrong APRS 9600 copy stack pointer"
        );
        for reg in 0..32_u32 {
            if !matches!(reg, 3..=5) {
                assert_eq!(
                    cpu.regs.read(false, reg)?,
                    sentinel(false, reg),
                    "APRS 9600 copy clobbered A{reg}"
                );
            }
            if !matches!(reg, 4 | 5 | 6 | 15) {
                assert_eq!(
                    cpu.regs.read(true, reg)?,
                    sentinel(true, reg),
                    "APRS 9600 copy clobbered B{reg}"
                );
            }
        }
        let mut expected = Vec::new();
        for (index, &value) in source.iter().enumerate() {
            let address = destination + u32::try_from(index)? * 8;
            assert_eq!(
                cpu.memory.load(address, 8)?,
                value,
                "wrong APRS 9600 copy word {index}"
            );
            for (offset, byte) in value.to_le_bytes().into_iter().enumerate() {
                expected.push((address + u32::try_from(offset)?, byte));
            }
        }
        assert_eq!(
            cpu.memory.changes, expected,
            "wrong APRS 9600 copy memory writes"
        );
        Ok(())
    }

    #[test]
    fn aprs_9600_copy_loop_copies_varied_doublewords_and_honors_prot()
    -> Result<(), Box<dyn std::error::Error>> {
        for count in [2_u32, 3, 12] {
            let mut source = Vec::new();
            for index in 0..count {
                let value = 0x0123_4567_89ab_cdef_u64
                    .wrapping_mul(u64::from(index) + 1)
                    .rotate_left(index * 3);
                source.push(value);
            }
            let source_addr = 0x1183_0000 + count * 8;
            let destination = 0x1183_2000 + count * 8;
            let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
            cpu.aprs_9600_copy_loop()?;
            check_copy(&cpu, &source, source_addr, destination, count, false)?;
        }
        Ok(())
    }

    #[test]
    fn aprs_9600_copy_loop_runs_from_the_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        let count = 12_u32;
        let mut source = Vec::new();
        for index in 0..count {
            source.push(0xfedc_ba98_7654_3210_u64 ^ (u64::from(index) << 40) ^ u64::from(index));
        }
        let source_addr = 0x1183_0000;
        let destination = 0x1183_2000;
        let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
        cpu.regs.write(false, 3, source_addr - 80)?;
        cpu.regs.ilc = 0;
        cpu.pc = 0x1181_48c4;
        cpu.issue()?;
        Ok(check_copy(
            &cpu,
            &source,
            source_addr,
            destination,
            count,
            true,
        )?)
    }

    #[test]
    fn aprs_9600_copy_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = vec![0x0123_4567_89ab_cdef_u64; 12];
        let source_addr = 0x1183_0000;
        let destination = 0x1183_2000;
        let count = u32::try_from(source.len())?;
        for &(address, _, short, _, _, _) in COPY_SCHEDULE {
            let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.aprs_9600_copy_loop().is_err(),
                "accepted changed APRS 9600 copy word at {address:#010x}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed APRS 9600 copy word at {address:#010x} wrote memory"
            );
        }
        for header in [
            COPY_HEADER ^ 0x10_0000,
            COPY_HEADER ^ (1 << 16),
            COPY_HEADER ^ (1 << 21),
            COPY_HEADER ^ 1,
        ] {
            let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
            cpu.memory.store(0x1181_48dc, 4, u64::from(header))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.aprs_9600_copy_loop().is_err(),
                "accepted changed APRS 9600 copy header {header:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn aprs_9600_copy_loop_rejects_bad_entry_count_and_ranges()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = vec![0x0123_4567_89ab_cdef_u64; 12];
        let source_addr = 0x1183_0000;
        let destination = 0x1183_2000;
        let count = u32::try_from(source.len())?;
        let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
        cpu.pc = COPY_ENTRY + 2;
        assert!(
            cpu.aprs_9600_copy_loop().is_err(),
            "accepted wrong APRS 9600 copy entry"
        );
        for ilc in [
            0_u32,
            count - COPY_BIAS - 1,
            count - COPY_BIAS + 1,
            COPY_LIMIT,
        ] {
            let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
            cpu.regs.ilc = ilc;
            assert!(
                cpu.aprs_9600_copy_loop().is_err(),
                "accepted wrong APRS 9600 copy count {ilc}"
            );
        }
        for ilc in [COPY_LIMIT - 1, u32::MAX] {
            let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
            cpu.regs.write(true, 4, ilc)?;
            cpu.regs.ilc = ilc;
            assert!(
                cpu.aprs_9600_copy_loop().is_err(),
                "accepted out-of-range APRS 9600 copy count {ilc}"
            );
        }
        let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
        cpu.regs.write(true, 4, count - COPY_BIAS + 1)?;
        assert!(
            cpu.aprs_9600_copy_loop().is_err(),
            "accepted mismatched APRS 9600 copy count register"
        );
        for (bad_source, bad_destination) in [
            (source_addr + 1, destination),
            (source_addr, destination + 1),
        ] {
            let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
            cpu.regs.write(false, 3, bad_source)?;
            cpu.regs.write(true, 15, bad_destination - 104)?;
            assert!(
                cpu.aprs_9600_copy_loop().is_err(),
                "accepted misaligned APRS 9600 copy at {bad_source:#010x} -> {bad_destination:#010x}"
            );
        }
        for (bad_source, bad_stack) in [
            (RAM_START - 8, destination - 104),
            (RAM_END - count * 8 + 8, destination - 104),
            (source_addr, RAM_START - 112),
            (source_addr, RAM_END - count * 8 - 104 + 8),
            (u32::MAX - 4, destination - 104),
            (source_addr, u32::MAX - 100),
        ] {
            let mut cpu = configure_copy(copy_cpu()?, &source, source_addr, destination, count)?;
            cpu.regs.write(false, 3, bad_source)?;
            cpu.regs.write(true, 15, bad_stack)?;
            assert!(
                cpu.aprs_9600_copy_loop().is_err(),
                "accepted out-of-range APRS 9600 copy at {bad_source:#010x} -> {bad_stack:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "needs THD75_SECTIONS"]
    fn aprs_9600_copy_loop_matches_stock_v103_packet() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        let cpu = Cpu::start(
            &data,
            &Trace {
                target: COPY_ENTRY,
                ..Trace::default()
            },
        )?;
        for (index, &word) in COPY_PACKET.iter().enumerate() {
            let address = 0x1181_48c0 + u32::try_from(index)? * 4;
            assert_eq!(
                cpu.memory.load(address, 4)?,
                u64::from(word),
                "stock V1.03 APRS 9600 copy word {index}"
            );
        }
        let mut source = Vec::new();
        for index in 0..12_u64 {
            source.push(0x0123_4567_89ab_cdef_u64.wrapping_mul(index + 1));
        }
        let source_addr = 0x1183_0000;
        let destination = 0x1183_2000;
        let count = u32::try_from(source.len())?;
        let mut cpu = configure_copy(cpu, &source, source_addr, destination, count)?;
        cpu.aprs_9600_copy_loop()?;
        Ok(check_copy(
            &cpu,
            &source,
            source_addr,
            destination,
            count,
            false,
        )?)
    }
}
