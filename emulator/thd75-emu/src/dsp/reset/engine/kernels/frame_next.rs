// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR frame setup loop at `0x1180_02c8`.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0x1180_02c8;
const END: u32 = 0x1180_02e8;
const STEP: u32 = 2;
const COUNT: u32 = 16;
const ILC: u32 = 14;

// The SPLOOPD ii=2 marker, its two setup packets, the two body
// packets through the SPKERNEL, and the final header. SPMASK D2 masks
// the one-time B6 clear; SPMASK L1 masks the one-time
// `A12 = A10 + A31` move. Both bit extracts, the B6 and B7
// accumulations, and the B8 shift repeat.
const SCHEDULE: &[(u32, u32, bool, bool, u32)] = &[
    (0x1180_02b8, 0x0083_a000, false, true, 0xe200_0000),
    (0x1180_02c0, 0x0493_180a, false, true, 0xe480_0c30),
    (0x1180_02c4, 0x0441_0dfa, false, false, 0xe480_0c30),
    (0x1180_02c8, 0xac66, true, true, 0xe480_0c30),
    (0x1180_02ca, 0x1b77, true, true, 0xe480_0c30),
    (0x1180_02cc, 0x02a0_2f5a, false, true, 0xe480_0c30),
    (0x1180_02d0, 0x0223_df0a, false, false, 0xe480_0c30),
    (0x1180_02d4, 0x2c67, true, true, 0xe480_0c30),
    (0x1180_02d6, 0xa361, true, true, 0xe480_0c30),
    (0x1180_02d8, 0x0420_49a2, false, true, 0xe480_0c30),
    (0x1180_02e0, 0x062b_e078, false, true, 0xe0c0_0030),
    (0x1180_02e4, 0xe237, true, false, 0xe0c0_0030),
    (0x1180_02e6, 0x1c66, true, false, 0xe0c0_0030),
];

