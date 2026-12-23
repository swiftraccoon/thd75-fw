// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR task 4 bit-pack loop at `0x1180_db60`.

use super::super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0x1180_db60;
const END: u32 = 0x1180_dba8;
const STEP: u32 = 7;
const COUNT: u32 = 330;
const LAST: u32 = 8;
const CYCLES: u32 = (COUNT - 1) * STEP + LAST + 1;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;
// B4 advances once every eight iterations. COUNT = 330 completes 41
// bytes and leaves the final two tail bits in the 42nd byte.
const DESTINATION_SPAN: u32 = 42;

#[derive(Clone, Copy)]
struct ScheduleOp {
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    header: u32,
}

// The SPLOOPD marker, its parallel setup packet, the body through the
// parallel SPKERNEL, and the two predicated instructions in the last
// packet. SPMASK L1 (`0x2c67`) masks the two L1 moves and SPMASK S2
// (`0x2e66`) masks the S2 move; the remaining instructions repeat.
const SCHEDULE: &[ScheduleOp] = &[
    ScheduleOp {
        pc: 0x1180_db60,
        bits: 0x0f67,
        short: true,
        parallel: true,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db62,
        bits: 0xca86,
        short: true,
        parallel: true,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db64,
        bits: 0x0a3d_02b4,
        short: false,
        parallel: true,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db68,
        bits: 0x02cc_6a36,
        short: false,
        parallel: true,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db6c,
        bits: 0xdbef,
        short: true,
        parallel: false,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db6e,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db70,
        bits: 0x7346,
        short: true,
        parallel: true,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db72,
        bits: 0x0f5c,
        short: true,
        parallel: false,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db74,
        bits: 0x0c6e,
        short: true,
        parallel: false,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db76,
        bits: 0x35d1,
        short: true,
        parallel: true,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db78,
        bits: 0x125d,
        short: true,
        parallel: false,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db7a,
        bits: 0x0c6e,
        short: true,
        parallel: false,
        header: 0xef20_0983,
    },
    ScheduleOp {
        pc: 0x1180_db80,
        bits: 0xbae3,
        short: true,
        parallel: false,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db82,
        bits: 0x2c67,
        short: true,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db84,
        bits: 0x9246,
        short: true,
        parallel: false,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db86,
        bits: 0x2e66,
        short: true,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db88,
        bits: 0xda0f,
        short: true,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db8a,
        bits: 0x72c6,
        short: true,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db8c,
        bits: 0x0015_0a5a,
        short: false,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db90,
        bits: 0x66e2,
        short: true,
        parallel: false,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db92,
        bits: 0x89e6,
        short: true,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db94,
        bits: 0x0294_b6e0,
        short: false,
        parallel: false,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db98,
        bits: 0x1c66,
        short: true,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_db9a,
        bits: 0x0255,
        short: true,
        parallel: true,
        header: 0xeae0_323a,
    },
    ScheduleOp {
        pc: 0x1180_dba0,
        bits: 0x2210_205a,
        short: false,
        parallel: true,
        header: 0xe400_0c00,
    },
    ScheduleOp {
        pc: 0x1180_dba4,
        bits: 0x2310_3236,
        short: false,
        parallel: false,
        header: 0xe400_0c00,
    },
];

const MASKED: &[(u32, u32)] = &[
    (0x1180_db6e, 0x2c67),
    (0x1180_db70, 0x7346),
    (0x1180_db82, 0x2c67),
    (0x1180_db84, 0x9246),
    (0x1180_db86, 0x2e66),
    (0x1180_db88, 0xda0f),
];

