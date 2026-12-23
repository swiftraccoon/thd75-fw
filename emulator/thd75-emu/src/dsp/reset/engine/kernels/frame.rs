// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR frame bit-unpack loop at `0x1180_0274`.

use super::super::signed;
use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const ENTRY: u32 = 0x1180_0274;
const END: u32 = 0x1180_0290;
const STEP: u32 = 2;
const COUNT: u32 = 16;
const ILC: u32 = 14;

// The SPLOOPD ii=2 marker, its parallel setup packet, the two body
// packets through the SPKERNEL, and the final header. SPMASK L1 masks
// the one-time `A4 = B9 + A31` move; the two bit extracts, the B6 and
// B7 accumulations, the B8 shift repeat.
const SCHEDULE: &[(u32, u32, bool, bool, u32)] = &[
    (0x1180_026a, 0x0ce7, true, true, 0xe080_0020),
    (0x1180_026c, 0x0fc1_3e80, false, true, 0xe080_0020),
    (0x1180_0270, 0x041e_3dfa, false, false, 0xe080_0020),
    (0x1180_0274, 0x02a0_2f5a, false, true, 0xe080_0020),
    (0x1180_0278, 0x0223_df0a, false, false, 0xe080_0020),
    (0x1180_0280, 0x2c67, true, true, 0xe320_0303),
    (0x1180_0282, 0xa361, true, true, 0xe320_0303),
    (0x1180_0284, 0x0420_49a2, false, true, 0xe320_0303),
    (0x1180_0288, 0x0227_f078, false, true, 0xe320_0303),
    (0x1180_028c, 0xe237, true, false, 0xe320_0303),
    (0x1180_028e, 0x1c66, true, false, 0xe320_0303),
];

