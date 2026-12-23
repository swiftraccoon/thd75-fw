// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR frame continue loop at `0x1180_0476`.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const MARKER: u32 = 0x1180_046e;
const ENTRY: u32 = 0x1180_0476;
const END: u32 = 0x1180_04ac;
const STEP: u32 = 2;
const COUNT: u32 = 8;
const ILC: u32 = 6;

// The SPLOOPD ii=2 marker, its parallel setup packet, the three
// SPMASK packets, the two body packets through the SPKERNEL, and the
// final header. SPMASK D2,L2 (`0xace6`) masks the B5 and B6 setup;
// SPMASK L1 (`0x2c67`) masks the first A4 copy; SPMASK D1,L1
// (`0x6c67`) masks the A6 and A5 setup. The bit extracts, shift and
// accumulations repeat.
const SCHEDULE: &[(u32, u32, bool, bool, u32)] = &[
    (MARKER, 0x0ce7, true, true, 0xed00_3880),
    (0x1180_0470, 0x0244_8dfa, false, true, 0xed00_3880),
    (0x1180_0474, 0xdaef, true, false, 0xed00_3880),
    (0x1180_0476, 0xace6, true, true, 0xed00_3880),
    (0x1180_0478, 0x06a7, true, true, 0xed00_3880),
    (0x1180_047a, 0x1b77, true, true, 0xed00_3880),
    (0x1180_0480, 0x0393_df0a, false, false, 0xe6c0_0f3c),
    (0x1180_0484, 0x2c67, true, true, 0xe6c0_0f3c),
    (0x1180_0486, 0x9246, true, true, 0xe6c0_0f3c),
    (0x1180_0488, 0xe361, true, true, 0xe6c0_0f3c),
    (0x1180_048a, 0x8643, true, true, 0xe6c0_0f3c),
    (0x1180_048c, 0x0390_29f2, false, false, 0xe6c0_0f3c),
    (0x1180_0490, 0x6c67, true, true, 0xe6c0_0f3c),
    (0x1180_0492, 0x0726, true, true, 0xe6c0_0f3c),
    (0x1180_0494, 0x1af6, true, true, 0xe6c0_0f3c),
    (0x1180_0496, 0xe2d1, true, true, 0xe6c0_0f3c),
    (0x1180_0498, 0x0193_bf08, false, false, 0xe6c0_0f3c),
    (0x1180_04a0, 0x62d0, true, true, 0xe0a0_0013),
    (0x1180_04a2, 0x9256, true, true, 0xe0a0_0013),
    (0x1180_04a4, 0x0193_9f08, false, false, 0xe0a0_0013),
    (0x1180_04a8, 0x1c66, true, true, 0xe0a0_0013),
    (0x1180_04aa, 0x6360, true, false, 0xe0a0_0013),
];