impl Cpu {
    // The guest sets A6 = A21, stores A20 at B15+8 and B5 at A19+A3,
    // and loads ILC from B7. SPLOOPD ii=7 adds one iteration to ILC,
    // so the loop reads COUNT source bits from A6 and writes bytes to
    // B4. B6 starts the bit position at zero. Each iteration shifts
    // one source bit into the byte at B4; every eight bits B0 advances
    // B4 and A4 and stores A20 in the next byte. Check the complete
    // schedule, count, and every pointer before the first store.
    pub(in crate::dsp::reset::engine) fn dstar_pack_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR pack loop at {:#010x}",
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
                    && op.header == expected.header
                    && op.next == next,
                "unexpected DSP D-STAR pack op at {:#010x}",
                expected.pc
            );
        }
        let count = self.regs.read(true, 7)?;
        ensure!(
            count == COUNT - 1,
            "unexpected DSP D-STAR pack loop count {count}"
        );
        ensure!(
            self.regs.read(true, 6)? == 0,
            "unexpected DSP D-STAR pack bit position"
        );
        let source = self.regs.read(false, 21)?;
        let source_end = source
            .checked_add(COUNT)
            .context("DSP D-STAR pack source overflow")?;
        ensure!(
            source >= RAM_START && source_end <= RAM_END,
            "unexpected DSP D-STAR pack source range {source:#010x}"
        );
        let destination = self.regs.read(true, 4)?;
        let destination_end = destination
            .checked_add(DESTINATION_SPAN)
            .context("DSP D-STAR pack destination overflow")?;
        ensure!(
            destination >= RAM_START && destination_end <= RAM_END,
            "unexpected DSP D-STAR pack destination range {destination:#010x}"
        );
        let stack = self
            .regs
            .read(true, 15)?
            .checked_add(8)
            .context("DSP D-STAR pack stack overflow")?;
        ensure!(
            (RAM_START..RAM_END).contains(&stack),
            "unexpected DSP D-STAR pack stack store {stack:#010x}"
        );
        let setup = self
            .regs
            .read(false, 19)?
            .checked_add(self.regs.read(false, 3)?)
            .context("DSP D-STAR pack setup overflow")?;
        ensure!(
            (RAM_START..RAM_END).contains(&setup),
            "unexpected DSP D-STAR pack setup store {setup:#010x}"
        );
        self.check_budget(1 + CYCLES)?;
        self.pipeline(END, STEP, COUNT, MASKED)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COUNT, CYCLES, Cpu, DESTINATION_SPAN, END, ENTRY, MASKED, RAM_END, RAM_START, SCHEDULE,
    };
    use crate::dsp::reset::{engine::ISSUE_LIMIT, packet::spmask, prefix::Trace};
    use crate::reception::DirectCall;
    use anyhow::{Context as _, Result, bail, ensure};

    const SOURCE: u32 = 0x1182_0000;
    const DESTINATION: u32 = 0x1183_0000;
    const STACK: u32 = 0x1183_8000;
    const A19: u32 = 0x1182_8000;
    const A3: u32 = 0x10;
    const B18: u32 = 0x1182_f990;
    const A20: u32 = 0x5a;
    const B5: u32 = 0x33;
    const HEADER_BYTES: usize = 41;
    const TAIL_BITS: usize = 2;

    fn image() -> Result<Vec<u8>> {
        let mut data = vec![0; 0x4_0000];
        for expected in SCHEDULE {
            let offset = usize::try_from(expected.pc - RAM_START)?;
            if expected.short {
                let half = (expected.pc & 31) >> 1;
                let raw = u16::try_from(expected.bits)?;
                let word = offset & !3;
                let at = if half & 1 == 0 { word } else { word + 2 };
                data.get_mut(at..at + 2)
                    .context("short D-STAR pack image")?
                    .copy_from_slice(&raw.to_le_bytes());
            } else {
                let raw = expected.bits | u32::from(expected.parallel);
                data.get_mut(offset..offset + 4)
                    .context("wide D-STAR pack image")?
                    .copy_from_slice(&raw.to_le_bytes());
            }
            let header_at = usize::try_from(((expected.pc & !0x1f) + 0x1c) - RAM_START)?;
            data.get_mut(header_at..header_at + 4)
                .context("D-STAR pack header")?
                .copy_from_slice(&expected.header.to_le_bytes());
        }
        Ok(data)
    }

    fn pattern_bits() -> Result<Vec<u8>> {
        let mut bits = Vec::with_capacity(usize::try_from(COUNT)?);
        for index in 0..COUNT {
            bits.push(u8::try_from((index * 7 + 3) & 1)?);
        }
        Ok(bits)
    }

    fn header_bits(header: &[u8]) -> Result<Vec<u8>> {
        ensure!(header.len() == HEADER_BYTES, "wrong D-STAR header length");
        ensure!(
            usize::try_from(COUNT)? == HEADER_BYTES * 8 + TAIL_BITS,
            "D-STAR header bit count does not match the loop count"
        );
        let mut bits = Vec::with_capacity(usize::try_from(COUNT)?);
        for &byte in header {
            for shift in 0..8 {
                bits.push((byte >> shift) & 1);
            }
        }
        bits.extend([0; TAIL_BITS]);
        ensure!(
            bits.len() == usize::try_from(COUNT)?,
            "wrong D-STAR header bit count"
        );
        Ok(bits)
    }

    fn configure_with(
        mut cpu: Cpu,
        bits: &[u8],
        a20: u32,
        b5: u32,
        stack: u32,
        destination: u32,
    ) -> Result<Cpu> {
        ensure!(
            bits.len() == usize::try_from(COUNT)?,
            "wrong D-STAR source bit count"
        );
        ensure!(
            bits.iter().all(|&bit| matches!(bit, 0 | 1)),
            "D-STAR source bit is not binary"
        );
        cpu.regs.write(true, 7, COUNT - 1)?;
        cpu.regs.write(true, 6, 0)?;
        cpu.regs.write(false, 21, SOURCE)?;
        cpu.regs.write(true, 4, destination)?;
        cpu.regs.write(true, 15, stack)?;
        cpu.regs.write(false, 19, A19)?;
        cpu.regs.write(false, 3, A3)?;
        cpu.regs.write(false, 20, a20)?;
        cpu.regs.write(true, 5, b5)?;
        cpu.regs.write(true, 18, B18)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.regs.write(false, 6, 0xdead_beef)?;
        cpu.regs.ilc = 0xdead_beef;
        for (index, &bit) in bits.iter().enumerate() {
            let offset = u32::try_from(index)?;
            cpu.memory.store(SOURCE + offset, 1, u64::from(bit))?;
        }
        for offset in 0..64_u32 {
            cpu.memory.store(destination + offset, 1, 0xaa)?;
        }
        cpu.memory.store(stack + 8, 1, 0xaa)?;
        cpu.memory.store(A19 + A3, 1, 0xaa)?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn cpu() -> Result<Cpu> {
        let bits = pattern_bits()?;
        configure_with(
            Cpu::start(
                &image()?,
                &Trace {
                    target: ENTRY,
                    ..Trace::default()
                },
            )?,
            &bits,
            A20,
            B5,
            STACK,
            DESTINATION,
        )
    }

    fn get(regs: &[u32; 32], index: usize) -> Result<u32> {
        regs.get(index).copied().context("short expected register")
    }

    fn set(regs: &mut [u32; 32], index: usize, value: u32) -> Result<()> {
        *regs.get_mut(index).context("short expected register")? = value;
        Ok(())
    }

    fn read_byte(memory: &[u8], address: u32) -> Result<u8> {
        let offset = usize::try_from(
            address
                .checked_sub(RAM_START)
                .context("expected memory underflow")?,
        )?;
        memory.get(offset).copied().context("short expected memory")
    }

    fn write_byte(
        memory: &mut [u8],
        changes: &mut Vec<(u32, u8)>,
        address: u32,
        value: u8,
    ) -> Result<()> {
        let offset = usize::try_from(
            address
                .checked_sub(RAM_START)
                .context("expected memory underflow")?,
        )?;
        *memory.get_mut(offset).context("short expected memory")? = value;
        changes.push((address, value));
        Ok(())
    }

    struct Packed {
        a: [u32; 32],
        b: [u32; 32],
        memory: Vec<u8>,
        changes: Vec<(u32, u8)>,
    }

    // Independent scalar model of the loop's bit order and store order.
    // Each iteration shifts one source bit into the byte at B4. Every
    // eight bits B0 advances B4 and A4 and stores A20 in the next byte.
    fn expected(cpu: &Cpu, bits: &[u8]) -> Result<Packed> {
        let mut a = [0_u32; 32];
        let mut b = [0_u32; 32];
        for index in 0..32_u32 {
            let slot = usize::try_from(index)?;
            set(&mut a, slot, cpu.regs.read(false, index)?)?;
            set(&mut b, slot, cpu.regs.read(true, index)?)?;
        }
        let mut memory = cpu.memory.bytes.clone();
        let mut changes = Vec::new();
        let a21 = get(&a, 21)?;
        set(&mut a, 6, a21)?;
        let a20 = get(&a, 20)?;
        let b15 = get(&b, 15)?;
        let stack = b15.checked_add(8).context("expected stack overflow")?;
        let fill = u8::try_from(a20 & 0xff)?;
        write_byte(&mut memory, &mut changes, stack, fill)?;
        let b5 = get(&b, 5)?;
        let a19 = get(&a, 19)?;
        let a3 = get(&a, 3)?;
        let setup = a19.checked_add(a3).context("expected setup overflow")?;
        write_byte(&mut memory, &mut changes, setup, u8::try_from(b5 & 0xff)?)?;
        let b4 = get(&b, 4)?;
        let first = if stack == b4 {
            fill
        } else {
            read_byte(&memory, b4)?
        };
        let mut byte = first;
        let mut values = Vec::with_capacity(usize::try_from(COUNT)?);
        for (index, &bit) in bits.iter().enumerate() {
            let offset = u32::try_from(index)?;
            let position = offset % 8;
            byte |= bit << position;
            values.push(byte);
            let address = b4
                .checked_add(offset / 8)
                .context("expected destination overflow")?;
            write_byte(&mut memory, &mut changes, address, byte)?;
            if position == 7 {
                let next = address
                    .checked_add(1)
                    .context("expected destination overflow")?;
                write_byte(&mut memory, &mut changes, next, fill)?;
                byte = fill;
            }
        }
        let last = values
            .get(usize::try_from(COUNT - 1)?)
            .copied()
            .context("short expected values")?;
        let previous = values
            .get(usize::try_from(COUNT - 2)?)
            .copied()
            .context("short expected values")?;
        let completed = COUNT / 8;
        let remainder = COUNT % 8;
        set(&mut a, 3, remainder)?;
        set(
            &mut a,
            4,
            b4.checked_add(completed)
                .context("expected destination overflow")?,
        )?;
        set(&mut a, 5, u32::from(last))?;
        set(
            &mut a,
            6,
            a21.checked_add(COUNT).context("expected source overflow")?,
        )?;
        set(&mut b, 0, u32::from(remainder == 0))?;
        set(
            &mut b,
            4,
            b4.checked_add(completed)
                .context("expected destination overflow")?,
        )?;
        set(&mut b, 5, u32::from(previous))?;
        set(&mut b, 6, a20)?;
        Ok(Packed {
            a,
            b,
            memory,
            changes,
        })
    }

    const fn spmask_units(op: u32) -> u32 {
        (op & 1)
            | (((op >> 7) & 1) << 1)
            | (((op >> 8) & 1) << 2)
            | (((op >> 9) & 1) << 3)
            | (((op >> 14) & 1) << 4)
            | (((op >> 15) & 1) << 5)
    }

    fn mv_unit(op: u32) -> Result<u32> {
        ensure!(
            op & 0x26 == 6 && op & 0x18 != 0x18,
            "not a compact MV at {op:#06x}"
        );
        let kind = (op >> 3) & 3;
        let side = op & 1;
        let unit = match (kind, side) {
            (0, 0) => 1,
            (0, 1) => 2,
            (1, 0) => 4,
            (1, 1) => 8,
            (2, 0) => 16,
            (2, 1) => 32,
            _ => bail!("unsupported compact MV unit at {op:#06x}"),
        };
        Ok(unit)
    }

    #[test]
    fn dstar_pack_loop_matches_independent_model() -> Result<(), Box<dyn std::error::Error>> {
        let bits = pattern_bits()?;
        let mut cpu = configure_with(
            Cpu::start(
                &image()?,
                &Trace {
                    target: ENTRY,
                    ..Trace::default()
                },
            )?,
            &bits,
            A20,
            B5,
            STACK,
            DESTINATION,
        )?;
        let expected = expected(&cpu, &bits)?;
        cpu.dstar_pack_loop()?;
        assert_eq!(cpu.pc, END, "wrong D-STAR pack return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, 1 + CYCLES, "wrong D-STAR pack cycles");
        assert_eq!(
            cpu.progress.packets,
            1 + CYCLES,
            "wrong D-STAR pack packet count"
        );
        for (index, &value) in expected.a.iter().enumerate() {
            let reg = u32::try_from(index)?;
            assert_eq!(cpu.regs.read(false, reg)?, value, "wrong reference A{reg}");
        }
        for (index, &value) in expected.b.iter().enumerate() {
            let reg = u32::try_from(index)?;
            assert_eq!(cpu.regs.read(true, reg)?, value, "wrong reference B{reg}");
        }
        assert_eq!(
            cpu.memory.bytes, expected.memory,
            "D-STAR pack memory differs from independent model"
        );
        assert_eq!(
            cpu.memory.changes, expected.changes,
            "D-STAR pack store order differs from independent model"
        );
        Ok(())
    }

    #[test]
    fn dstar_pack_loop_packs_dstar_headers() -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = Vec::new();
        for (source, suffix) in [("N0CALL", "D75"), ("W1AW", "D75"), ("K1ABC", "D75")] {
            let call = DirectCall::new(source, suffix)?;
            let header = call.header_bytes()?;
            let bits = header_bits(&header)?;
            let mut cpu = configure_with(
                Cpu::start(
                    &image()?,
                    &Trace {
                        target: ENTRY,
                        ..Trace::default()
                    },
                )?,
                &bits,
                0,
                B5,
                DESTINATION - 8,
                DESTINATION,
            )?;
            cpu.dstar_pack_loop()?;
            for (index, &byte) in header.iter().enumerate() {
                let offset = u32::try_from(index)?;
                assert_eq!(
                    cpu.memory.load(DESTINATION + offset, 1)?,
                    u64::from(byte),
                    "wrong D-STAR header byte {index} for {source} {suffix}"
                );
            }
            assert_eq!(
                cpu.memory
                    .load(DESTINATION + u32::try_from(HEADER_BYTES)?, 1)?,
                0,
                "wrong D-STAR header tail byte for {source} {suffix}"
            );
            for offset in DESTINATION_SPAN..64_u32 {
                assert_eq!(
                    cpu.memory.load(DESTINATION + offset, 1)?,
                    0xaa,
                    "wrote past D-STAR header at offset {offset} for {source} {suffix}"
                );
            }
            headers.push(header);
        }
        if headers.first() == headers.get(1) || headers.get(1) == headers.get(2) {
            return Err("distinct callsigns produced the same D-STAR header".into());
        }
        Ok(())
    }

    #[test]
    fn dstar_pack_loop_rejects_changed_instructions() -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, expected) in SCHEDULE.iter().enumerate() {
            let mut cpu = cpu()?;
            let width = if expected.short { 2 } else { 4 };
            let current = cpu.memory.load(expected.pc, width)?;
            cpu.memory.store(expected.pc, width, current ^ 2)?;
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_pack_loop().is_err(),
                "accepted changed D-STAR pack op {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed D-STAR pack op {mutation} wrote memory"
            );
        }
        for (mutation, expected) in SCHEDULE.iter().enumerate() {
            let mut cpu = cpu()?;
            if expected.short {
                let header = (expected.pc & !0x1f) | 0x1c;
                let half = (expected.pc & 0x1f) >> 1;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ (1_u64 << half))?;
            } else {
                let current = cpu.memory.load(expected.pc, 4)?;
                cpu.memory.store(expected.pc, 4, current ^ 1)?;
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_pack_loop().is_err(),
                "accepted changed D-STAR pack p-bit {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "changed D-STAR pack p-bit {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_pack_loop_rejects_changed_headers() -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = Vec::new();
        for expected in SCHEDULE {
            let header = (expected.pc & !0x1f) | 0x1c;
            if !headers.contains(&header) {
                headers.push(header);
            }
        }
        for header in headers {
            for bit in [0x8_0000_u32, 0x1_0000]
                .into_iter()
                .chain((21..29_u32).map(|shift| 1_u32 << shift))
            {
                let mut cpu = cpu()?;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ u64::from(bit))?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_pack_loop().is_err(),
                    "accepted changed D-STAR pack header {header:#010x} bit {bit:#x}"
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR pack header {header:#010x} bit {bit:#x} wrote memory"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_pack_loop_checks_mask_units() -> Result<(), Box<dyn std::error::Error>> {
        if MASKED.len() != 6 {
            return Err("unexpected D-STAR pack mask list".into());
        }
        for pair in MASKED.as_chunks::<2>().0 {
            let [(marker_address, marker_bits), (masked_address, masked_bits)] = *pair;
            if !spmask(marker_bits) {
                return Err(format!(
                    "D-STAR pack mask marker {marker_address:#010x} is not SPMASK"
                )
                .into());
            }
            let units = spmask_units(marker_bits);
            let unit = mv_unit(masked_bits)?;
            if units & unit == 0 {
                return Err(format!(
                    "D-STAR pack SPMASK {marker_address:#010x} does not mask unit {unit:#x} at {masked_address:#010x}"
                )
                .into());
            }
            let marker_index = SCHEDULE
                .iter()
                .position(|expected| expected.pc == marker_address)
                .context("missing D-STAR mask marker in schedule")?;
            let marker = SCHEDULE
                .get(marker_index)
                .context("missing D-STAR mask marker entry")?;
            let previous_parallel = marker_index
                .checked_sub(1)
                .and_then(|index| SCHEDULE.get(index))
                .is_some_and(|expected| expected.parallel);
            if previous_parallel {
                return Err(format!(
                    "D-STAR pack SPMASK {marker_address:#010x} is not first in its packet"
                )
                .into());
            }
            if !marker.parallel {
                return Err(
                    format!("D-STAR pack SPMASK {marker_address:#010x} is not parallel").into(),
                );
            }
            let next = SCHEDULE
                .get(marker_index + 1)
                .context("missing D-STAR masked instruction")?;
            if next.pc != masked_address || next.bits != masked_bits {
                return Err(format!(
                    "D-STAR pack mask list does not pair {marker_address:#010x} with {masked_address:#010x}"
                )
                .into());
            }
        }
        if spmask_units(0x2c67) != 1 {
            return Err("0x2c67 is not SPMASK L1".into());
        }
        if spmask_units(0x2e66) != 8 {
            return Err("0x2e66 is not SPMASK S2".into());
        }
        Ok(())
    }

    #[test]
    fn dstar_pack_loop_rejects_changed_mask_fields() -> Result<(), Box<dyn std::error::Error>> {
        for pair in MASKED.as_chunks::<2>().0 {
            let [(marker_address, _), (masked_address, _)] = *pair;
            for bit in [0_u32, 7, 8, 9, 14, 15] {
                let mut cpu = cpu()?;
                let current = cpu.memory.load(marker_address, 2)?;
                cpu.memory
                    .store(marker_address, 2, current ^ (1_u64 << bit))?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_pack_loop().is_err(),
                    "accepted changed D-STAR SPMASK {marker_address:#010x} bit {bit}"
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR SPMASK {marker_address:#010x} bit {bit} wrote memory"
                );
            }
            for bit in [0_u32, 3, 4] {
                let mut cpu = cpu()?;
                let current = cpu.memory.load(masked_address, 2)?;
                cpu.memory
                    .store(masked_address, 2, current ^ (1_u64 << bit))?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_pack_loop().is_err(),
                    "accepted changed D-STAR masked op {masked_address:#010x} bit {bit}"
                );
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed D-STAR masked op {masked_address:#010x} bit {bit} wrote memory"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_pack_loop_rejects_bad_operands() -> Result<(), Box<dyn std::error::Error>> {
        for mutation in 0..16 {
            let mut cpu = cpu()?;
            match mutation {
                0 => cpu.regs.write(true, 7, COUNT - 2)?,
                1 => cpu.regs.write(true, 7, COUNT)?,
                2 => cpu.regs.write(true, 6, 1)?,
                3 => cpu.regs.write(false, 21, RAM_END - COUNT + 1)?,
                4 => cpu.regs.write(true, 4, RAM_END - 41)?,
                5 => cpu.regs.write(true, 15, RAM_END - 8)?,
                6 => cpu.regs.write(false, 19, RAM_END - A3)?,
                7 => cpu.regs.write(false, 21, u32::MAX)?,
                8 => cpu.progress.packets = ISSUE_LIMIT - CYCLES,
                9 => cpu.progress.packets = ISSUE_LIMIT,
                10 => cpu.pc = ENTRY + 2,
                11 => cpu.regs.write(false, 19, u32::MAX - A3 + 1)?,
                12 => cpu.regs.write(true, 15, u32::MAX - 7)?,
                13 => cpu.regs.write(false, 21, RAM_START - 1)?,
                14 => cpu.regs.write(true, 4, RAM_START - 1)?,
                _ => cpu.regs.write(false, 21, u32::MAX - COUNT + 2)?,
            }
            cpu.memory.changes.clear();
            assert!(
                cpu.dstar_pack_loop().is_err(),
                "accepted bad D-STAR pack operand {mutation}"
            );
            assert!(
                cpu.memory.changes.is_empty(),
                "bad D-STAR pack operand {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_pack_loop_accepts_exact_boundaries_and_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        for (source, destination, stack, a19) in [
            (RAM_START, RAM_START, RAM_START, RAM_START),
            (RAM_END - COUNT, RAM_END - 42, RAM_END - 9, RAM_END - A3 - 1),
        ] {
            let mut cpu = cpu()?;
            cpu.regs.write(false, 21, source)?;
            cpu.regs.write(true, 4, destination)?;
            cpu.regs.write(true, 15, stack)?;
            cpu.regs.write(false, 19, a19)?;
            cpu.progress.packets = ISSUE_LIMIT - (1 + CYCLES);
            cpu.memory.changes.clear();
            cpu.dstar_pack_loop()?;
            assert_eq!(
                cpu.progress.packets, ISSUE_LIMIT,
                "exact D-STAR pack budget did not finish"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_pack_loop_matches_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let bits = pattern_bits()?;
        let mut cpu = configure_with(
            Cpu::start(
                &data,
                &Trace {
                    target: ENTRY,
                    ..Trace::default()
                },
            )?,
            &bits,
            A20,
            B5,
            STACK,
            DESTINATION,
        )?;
        let expected = expected(&cpu, &bits)?;
        cpu.dstar_pack_loop()?;
        assert_eq!(cpu.pc, END, "actual D-STAR pack return PC");
        assert_eq!(cpu.regs.ilc, 0, "actual D-STAR pack ILC");
        assert_eq!(cpu.clock, 1 + CYCLES, "actual D-STAR pack cycles");
        assert_eq!(
            cpu.memory.changes, expected.changes,
            "actual D-STAR pack store order"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_pack_loop_packs_actual_sections_header() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let call = DirectCall::new("N0CALL", "D75")?;
        let header = call.header_bytes()?;
        let bits = header_bits(&header)?;
        let mut cpu = configure_with(
            Cpu::start(
                &data,
                &Trace {
                    target: ENTRY,
                    ..Trace::default()
                },
            )?,
            &bits,
            0,
            B5,
            DESTINATION - 8,
            DESTINATION,
        )?;
        cpu.dstar_pack_loop()?;
        for (index, &byte) in header.iter().enumerate() {
            let offset = u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(DESTINATION + offset, 1)?,
                u64::from(byte),
                "actual D-STAR header byte {index}"
            );
        }
        assert_eq!(
            cpu.memory
                .load(DESTINATION + u32::try_from(HEADER_BYTES)?, 1)?,
            0,
            "actual D-STAR header tail byte"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_pack_loop_matches_trace_header() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let call = DirectCall::new("N0CALL", "D75")?;
        let header = call.header_bytes()?;
        let bits = header_bits(&header)?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        // Registers captured at 0x1180_db60 in db60_probe3.log. The 330
        // source bits at 0x1182_ec84 are this header plus two zero tail
        // bits, and B4 = 0x1183_89e8 is the stack output.
        for (bank, index, value) in [
            (false, 3, 0x6b0),
            (false, 4, 2),
            (false, 5, 0x6b0),
            (false, 6, 0x20b0),
            (false, 19, 0x1182_e9c0),
            (false, 20, 0),
            (false, 21, 0x1182_ec84),
            (true, 4, 0x1183_89e8),
            (true, 5, 1),
            (true, 6, 0),
            (true, 7, COUNT - 1),
            (true, 15, 0x1183_89e0),
            (true, 18, 0x1182_f990),
        ] {
            cpu.regs.write(bank, index, value)?;
        }
        for (index, &bit) in bits.iter().enumerate() {
            let offset = u32::try_from(index)?;
            cpu.memory.store(0x1182_ec84 + offset, 1, u64::from(bit))?;
        }
        for offset in 0..64_u32 {
            cpu.memory.store(0x1183_89e8 + offset, 1, 0xaa)?;
        }
        cpu.memory.changes.clear();
        let expected = expected(&cpu, &bits)?;
        cpu.dstar_pack_loop()?;
        assert_eq!(
            cpu.memory.changes, expected.changes,
            "trace D-STAR pack store order"
        );
        for (index, &byte) in header.iter().enumerate() {
            let offset = u32::try_from(index)?;
            assert_eq!(
                cpu.memory.load(0x1183_89e8 + offset, 1)?,
                u64::from(byte),
                "trace D-STAR header byte {index}"
            );
        }
        assert_eq!(
            cpu.memory
                .load(0x1183_89e8 + u32::try_from(HEADER_BYTES)?, 1)?,
            0,
            "trace D-STAR header tail byte"
        );
        Ok(())
    }
}