impl Cpu {
    // The guest XORs B17 with A7 into B8 and schedules A31 = MPYUS A9,
    // B16 in parallel with the SPLOOPD ii=2 marker at 0x1180_026a.
    // SPLOOPD adds two iterations to ILC, so ILC = 14 runs 16 pairs of
    // bits. Stage 0 extracts bit 0 into B5 and bit 1 into B4; stage 1
    // adds B5 into B6, shifts B8 right by two and adds B4 into B7.
    // SPMASK L1 runs A4 = B9 + A31 once. The loop reads no memory.
    pub(super) fn dstar_frame_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR frame loop at {:#010x}",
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
                "unexpected DSP D-STAR frame op at {address:#010x}"
            );
        }
        for &(address, _, _, _, header) in SCHEDULE {
            let header_address = (address & !0x1f) + 0x1c;
            ensure!(
                self.memory.load(header_address, 4)? == u64::from(header),
                "unexpected DSP D-STAR frame header at {header_address:#010x}"
            );
        }
        let count = self
            .regs
            .ilc
            .checked_add(2)
            .context("DSP D-STAR frame loop count overflow")?;
        ensure!(
            self.regs.ilc == ILC && count == COUNT,
            "unexpected DSP D-STAR frame loop count {}",
            self.regs.ilc
        );
        let b8 = self.regs.read(true, 8)?;
        ensure!(
            b8 == self.regs.read(true, 17)? ^ self.regs.read(false, 7)?,
            "DSP D-STAR frame setup did not XOR B17 and A7 into B8"
        );
        let expected_a31 = (self.regs.read(false, 9)? & 0xffff)
            .wrapping_mul(signed(self.regs.read(true, 16)?, 16));
        {
            let mut pending = self.loads.iter();
            if let Some(load) = pending.next() {
                ensure!(
                    pending.next().is_none()
                        && !load.bank
                        && load.reg == 31
                        && !load.pair
                        && load.value == u64::from(expected_a31)
                        && load.due <= self.clock.saturating_add(1),
                    "unexpected DSP D-STAR frame setup load"
                );
            } else {
                ensure!(
                    self.regs.read(false, 31)? == expected_a31,
                    "DSP D-STAR frame setup did not compute A31"
                );
            }
        }
        ensure!(
            self.branches.is_empty() && self.link.is_none() && self.loop_start.is_none(),
            "pending DSP operation at D-STAR frame loop"
        );
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let once = [(1, fetch(&self.memory.bytes, 0x1180_0288)?)];
        let body = [
            (0, fetch(&self.memory.bytes, 0x1180_0274)?),
            (0, fetch(&self.memory.bytes, 0x1180_0278)?),
            (1, fetch(&self.memory.bytes, 0x1180_0282)?),
            (1, fetch(&self.memory.bytes, 0x1180_0284)?),
            (1, fetch(&self.memory.bytes, 0x1180_028c)?),
        ];
        let kernel = fetch(&self.memory.bytes, 0x1180_028e)?;
        self.filter_loop(STEP, COUNT, &once, &body, kernel)
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, END, ENTRY, ILC, SCHEDULE, signed};
    use crate::dsp::reset::{
        engine::{ISSUE_LIMIT, Load},
        prefix::Trace,
    };
    use anyhow::{Context as _, Result};

    const A7: u32 = 0x1234_5678;

    #[derive(Clone, Copy)]
    struct Case {
        b8: u32,
        b6: u32,
        b7: u32,
        b9: u32,
        a9: u32,
        b16: u32,
    }

    impl Case {
        const fn a31(self) -> u32 {
            (self.a9 & 0xffff).wrapping_mul(signed(self.b16, 16))
        }
    }

    const BASE: Case = Case {
        b8: 0xdead_beef,
        b6: 0x1234,
        b7: 0x5678,
        b9: 0x9abc,
        a9: 0xdef0,
        b16: 0x1234,
    };

    // Independent scalar model of the two-stage loop.
    const fn scalar(
        mut b8: u32,
        mut b6: u32,
        mut b7: u32,
        b9: u32,
        a31: u32,
    ) -> (u32, u32, u32, u32, u32, u32) {
        let mut a4 = 0;
        let mut b4 = 0;
        let mut b5 = 0;
        let mut i = 0;
        while i < COUNT {
            b5 = b8 & 1;
            b4 = (b8 >> 1) & 1;
            if i == 0 {
                a4 = b9.wrapping_add(a31);
            }
            b6 = b6.wrapping_add(b5);
            b8 >>= 2;
            b7 = b7.wrapping_add(b4);
            i += 1;
        }
        (a4, b4, b5, b6, b7, b8)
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
        cpu.regs.write(false, 4, 0xdead_beef)?;
        cpu.regs.write(false, 7, A7)?;
        cpu.regs.write(false, 9, case.a9)?;
        cpu.regs.write(false, 31, case.a31())?;
        cpu.regs.write(true, 4, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 6, case.b6)?;
        cpu.regs.write(true, 7, case.b7)?;
        cpu.regs.write(true, 8, case.b8)?;
        cpu.regs.write(true, 9, case.b9)?;
        cpu.regs.write(true, 16, case.b16)?;
        cpu.regs.write(true, 17, A7 ^ case.b8)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn snapshot(cpu: &Cpu) -> Result<[u32; 8]> {
        Ok([
            cpu.regs.read(false, 4)?,
            cpu.regs.read(false, 31)?,
            cpu.regs.read(true, 4)?,
            cpu.regs.read(true, 5)?,
            cpu.regs.read(true, 6)?,
            cpu.regs.read(true, 7)?,
            cpu.regs.read(true, 8)?,
            cpu.regs.read(true, 9)?,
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
        let a31 = case.a31();
        let (a4, b4, b5, b6, b7, b8) = scalar(case.b8, case.b6, case.b7, case.b9, a31);
        let (clock, packets, compact, wide) = if setup {
            (33, 33, 33, 51)
        } else {
            (32, 32, 32, 49)
        };
        assert_eq!(cpu.pc, END, "wrong D-STAR frame return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong D-STAR frame cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong D-STAR frame packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong D-STAR frame loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong D-STAR frame iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong D-STAR frame compact count"
        );
        assert_eq!(cpu.progress.wide, wide, "wrong D-STAR frame wide count");
        assert_eq!(cpu.regs.read(false, 4)?, a4, "wrong final A4");
        assert_eq!(cpu.regs.read(true, 4)?, b4, "wrong final B4");
        assert_eq!(cpu.regs.read(true, 5)?, b5, "wrong final B5");
        assert_eq!(cpu.regs.read(true, 6)?, b6, "wrong final B6");
        assert_eq!(cpu.regs.read(true, 7)?, b7, "wrong final B7");
        assert_eq!(cpu.regs.read(true, 8)?, b8, "wrong final B8");
        assert_eq!(cpu.regs.read(true, 9)?, case.b9, "B9 changed");
        assert_eq!(cpu.regs.read(false, 31)?, a31, "A31 changed");
        assert!(cpu.loads.is_empty(), "D-STAR frame left pending loads");
        assert!(
            cpu.branches.is_empty(),
            "D-STAR frame left pending branches"
        );
        assert!(cpu.link.is_none(), "D-STAR frame left a link");
        assert!(cpu.loop_start.is_none(), "D-STAR frame left a loop start");
        Ok(())
    }

    #[test]
    fn dstar_frame_loop_matches_scalar_on_edge_cases() -> Result<(), Box<dyn std::error::Error>> {
        for case in [
            Case {
                b8: 0x0000_0000,
                b6: 0,
                b7: 0,
                b9: 0,
                a9: 0,
                b16: 0x00fc,
            },
            Case {
                b8: 0xffff_ffff,
                b6: 0,
                b7: 0,
                b9: 0,
                a9: 1,
                b16: 0xffff,
            },
            Case {
                b8: 0xaaaa_aaaa,
                b6: 0,
                b7: 0,
                b9: 1,
                a9: 0,
                b16: 0x00fc,
            },
            Case {
                b8: 0x5555_5555,
                b6: 0xffff_ffff,
                b7: 0xffff_ffff,
                b9: 0,
                a9: 0,
                b16: 0x00fc,
            },
            Case {
                b8: 0x8000_0001,
                b6: 0xffff_fffe,
                b7: 0xffff_fffe,
                b9: 0xffff_ffff,
                a9: 1,
                b16: 0x0001,
            },
            Case {
                b8: 0x1234_5678,
                b6: 0x8000_0000,
                b7: 0x8000_0000,
                b9: 0xffff_ffff,
                a9: 1,
                b16: 0x7fff,
            },
            Case {
                b8: 0x0000_0001,
                b6: 0,
                b7: 0,
                b9: 0,
                a9: 0,
                b16: 0,
            },
            Case {
                b8: 0x0000_0002,
                b6: 0,
                b7: 0,
                b9: 0,
                a9: 0,
                b16: 0,
            },
            Case {
                b8: 0x0000_0003,
                b6: 0,
                b7: 0,
                b9: 0,
                a9: 0,
                b16: 0,
            },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.dstar_frame_loop()?;
            check(&cpu, case, false)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_loop_runs_from_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        for case in [
            Case {
                b8: 0x0000_0000,
                b6: 0,
                b7: 0,
                b9: 0,
                a9: 0,
                b16: 0x00fc,
            },
            Case {
                b8: 0xffff_ffff,
                b6: 0xffff_ffff,
                b7: 0xffff_ffff,
                b9: 0,
                a9: 1,
                b16: 0xffff,
            },
            Case {
                b8: 0xaaaa_aaaa,
                b6: 0,
                b7: 0,
                b9: 1,
                a9: 0,
                b16: 0x00fc,
            },
            Case {
                b8: 0x1234_5678,
                b6: 0x8000_0000,
                b7: 0x8000_0000,
                b9: 0xffff_ffff,
                a9: 1,
                b16: 0x7fff,
            },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.pc = 0x1180_026a;
            cpu.regs.write(false, 31, 0xdead_beef)?;
            cpu.regs.write(true, 8, 0xdead_beef)?;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_loop()
                .err()
                .with_context(|| format!("accepted changed D-STAR frame op {mutation}"))?;
            if !error.to_string().contains("D-STAR frame op") {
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
        for header in [0x1180_027c_u32, 0x1180_029c] {
            for mask in [2_u32, 0x1000_0000] {
                let mut cpu = make_cpu(BASE)?;
                let before = snapshot(&cpu)?;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ u64::from(mask))?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_frame_loop().is_err(),
                    "accepted changed D-STAR frame header {mask:#x} at {header:#010x}"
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
    fn dstar_frame_loop_rejects_bad_ilc_and_setup() -> Result<(), Box<dyn std::error::Error>> {
        for ilc in [0_u32, 13, 15, 16, 0xffff_ffff] {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            cpu.regs.ilc = ilc;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_loop()
                .err()
                .with_context(|| format!("accepted D-STAR frame ILC {ilc}"))?;
            if !error.to_string().contains("D-STAR frame loop count") {
                return Err(format!("unexpected ILC error {ilc}: {error}").into());
            }
            assert_eq!(snapshot(&cpu)?, before, "ILC {ilc} wrote state");
            assert_eq!(cpu.pc, ENTRY, "ILC {ilc} moved PC");
            assert!(cpu.memory.changes.is_empty(), "ILC {ilc} wrote memory");
        }
        for mutation in 0..10 {
            let mut cpu = make_cpu(BASE)?;
            match mutation {
                0 => cpu.regs.write(true, 17, cpu.regs.read(true, 17)? ^ 1)?,
                1 => cpu.regs.write(false, 7, cpu.regs.read(false, 7)? ^ 1)?,
                2 => cpu.regs.write(false, 31, cpu.regs.read(false, 31)? ^ 1)?,
                3 => cpu.regs.write(false, 9, cpu.regs.read(false, 9)? ^ 1)?,
                4 => cpu.regs.write(true, 16, cpu.regs.read(true, 16)? ^ 1)?,
                5 => {
                    cpu.loads
                        .push_back(pending(cpu.clock + 1, false, 31, false, BASE.a31()));
                    cpu.loads
                        .push_back(pending(cpu.clock + 1, true, 8, false, 0));
                }
                6 => cpu
                    .loads
                    .push_back(pending(cpu.clock + 1, false, 31, false, BASE.a31() ^ 1)),
                7 => cpu
                    .loads
                    .push_back(pending(cpu.clock + 2, false, 31, false, BASE.a31())),
                8 => cpu.branches.push_back((0, 0)),
                _ => cpu.link = Some(true),
            }
            let before = snapshot(&cpu)?;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_loop()
                .err()
                .with_context(|| format!("accepted bad D-STAR frame operand {mutation}"))?;
            if !error.to_string().contains("D-STAR frame") && !error.to_string().contains("pending")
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
    fn dstar_frame_loop_rejects_bad_pending_loads() -> Result<(), Box<dyn std::error::Error>> {
        for mutation in 0..3 {
            let mut cpu = make_cpu(BASE)?;
            let load = match mutation {
                0 => pending(cpu.clock + 1, true, 31, false, BASE.a31()),
                1 => pending(cpu.clock + 1, false, 30, false, BASE.a31()),
                _ => pending(cpu.clock + 1, false, 31, true, BASE.a31()),
            };
            cpu.loads.push_back(load);
            assert!(
                cpu.dstar_frame_loop().is_err(),
                "accepted bad D-STAR frame load {mutation}"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_loop_handles_pending_load_and_budget() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = make_cpu(BASE)?;
        let a31 = BASE.a31();
        cpu.regs.write(false, 31, 0xdead_beef)?;
        cpu.loads
            .push_back(pending(cpu.clock + 1, false, 31, false, a31));
        cpu.dstar_frame_loop()?;
        check(&cpu, BASE, false)?;
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 31;
        assert!(
            cpu.dstar_frame_loop().is_err(),
            "accepted exhausted D-STAR frame budget"
        );
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 32;
        cpu.dstar_frame_loop()?;
        assert_eq!(
            cpu.progress.packets, ISSUE_LIMIT,
            "wrong boundary D-STAR frame budget"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_frame_loop_matches_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        for (b4, b9, a9, b16, b8) in [
            (0x1182_f3b2_u32, 0_u32, 0_u32, 0x00fc_u32, 0_u32),
            (0x1183_23b2, 0, 0, 0x00fc, 0),
            (0x1182_f3b2, 0xffff_ffff, 1, 0xffff, 0xdead_beef),
        ] {
            let case = Case {
                b8,
                b6: 0,
                b7: 0,
                b9,
                a9,
                b16,
            };
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: 0x1180_026a,
                    ..Trace::default()
                },
            )?;
            cpu.regs.write(false, 4, 0)?;
            cpu.regs.write(false, 7, 0x79b1_4c11)?;
            cpu.regs.write(false, 9, a9)?;
            cpu.regs.write(false, 31, 0x8)?;
            cpu.regs.write(true, 4, b4)?;
            cpu.regs.write(true, 5, 0x6c1)?;
            cpu.regs.write(true, 6, 0)?;
            cpu.regs.write(true, 7, 0)?;
            cpu.regs.write(true, 8, 0xdead_beef)?;
            cpu.regs.write(true, 9, b9)?;
            cpu.regs.write(true, 16, b16)?;
            cpu.regs.write(true, 17, 0x79b1_4c11 ^ b8)?;
            cpu.regs.ilc = ILC;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        Ok(())
    }
}