impl Cpu {
    // The guest masks B4 into B9 and XORs B16 into B8 in the setup
    // packets. SPLOOPD adds two iterations to ILC, so ILC = 14 runs
    // 16 iterations. The masked B6 clear and A12 move run once; both
    // stage-0 extracts, the stage-1 accumulations and shift repeat.
    pub(super) fn dstar_frame_next_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR frame next loop at {:#010x}",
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
                "unexpected DSP D-STAR frame next op at {address:#010x}"
            );
        }
        for &(address, _, _, _, header) in SCHEDULE {
            let header_address = (address & !0x1f) + 0x1c;
            ensure!(
                self.memory.load(header_address, 4)? == u64::from(header),
                "unexpected DSP D-STAR frame next header at {header_address:#010x}"
            );
        }
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP D-STAR frame next loop count overflow")?;
        ensure!(
            self.regs.ilc == ILC && count == COUNT,
            "unexpected DSP D-STAR frame next loop count {}",
            self.regs.ilc
        );
        ensure!(
            self.regs.read(true, 9)? == self.regs.read(true, 4)? & 0xff,
            "DSP D-STAR frame next setup did not mask B4 into B9"
        );
        ensure!(
            self.loads.is_empty()
                && self.branches.is_empty()
                && self.link.is_none()
                && self.loop_start.is_none(),
            "pending DSP operation at D-STAR frame next loop"
        );
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let once = [
            (0, fetch(&self.memory.bytes, 0x1180_02ca)?),
            (1, fetch(&self.memory.bytes, 0x1180_02e0)?),
        ];
        let body = [
            (0, fetch(&self.memory.bytes, 0x1180_02cc)?),
            (0, fetch(&self.memory.bytes, 0x1180_02d0)?),
            (1, fetch(&self.memory.bytes, 0x1180_02d6)?),
            (1, fetch(&self.memory.bytes, 0x1180_02d8)?),
            (1, fetch(&self.memory.bytes, 0x1180_02e4)?),
        ];
        let kernel = fetch(&self.memory.bytes, 0x1180_02e6)?;
        self.filter_loop(STEP, COUNT, &once, &body, kernel)
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, END, ENTRY, ILC, SCHEDULE};
    use crate::dsp::reset::{
        engine::{ISSUE_LIMIT, Load},
        prefix::Trace,
    };
    use anyhow::{Context as _, Result};

    #[derive(Clone, Copy)]
    struct Case {
        b4: u32,
        b7: u32,
        b8: u32,
        b16: u32,
        a10: u32,
        a31: u32,
    }

    const BASE: Case = Case {
        b4: 0x9abc_def0,
        b7: 0x1234_5678,
        b8: 0xdead_beef,
        b16: 0x0f0f_0f0f,
        a10: 0x1182_e9c0,
        a31: 0x0000_06c8,
    };

    // Independent scalar model of the masked two-stage loop.
    const fn scalar(case: Case) -> (u32, u32, u32, u32, u32, u32, u32) {
        let b9 = case.b4 & 0xff;
        let mut b8 = case.b8 ^ case.b16;
        let mut b6 = 0_u32;
        let mut b7 = case.b7;
        let a12 = case.a10.wrapping_add(case.a31);
        let mut b4 = 0_u32;
        let mut b5 = 0_u32;
        let mut i = 0;
        while i < COUNT {
            b5 = b8 & 1;
            b4 = (b8 >> 1) & 1;
            b6 = b6.wrapping_add(b5);
            b8 >>= 2;
            b7 = b7.wrapping_add(b4);
            i += 1;
        }
        (a12, b4, b5, b6, b7, b8, b9)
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
        cpu.regs.write(false, 10, case.a10)?;
        cpu.regs.write(false, 12, 0xdead_beef)?;
        cpu.regs.write(false, 31, case.a31)?;
        cpu.regs.write(true, 4, case.b4)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 6, 0xdead_beef)?;
        cpu.regs.write(true, 7, case.b7)?;
        cpu.regs.write(true, 8, case.b8 ^ case.b16)?;
        cpu.regs.write(true, 9, case.b4 & 0xff)?;
        cpu.regs.write(true, 16, case.b16)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn snapshot(cpu: &Cpu) -> Result<[u32; 10]> {
        Ok([
            cpu.regs.read(false, 10)?,
            cpu.regs.read(false, 12)?,
            cpu.regs.read(false, 31)?,
            cpu.regs.read(true, 4)?,
            cpu.regs.read(true, 5)?,
            cpu.regs.read(true, 6)?,
            cpu.regs.read(true, 7)?,
            cpu.regs.read(true, 8)?,
            cpu.regs.read(true, 9)?,
            cpu.regs.read(true, 16)?,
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
        let (a12, b4, b5, b6, b7, b8, b9) = scalar(case);
        let (clock, packets, compact, wide) = if setup {
            (33, 33, 33, 52)
        } else {
            (32, 32, 33, 49)
        };
        assert_eq!(cpu.pc, END, "wrong D-STAR frame next return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong D-STAR frame next cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong D-STAR frame next packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong D-STAR frame next loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong D-STAR frame next iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong D-STAR frame next compact count"
        );
        assert_eq!(
            cpu.progress.wide, wide,
            "wrong D-STAR frame next wide count"
        );
        assert_eq!(cpu.regs.read(false, 10)?, case.a10, "A10 changed");
        assert_eq!(cpu.regs.read(false, 12)?, a12, "wrong final A12");
        assert_eq!(cpu.regs.read(false, 31)?, case.a31, "A31 changed");
        assert_eq!(cpu.regs.read(true, 4)?, b4, "wrong final B4");
        assert_eq!(cpu.regs.read(true, 5)?, b5, "wrong final B5");
        assert_eq!(cpu.regs.read(true, 6)?, b6, "wrong final B6");
        assert_eq!(cpu.regs.read(true, 7)?, b7, "wrong final B7");
        assert_eq!(cpu.regs.read(true, 8)?, b8, "wrong final B8");
        assert_eq!(cpu.regs.read(true, 9)?, b9, "wrong final B9");
        assert_eq!(cpu.regs.read(true, 16)?, case.b16, "B16 changed");
        assert!(cpu.loads.is_empty(), "D-STAR frame next left pending loads");
        assert!(
            cpu.branches.is_empty(),
            "D-STAR frame next left pending branches"
        );
        assert!(cpu.link.is_none(), "D-STAR frame next left a link");
        assert!(
            cpu.loop_start.is_none(),
            "D-STAR frame next left a loop start"
        );
        Ok(())
    }

    #[test]
    fn dstar_frame_next_loop_accumulates_each_extracted_bit_pair()
    -> Result<(), Box<dyn std::error::Error>> {
        for (b8, b16) in [
            (0x8000_0001_u32, 0_u32),
            (0xaaaa_aaaa, 0),
            (0x5555_5555, 0),
            (0x4000_0002, 0),
            (0x1234_5678, 0),
            (0xdead_beef, 0x0f0f_0f0f),
        ] {
            let case = Case {
                b4: 0,
                b7: 0x1234_5678,
                b8,
                b16,
                a10: 0x1182_e9c0,
                a31: 0x0000_06c8,
            };
            let mut cpu = make_cpu(case)?;
            cpu.dstar_frame_next_loop()?;
            let initial = b8 ^ b16;
            let even = (initial & 0x5555_5555).count_ones();
            let odd = (initial & 0xaaaa_aaaa).count_ones();
            assert_eq!(
                cpu.regs.read(true, 6)?,
                even,
                "wrong B6 even-bit population for {initial:#010x}"
            );
            assert_eq!(
                cpu.regs.read(true, 7)?,
                case.b7.wrapping_add(odd),
                "wrong B7 odd-bit population for {initial:#010x}"
            );
            assert_eq!(
                cpu.regs.read(true, 5)?,
                (initial >> 30) & 1,
                "wrong final B5 for {initial:#010x}"
            );
            assert_eq!(
                cpu.regs.read(true, 4)?,
                (initial >> 31) & 1,
                "wrong final B4 for {initial:#010x}"
            );
            assert_eq!(
                cpu.regs.read(true, 8)?,
                0,
                "wrong final B8 for {initial:#010x}"
            );
        }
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
    fn dstar_frame_next_loop_spmask_units_match_ti() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(spmask_units(0xac66), 0x20, "0xac66 is SPMASK D2");
        assert_eq!(spmask_units(0x2c67), 0x01, "0x2c67 is SPMASK L1");
        let d2 = SCHEDULE
            .iter()
            .find(|&&(address, bits, ..)| address == 0x1180_02c8 && bits == 0xac66)
            .ok_or("missing SPMASK D2 at 0x1180_02c8")?;
        assert_eq!(d2.1, 0xac66, "unexpected SPMASK D2 bits");
        let l1 = SCHEDULE
            .iter()
            .find(|&&(address, bits, ..)| address == 0x1180_02d4 && bits == 0x2c67)
            .ok_or("missing SPMASK L1 at 0x1180_02d4")?;
        assert_eq!(l1.1, 0x2c67, "unexpected SPMASK L1 bits");
        // 0x1b77 is compact MVK.D2; 0x2cc is AND.L2; 0x2d0 is EXTU.S2.
        assert_eq!(0x1b77 & 0x26, 0x26, "0x1b77 is compact MV");
        assert_eq!((0x1b77 >> 3) & 3, 2, "0x1b77 unit is D");
        assert_eq!(0x1b77 & 1, 1, "0x1b77 side is B");
        assert_eq!(0x02a0_2f5a & 0x1c, 0x18, "0x2cc is .L");
        assert_eq!(0x02a0_2f5a & 2, 2, "0x2cc side is B");
        assert_eq!(0x0223_df0a & 0x3c, 0x08, "0x2d0 is .S");
        assert_eq!(0x0223_df0a & 2, 2, "0x2d0 side is B");
        // 0x2e0 is ADD.L1; 0x2d6, 0x2d8 and 0x2e4 are not L1.
        assert_eq!(0x062b_e078 & 0x1c, 0x18, "0x2e0 is .L");
        assert_eq!(0x062b_e078 & 2, 0, "0x2e0 side is A");
        assert_eq!(0xa361 & 1, 1, "0x2d6 side is B");
        assert_eq!(0x0420_49a2 & 0x3c, 0x20, "0x2d8 is .S");
        assert_eq!(0x0420_49a2 & 2, 2, "0x2d8 side is B");
        assert_eq!(0xe237 & 0x26, 0x26, "0x2e4 is compact MV");
        assert_eq!((0xe237 >> 3) & 3, 2, "0x2e4 unit is D");
        assert_eq!(0xe237 & 1, 1, "0x2e4 side is B");
        Ok(())
    }

    #[test]
    fn dstar_frame_next_loop_matches_scalar_on_edge_cases() -> Result<(), Box<dyn std::error::Error>>
    {
        for case in [
            Case {
                b4: 0,
                b7: 0,
                b8: 0,
                b16: 0,
                a10: 0,
                a31: 0,
            },
            Case {
                b4: 0xffff_ffff,
                b7: 0xffff_ffff,
                b8: 0xffff_ffff,
                b16: 0xffff_ffff,
                a10: 0xffff_ffff,
                a31: 1,
            },
            Case {
                b4: 0x1234_5678,
                b7: 0x8000_0000,
                b8: 0xaaaa_aaaa,
                b16: 0x5555_5555,
                a10: 0x1182_e9c0,
                a31: 0x0000_06c8,
            },
            Case {
                b4: 0x0000_0081,
                b7: 0x0000_0001,
                b8: 0x0000_0001,
                b16: 0x0000_0000,
                a10: 0x8000_0000,
                a31: 0x8000_0000,
            },
            Case {
                b4: 0x0000_007f,
                b7: 0x0000_0002,
                b8: 0x0000_0002,
                b16: 0x0000_0000,
                a10: 0x0000_0001,
                a31: 0xffff_ffff,
            },
            Case {
                b4: 0x0000_0003,
                b7: 0x0000_0003,
                b8: 0x0000_0003,
                b16: 0x0000_0000,
                a10: 0x7fff_ffff,
                a31: 0x0000_0001,
            },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.dstar_frame_next_loop()?;
            check(&cpu, case, false)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_next_loop_runs_from_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        for case in [
            Case {
                b4: 0,
                b7: 0,
                b8: 0,
                b16: 0,
                a10: 0,
                a31: 0,
            },
            Case {
                b4: 0xffff_ffff,
                b7: 0xffff_ffff,
                b8: 0xffff_ffff,
                b16: 0xffff_ffff,
                a10: 0xffff_ffff,
                a31: 1,
            },
            Case {
                b4: 0x1234_5678,
                b7: 0x8000_0000,
                b8: 0xaaaa_aaaa,
                b16: 0x5555_5555,
                a10: 0x1182_e9c0,
                a31: 0x0000_06c8,
            },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.pc = 0x1180_02b8;
            cpu.regs.write(true, 8, case.b8)?;
            cpu.regs.write(true, 9, 0xdead_beef)?;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_next_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_next_loop()
                .err()
                .with_context(|| format!("accepted changed D-STAR frame next op {mutation}"))?;
            if !error.to_string().contains("D-STAR frame next op") {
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
        for header in [0x1180_02bc_u32, 0x1180_02dc, 0x1180_02fc] {
            for mask in [2_u32, 0x1000_0000] {
                let mut cpu = make_cpu(BASE)?;
                let before = snapshot(&cpu)?;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ u64::from(mask))?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_frame_next_loop().is_err(),
                    "accepted changed D-STAR frame next header {mask:#x} at {header:#010x}"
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
    fn dstar_frame_next_loop_rejects_bad_ilc_and_setup() -> Result<(), Box<dyn std::error::Error>> {
        for ilc in [0_u32, 13, 15, 16, 0xffff_ffff] {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            cpu.regs.ilc = ilc;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_next_loop()
                .err()
                .with_context(|| format!("accepted D-STAR frame next ILC {ilc}"))?;
            if !error.to_string().contains("D-STAR frame next loop count") {
                return Err(format!("unexpected ILC error {ilc}: {error}").into());
            }
            assert_eq!(snapshot(&cpu)?, before, "ILC {ilc} wrote state");
            assert_eq!(cpu.pc, ENTRY, "ILC {ilc} moved PC");
            assert!(cpu.memory.changes.is_empty(), "ILC {ilc} wrote memory");
        }
        for mutation in 0..6 {
            let mut cpu = make_cpu(BASE)?;
            match mutation {
                0 => cpu.regs.write(true, 9, cpu.regs.read(true, 9)? ^ 1)?,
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
            let error = cpu
                .dstar_frame_next_loop()
                .err()
                .with_context(|| format!("accepted bad D-STAR frame next operand {mutation}"))?;
            if !error.to_string().contains("D-STAR frame next")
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
    fn dstar_frame_next_loop_rejects_pending_load_and_handles_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = make_cpu(BASE)?;
        cpu.loads
            .push_back(pending(cpu.clock + 1, false, 31, false, 0));
        assert!(
            cpu.dstar_frame_next_loop().is_err(),
            "accepted pending load at D-STAR frame next loop"
        );
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 31;
        assert!(
            cpu.dstar_frame_next_loop().is_err(),
            "accepted exhausted D-STAR frame next budget"
        );
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 32;
        cpu.dstar_frame_next_loop()?;
        assert_eq!(
            cpu.progress.packets, ISSUE_LIMIT,
            "wrong boundary D-STAR frame next budget"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_frame_next_loop_matches_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        for case in [
            Case {
                b4: 0,
                b7: 0,
                b8: 0x6458_fc86,
                b16: 0x6458_fc86,
                a10: 0x1182_e9c0,
                a31: 0x0000_06c8,
            },
            Case {
                b4: 0x1234_5678,
                b7: 0x8000_0000,
                b8: 0xaaaa_aaaa,
                b16: 0x5555_5555,
                a10: 0x1183_19c0,
                a31: 0x0000_06c8,
            },
            BASE,
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: 0x1180_02b8,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 10, case.a10)?;
            cpu.regs.write(false, 12, 0xdead_beef)?;
            cpu.regs.write(false, 31, case.a31)?;
            cpu.regs.write(true, 4, case.b4)?;
            cpu.regs.write(true, 5, 0xdead_beef)?;
            cpu.regs.write(true, 6, 0xdead_beef)?;
            cpu.regs.write(true, 7, case.b7)?;
            cpu.regs.write(true, 8, case.b8)?;
            cpu.regs.write(true, 9, 0xdead_beef)?;
            cpu.regs.write(true, 16, case.b16)?;
            cpu.regs.ilc = ILC;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        Ok(())
    }
}