impl Cpu {
    // The guest sets B5 = 6 and B4 = 0xAAAA_AAAA before the marker.
    // The setup packet XORs B17 into B4 and loads ILC from B5.
    // SPLOOPD ii=2 adds two iterations to ILC, so ILC = 6 runs eight
    // nibbles. The masked setup clears B5, B6, A5 and A6 and copies B4
    // into A4 once. The loop shifts B4 right four bits per iteration
    // and accumulates the four bit positions of each nibble into B5,
    // B6, A5 and A6. The loop reads no memory.
    pub(super) fn dstar_frame_continue_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR frame continue loop at {:#010x}",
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
                "unexpected DSP D-STAR frame continue op at {address:#010x}"
            );
        }
        for &(address, _, _, _, header) in SCHEDULE {
            let header_address = (address & !0x1f) + 0x1c;
            ensure!(
                self.memory.load(header_address, 4)? == u64::from(header),
                "unexpected DSP D-STAR frame continue header at {header_address:#010x}"
            );
        }
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP D-STAR frame continue loop count overflow")?;
        ensure!(
            self.regs.ilc == ILC && count == COUNT,
            "unexpected DSP D-STAR frame continue loop count {}",
            self.regs.ilc
        );
        ensure!(
            self.regs.read(true, 5)? == ILC,
            "DSP D-STAR frame continue setup did not load ILC from B5"
        );
        ensure!(
            self.regs.read(true, 4)? == 0xaaaa_aaaa ^ self.regs.read(true, 17)?,
            "DSP D-STAR frame continue setup did not XOR B17 into B4"
        );
        ensure!(
            self.loads.is_empty()
                && self.branches.is_empty()
                && self.link.is_none()
                && self.loop_start.is_none(),
            "pending DSP operation at D-STAR frame continue loop"
        );
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let once = [
            (0, fetch(&self.memory.bytes, 0x1180_0478)?),
            (0, fetch(&self.memory.bytes, 0x1180_047a)?),
            (1, fetch(&self.memory.bytes, 0x1180_0486)?),
            (2, fetch(&self.memory.bytes, 0x1180_0492)?),
            (2, fetch(&self.memory.bytes, 0x1180_0494)?),
        ];
        let body = [
            (0, fetch(&self.memory.bytes, 0x1180_0480)?),
            (1, fetch(&self.memory.bytes, 0x1180_0488)?),
            (1, fetch(&self.memory.bytes, 0x1180_048a)?),
            (1, fetch(&self.memory.bytes, 0x1180_048c)?),
            (2, fetch(&self.memory.bytes, 0x1180_0496)?),
            (2, fetch(&self.memory.bytes, 0x1180_0498)?),
            (3, fetch(&self.memory.bytes, 0x1180_04a0)?),
            (3, fetch(&self.memory.bytes, 0x1180_04a2)?),
            (3, fetch(&self.memory.bytes, 0x1180_04a4)?),
            (4, fetch(&self.memory.bytes, 0x1180_04aa)?),
        ];
        let end = body
            .last()
            .map(|&(_, op)| op)
            .context("empty DSP D-STAR frame continue body")?;
        self.filter_loop(STEP, COUNT, &once, &body, end)
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, END, ENTRY, ILC, MARKER, SCHEDULE};
    use crate::dsp::reset::{
        engine::{ISSUE_LIMIT, Load},
        prefix::Trace,
    };
    use anyhow::{Context as _, Result};

    const STACK: u32 = 0x1180_0000;

    #[derive(Clone, Copy)]
    struct Case {
        b4: u32,
    }

    const BASE: Case = Case { b4: 0xaaaa_aaaa };

    // Independent scalar model of the masked two-stage loop. Each of
    // the eight nibbles contributes its four bit positions to B5, B6,
    // A5 and A6. B4 and A4 shift out to zero; B7 and A3 retain the
    // last extracted bit.
    const fn scalar(case: Case) -> (u32, u32, u32, u32, u32, u32, u32, u32) {
        let mut b4 = case.b4;
        let mut b5 = 0_u32;
        let mut b6 = 0_u32;
        let mut a5 = 0_u32;
        let mut a6 = 0_u32;
        let mut i = 0;
        while i < COUNT {
            b5 = b5.wrapping_add(b4 & 1);
            b6 = b6.wrapping_add((b4 >> 1) & 1);
            a5 = a5.wrapping_add((b4 >> 2) & 1);
            a6 = a6.wrapping_add((b4 >> 3) & 1);
            b4 >>= 4;
            i += 1;
        }
        let b7 = (case.b4 >> 28) & 1;
        let a3 = (case.b4 >> 31) & 1;
        (b4, b5, b6, b7, a3, 0, a5, a6)
    }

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

    fn make_cpu(case: Case) -> Result<Cpu> {
        let image = vec![0; 0x4_0000];
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: ENTRY,
                ..Trace::default()
            },
        )?;
        install(&mut cpu)?;
        cpu.regs.write(true, 4, case.b4)?;
        cpu.regs.write(true, 5, ILC)?;
        cpu.regs.write(true, 6, 0xdead_beef)?;
        cpu.regs.write(true, 7, 0xdead_beef)?;
        cpu.regs.write(true, 15, STACK)?;
        cpu.regs.write(true, 17, 0xaaaa_aaaa ^ case.b4)?;
        cpu.regs.write(false, 3, 0xdead_beef)?;
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.regs.write(false, 5, 0xdead_beef)?;
        cpu.regs.write(false, 6, 0xdead_beef)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn snapshot(cpu: &Cpu) -> Result<[u32; 8]> {
        Ok([
            cpu.regs.read(true, 4)?,
            cpu.regs.read(true, 5)?,
            cpu.regs.read(true, 6)?,
            cpu.regs.read(true, 7)?,
            cpu.regs.read(false, 3)?,
            cpu.regs.read(false, 4)?,
            cpu.regs.read(false, 5)?,
            cpu.regs.read(false, 6)?,
        ])
    }

    fn pending(due: u32, bank: bool, reg: u32, pair: bool, value: u32) -> Load {
        Load {
            due,
            bank,
            reg,
            pair,
            value: u64::from(value),
        }
    }

    fn check(cpu: &Cpu, case: Case, setup: bool) -> Result<()> {
        let (b4, b5, b6, b7, a3, a4, a5, a6) = scalar(case);
        let (clock, packets, compact, wide) = if setup {
            (20, 20, 55, 33)
        } else {
            (19, 19, 53, 32)
        };
        assert_eq!(cpu.pc, END, "wrong D-STAR frame continue return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong D-STAR frame continue cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong D-STAR frame continue packet count"
        );
        assert_eq!(
            cpu.progress.loops, 1,
            "wrong D-STAR frame continue loop count"
        );
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong D-STAR frame continue iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong D-STAR frame continue compact count"
        );
        assert_eq!(
            cpu.progress.wide, wide,
            "wrong D-STAR frame continue wide count"
        );
        assert_eq!(cpu.regs.read(true, 4)?, b4, "wrong final B4");
        assert_eq!(cpu.regs.read(true, 5)?, b5, "wrong final B5");
        assert_eq!(cpu.regs.read(true, 6)?, b6, "wrong final B6");
        assert_eq!(cpu.regs.read(true, 7)?, b7, "wrong final B7");
        assert_eq!(cpu.regs.read(false, 3)?, a3, "wrong final A3");
        assert_eq!(cpu.regs.read(false, 4)?, a4, "wrong final A4");
        assert_eq!(cpu.regs.read(false, 5)?, a5, "wrong final A5");
        assert_eq!(cpu.regs.read(false, 6)?, a6, "wrong final A6");
        assert!(
            cpu.loads.is_empty(),
            "D-STAR frame continue left pending loads"
        );
        assert!(
            cpu.branches.is_empty(),
            "D-STAR frame continue left pending branches"
        );
        assert!(cpu.link.is_none(), "D-STAR frame continue left a link");
        assert!(
            cpu.loop_start.is_none(),
            "D-STAR frame continue left a loop start"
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

    #[test]
    fn dstar_frame_continue_loop_spmask_units_match_ti() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(spmask_units(0xace6), 0x22, "0xace6 is SPMASK D2,L2");
        assert_eq!(spmask_units(0x2c67), 0x01, "0x2c67 is SPMASK L1");
        assert_eq!(spmask_units(0x6c67), 0x11, "0x6c67 is SPMASK D1,L1");
        let d2 = SCHEDULE
            .iter()
            .find(|&&(address, bits, ..)| address == 0x1180_0476 && bits == 0xace6)
            .ok_or("missing SPMASK D2,L2 at 0x1180_0476")?;
        assert_eq!(d2.1, 0xace6, "unexpected SPMASK D2,L2 bits");
        let l1 = SCHEDULE
            .iter()
            .find(|&&(address, bits, ..)| address == 0x1180_0484 && bits == 0x2c67)
            .ok_or("missing SPMASK L1 at 0x1180_0484")?;
        assert_eq!(l1.1, 0x2c67, "unexpected SPMASK L1 bits");
        assert!(
            SCHEDULE
                .iter()
                .any(|&(address, bits, ..)| address == 0x1180_0490 && bits == 0x6c67),
            "missing SPMASK D1,L1 at 0x1180_0490"
        );
        // 0x06a7 is MVK.L2; 0x1b77 is MVK.D2; 0x9246 is MV.L1.
        assert_eq!(0x06a7 & 0x47e, 0x426, "0x06a7 is compact MVK.L");
        assert_eq!(0x06a7 & 1, 1, "0x06a7 side is B");
        assert_eq!(0x1b77 & 0x1c66, 0x1866, "0x1b77 is compact LSDx1");
        assert_eq!((0x1b77 >> 3) & 3, 2, "0x1b77 unit is D");
        assert_eq!(0x1b77 & 1, 1, "0x1b77 side is B");
        assert_eq!(0x9246 & 0x26, 0x06, "0x9246 is compact MV");
        assert_eq!((0x9246 >> 3) & 3, 0, "0x9246 unit is L");
        assert_eq!(0x9246 & 1, 0, "0x9246 side is A");
        // 0x0726 is MVK.L1; 0x1af6 is MVK.D1.
        assert_eq!(0x0726 & 0x47e, 0x426, "0x0726 is compact MVK.L");
        assert_eq!(0x0726 & 1, 0, "0x0726 side is A");
        assert_eq!(0x1af6 & 0x1c66, 0x1866, "0x1af6 is compact LSDx1");
        assert_eq!((0x1af6 >> 3) & 3, 2, "0x1af6 unit is D");
        assert_eq!(0x1af6 & 1, 0, "0x1af6 side is A");
        // 0x0393df0a is EXTU.S2; 0xe361 and 0xe2d1 are ADD.L2.
        assert_eq!(0x0393_df0a & 0x3c, 0x08, "0x0393df0a is .S");
        assert_eq!(0x0393_df0a & 2, 2, "0x0393df0a side is B");
        assert_eq!(0x0393_df0a & 0xfc, 0x08, "0x0393df0a is EXT/EXTU");
        assert_eq!(0xe361 & 0x40e, 0, "0xe361 is L3");
        assert_eq!(0xe361 & 1, 1, "0xe361 side is B");
        assert_eq!(0xe2d1 & 0x40e, 0, "0xe2d1 is L3");
        assert_eq!(0xe2d1 & 1, 1, "0xe2d1 side is B");
        // 0x8643 is SHRU.S2 with a four-bit shift.
        assert_eq!(0x8643 & 0x40e, 0x402, "0x8643 is Ssh5");
        assert_eq!(0x8643 & 1, 1, "0x8643 side is B");
        assert_eq!(0x8643 & 0x60, 0x40, "0x8643 is Ssh5 not S2sh");
        assert_eq!((0x8643 >> 13) & 7, 4, "0x8643 shift low bits");
        assert_eq!((0x8643 >> 11) & 3, 0, "0x8643 shift high bits");
        assert_eq!((0x8643 >> 5) & 3, 2, "0x8643 is SHRU");
        // 0x039029f2 is AND B4,1,B7.
        assert_eq!(0x0390_29f2 & 0xffc, 0x9f0, "0x039029f2 is AND with k");
        assert_eq!(0x0390_29f2 & 2, 2, "0x039029f2 side is B");
        // 0x0193bf08 and 0x01939f08 are EXTU.S2 on A4.
        assert_eq!(0x0193_bf08 & 0x3c, 0x08, "0x0193bf08 is .S");
        assert_eq!(0x0193_bf08 & 2, 0, "0x0193bf08 side is A");
        assert_eq!(0x0193_bf08 & 0xfc, 0x08, "0x0193bf08 is EXT/EXTU");
        assert_eq!(0x0193_9f08 & 0x3c, 0x08, "0x01939f08 is .S");
        assert_eq!(0x0193_9f08 & 2, 0, "0x01939f08 side is A");
        assert_eq!(0x0193_9f08 & 0xfc, 0x08, "0x01939f08 is EXT/EXTU");
        // 0x62d0 and 0x6360 are ADD.L1; 0x9256 is MV.L1.
        assert_eq!(0x62d0 & 0x40e, 0, "0x62d0 is L3");
        assert_eq!(0x62d0 & 1, 0, "0x62d0 side is A");
        assert_eq!(0x6360 & 0x40e, 0, "0x6360 is L3");
        assert_eq!(0x6360 & 1, 0, "0x6360 side is A");
        assert_eq!(0x9256 & 0x26, 0x06, "0x9256 is compact MV");
        assert_eq!((0x9256 >> 3) & 3, 2, "0x9256 unit is D");
        assert_eq!(0x9256 & 1, 0, "0x9256 side is A");
        Ok(())
    }

    #[test]
    fn dstar_frame_continue_loop_matches_scalar_on_edge_cases()
    -> Result<(), Box<dyn std::error::Error>> {
        for case in [
            Case { b4: 0 },
            Case { b4: 0xffff_ffff },
            Case { b4: 0xaaaa_aaaa },
            Case { b4: 0x5555_5555 },
            Case { b4: 0x1234_5678 },
            Case { b4: 0x8000_0001 },
            Case { b4: 0x0000_000f },
            Case { b4: 0x0000_00f0 },
            Case { b4: 0xf000_0000 },
            Case { b4: 0xdead_beef },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.dstar_frame_continue_loop()?;
            check(&cpu, case, false)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_continue_loop_runs_from_setup_packet() -> Result<(), Box<dyn std::error::Error>>
    {
        for case in [
            Case { b4: 0 },
            Case { b4: 0xffff_ffff },
            Case { b4: 0x1234_5678 },
            Case { b4: 0x8000_0001 },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.regs.write(true, 4, 0xaaaa_aaaa)?;
            cpu.regs.write(true, 17, 0xaaaa_aaaa ^ case.b4)?;
            cpu.pc = MARKER;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_continue_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_continue_loop()
                .err()
                .with_context(|| format!("accepted changed D-STAR frame continue op {mutation}"))?;
            if !error.to_string().contains("D-STAR frame continue op") {
                return Err(format!("unexpected error at {address:#010x}: {error}").into());
            }
            assert_eq!(snapshot(&cpu)?, before, "changed op {mutation} wrote state");
            assert_eq!(cpu.pc, ENTRY, "changed op {mutation} moved PC");
            assert_eq!(cpu.regs.ilc, ILC, "changed op {mutation} cleared ILC");
            assert_eq!(cpu.progress.loops, 0, "changed op {mutation} counted loop");
            assert!(
                cpu.memory.changes.is_empty(),
                "changed op {mutation} wrote memory"
            );
        }
        for header in [0x1180_047c_u32, 0x1180_049c, 0x1180_04bc] {
            for mask in [2_u32, 0x1000_0000] {
                let mut cpu = make_cpu(BASE)?;
                let before = snapshot(&cpu)?;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ u64::from(mask))?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_frame_continue_loop().is_err(),
                    "accepted changed D-STAR frame continue header {mask:#x} at {header:#010x}"
                );
                assert_eq!(
                    snapshot(&cpu)?,
                    before,
                    "changed header {mask:#x} wrote state"
                );
                assert_eq!(cpu.pc, ENTRY, "changed header {mask:#x} moved PC");
                assert_eq!(cpu.regs.ilc, ILC, "changed header {mask:#x} cleared ILC");
                assert!(
                    cpu.memory.changes.is_empty(),
                    "changed header {mask:#x} wrote memory"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_continue_loop_rejects_bad_ilc_and_setup()
    -> Result<(), Box<dyn std::error::Error>> {
        for ilc in [0_u32, 5, 7, 8, 0xffff_ffff] {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            cpu.regs.ilc = ilc;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_continue_loop()
                .err()
                .with_context(|| format!("accepted D-STAR frame continue ILC {ilc}"))?;
            if !error
                .to_string()
                .contains("D-STAR frame continue loop count")
            {
                return Err(format!("unexpected ILC error {ilc}: {error}").into());
            }
            assert_eq!(snapshot(&cpu)?, before, "ILC {ilc} wrote state");
            assert_eq!(cpu.pc, ENTRY, "ILC {ilc} moved PC");
            assert!(cpu.memory.changes.is_empty(), "ILC {ilc} wrote memory");
        }
        for mutation in 0..6 {
            let mut cpu = make_cpu(BASE)?;
            match mutation {
                0 => cpu.regs.write(true, 5, ILC + 1)?,
                1 => cpu.regs.write(true, 4, cpu.regs.read(true, 4)? ^ 1)?,
                2 => cpu
                    .loads
                    .push_back(pending(cpu.clock + 1, false, 31, false, 0)),
                3 => cpu.branches.push_back((0, 0)),
                4 => cpu.link = Some(true),
                _ => cpu.loop_start = Some(ENTRY),
            }
            let before = snapshot(&cpu)?;
            cpu.memory.changes.clear();
            let error = cpu.dstar_frame_continue_loop().err().with_context(|| {
                format!("accepted bad D-STAR frame continue operand {mutation}")
            })?;
            if !error.to_string().contains("D-STAR frame continue")
                && !error.to_string().contains("pending")
            {
                return Err(format!("unexpected operand error {mutation}: {error}").into());
            }
            assert_eq!(snapshot(&cpu)?, before, "operand {mutation} wrote state");
            assert_eq!(cpu.pc, ENTRY, "operand {mutation} moved PC");
            assert!(
                cpu.memory.changes.is_empty(),
                "operand {mutation} wrote memory"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_continue_loop_rejects_pending_load_and_handles_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = make_cpu(BASE)?;
        cpu.loads
            .push_back(pending(cpu.clock + 1, false, 31, false, 0));
        assert!(
            cpu.dstar_frame_continue_loop().is_err(),
            "accepted pending load at D-STAR frame continue loop"
        );
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 18;
        assert!(
            cpu.dstar_frame_continue_loop().is_err(),
            "accepted exhausted D-STAR frame continue budget"
        );
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 19;
        cpu.dstar_frame_continue_loop()?;
        assert_eq!(
            cpu.progress.packets, ISSUE_LIMIT,
            "wrong boundary D-STAR frame continue budget"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_frame_continue_loop_matches_actual_sections() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        for case in [
            Case { b4: 0 },
            Case { b4: 0xffff_ffff },
            Case { b4: 0x1234_5678 },
            Case { b4: 0x8000_0001 },
            BASE,
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: MARKER,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(true, 4, 0xaaaa_aaaa)?;
            cpu.regs.write(true, 5, ILC)?;
            cpu.regs.write(true, 6, 0xdead_beef)?;
            cpu.regs.write(true, 7, 0xdead_beef)?;
            cpu.regs.write(true, 15, STACK)?;
            cpu.regs.write(true, 17, 0xaaaa_aaaa ^ case.b4)?;
            cpu.regs.write(false, 3, 0xdead_beef)?;
            cpu.regs.write(false, 4, 0xdead_beef)?;
            cpu.regs.write(false, 5, 0xdead_beef)?;
            cpu.regs.write(false, 6, 0xdead_beef)?;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        Ok(())
    }
}
