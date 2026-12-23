// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR frame tail loop at `0x1180_0314`.

use super::{Cpu, fetch};
use anyhow::{Context as _, Result, ensure};

const MARKER: u32 = 0x1180_030c;
const ENTRY: u32 = 0x1180_0314;
const END: u32 = 0x1180_0326;
const STEP: u32 = 1;
const ILC: u32 = 4;
const COUNT: u32 = 8;
const RAM_START: u32 = 0x1180_0000;
const RAM_END: u32 = 0x1184_0000;

// The SPLOOPD ii=1 marker, its parallel setup packet, the two body
// packets through the SPKERNEL, and the final header. SPMASK S2 masks
// the one-time `B5 = B4 & 0xff` extract; the bit extract, shift and
// accumulation repeat.
const SCHEDULE: &[(u32, u32, bool, bool, u32)] = &[
    (MARKER, 0x0003_a000, false, true, 0xe480_0c00),
    (0x1180_0310, 0x0297_edf8, false, false, 0xe480_0c00),
    (0x1180_0314, 0x2e66, true, true, 0xe480_0c00),
    (0x1180_0316, 0xba63, true, true, 0xe480_0c00),
    (0x1180_0318, 0x0194_29f0, false, true, 0xe480_0c00),
    (0x1180_0320, 0x26c2, true, false, 0xe060_000a),
    (0x1180_0322, 0x1c66, true, true, 0xe060_000a),
    (0x1180_0324, 0x6240, true, false, 0xe060_000a),
];

impl Cpu {
    // The guest loads a byte from A3, masks it in A5, and XORs A31 into
    // A5 in the marker packet. SPLOOPD ii=1 adds four iterations to ILC,
    // so ILC = 4 runs eight bits. SPMASK S2 runs the B4 byte extract
    // once; the loop shifts A5 right, extracts each bit into A3, and
    // accumulates it into A4. The loop reads no memory.
    pub(super) fn dstar_frame_tail_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == ENTRY,
            "unexpected DSP D-STAR frame tail loop at {:#010x}",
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
                "unexpected DSP D-STAR frame tail op at {address:#010x}"
            );
        }
        for &(address, _, _, _, header) in SCHEDULE {
            let header_address = (address & !0x1f) + 0x1c;
            ensure!(
                self.memory.load(header_address, 4)? == u64::from(header),
                "unexpected DSP D-STAR frame tail header at {header_address:#010x}"
            );
        }
        let count = self
            .regs
            .ilc
            .checked_add(4)
            .context("DSP D-STAR frame tail loop count overflow")?;
        ensure!(
            self.regs.ilc == ILC && count == COUNT,
            "unexpected DSP D-STAR frame tail loop count {}",
            self.regs.ilc
        );
        let pointer = self.regs.read(false, 3)?;
        ensure!(
            pointer.is_multiple_of(4) && (RAM_START..RAM_END).contains(&pointer),
            "unexpected DSP D-STAR frame tail pointer {pointer:#010x}"
        );
        let loaded = u32::try_from(self.memory.load(pointer, 4)? & 0xff)?;
        ensure!(
            self.regs.read(false, 5)? == self.regs.read(false, 31)? ^ loaded,
            "DSP D-STAR frame tail setup did not XOR A31 and the loaded byte into A5"
        );
        ensure!(
            self.regs.read(false, 4)? == 0,
            "unexpected DSP D-STAR frame tail accumulator {:#010x}",
            self.regs.read(false, 4)?
        );
        ensure!(
            self.loads.is_empty()
                && self.branches.is_empty()
                && self.link.is_none()
                && self.loop_start.is_none(),
            "pending DSP operation at D-STAR frame tail loop"
        );
        self.progress.loops += 1;
        self.progress.iterations += COUNT;
        let once = [(0, fetch(&self.memory.bytes, 0x1180_0316)?)];
        let body = [
            (0, fetch(&self.memory.bytes, 0x1180_0318)?),
            (0, fetch(&self.memory.bytes, 0x1180_0320)?),
            (1, fetch(&self.memory.bytes, 0x1180_0324)?),
        ];
        let end = body
            .last()
            .map(|&(_, op)| op)
            .context("empty DSP D-STAR frame tail body")?;
        self.filter_loop(STEP, COUNT, &once, &body, end)
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT, Cpu, END, ENTRY, ILC, MARKER, SCHEDULE};
    use crate::dsp::reset::{
        engine::{ISSUE_LIMIT, Load},
        packet::spmask,
        prefix::Trace,
    };
    use anyhow::{Context as _, Result};

    const POINTER: u32 = 0x1182_0000;

    #[derive(Clone, Copy)]
    struct Case {
        loaded: u32,
        a31: u32,
        b4: u32,
    }

    impl Case {
        const fn a5(self) -> u32 {
            self.a31 ^ (self.loaded & 0xff)
        }
    }

    const BASE: Case = Case {
        loaded: 0x1234_5678,
        a31: 0x17,
        b4: 0x9abc_def0,
    };

    // Independent scalar model of the masked two-stage loop. The A4
    // accumulation lags the bit extract by one iteration, so the last
    // extracted bit is added after the loop.
    const fn scalar(a5: u32, b4: u32) -> (u32, u32, u32, u32) {
        let b5 = b4 & 0xff;
        let mut a3 = 0_u32;
        let mut a4 = 0_u32;
        let mut a5 = a5;
        let mut i = 0_u32;
        while i < COUNT {
            let next = a5 & 1;
            a5 >>= 1;
            if i > 0 {
                a4 = a4.wrapping_add(a3);
            }
            a3 = next;
            i += 1;
        }
        a4 = a4.wrapping_add(a3);
        (a3, a4, a5, b5)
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
        cpu.memory.store(POINTER, 4, u64::from(case.loaded))?;
        cpu.regs.write(false, 3, POINTER)?;
        cpu.regs.write(false, 4, 0)?;
        cpu.regs.write(false, 5, case.a5())?;
        cpu.regs.write(false, 10, 0x1182_e9c0)?;
        cpu.regs.write(false, 12, 0x1182_f088)?;
        cpu.regs.write(false, 16, 0x8bc)?;
        cpu.regs.write(false, 21, 0xffc4_ffd1)?;
        cpu.regs.write(false, 31, case.a31)?;
        cpu.regs.write(true, 4, case.b4)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 12, 0)?;
        cpu.regs.write(true, 13, 0x1182_d548)?;
        cpu.regs.write(true, 31, 4)?;
        cpu.regs.ilc = ILC;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn snapshot(cpu: &Cpu) -> Result<[u32; 8]> {
        Ok([
            cpu.regs.read(false, 3)?,
            cpu.regs.read(false, 4)?,
            cpu.regs.read(false, 5)?,
            cpu.regs.read(false, 10)?,
            cpu.regs.read(false, 31)?,
            cpu.regs.read(true, 4)?,
            cpu.regs.read(true, 5)?,
            cpu.regs.read(true, 31)?,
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
        let (a3, a4, a5, b5) = scalar(case.a5(), case.b4);
        let (clock, packets, compact, wide) = if setup {
            (10, 10, 17, 10)
        } else {
            (9, 9, 17, 8)
        };
        assert_eq!(cpu.pc, END, "wrong D-STAR frame tail return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong D-STAR frame tail cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong D-STAR frame tail packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong D-STAR frame tail loop count");
        assert_eq!(
            cpu.progress.iterations, COUNT,
            "wrong D-STAR frame tail iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong D-STAR frame tail compact count"
        );
        assert_eq!(
            cpu.progress.wide, wide,
            "wrong D-STAR frame tail wide count"
        );
        assert_eq!(cpu.regs.read(false, 3)?, a3, "wrong final A3");
        assert_eq!(cpu.regs.read(false, 4)?, a4, "wrong final A4");
        assert_eq!(cpu.regs.read(false, 5)?, a5, "wrong final A5");
        assert_eq!(cpu.regs.read(true, 5)?, b5, "wrong final B5");
        assert_eq!(cpu.regs.read(false, 10)?, 0x1182_e9c0, "A10 changed");
        assert_eq!(cpu.regs.read(false, 12)?, 0x1182_f088, "A12 changed");
        assert_eq!(cpu.regs.read(false, 16)?, 0x8bc, "A16 changed");
        assert_eq!(cpu.regs.read(false, 21)?, 0xffc4_ffd1, "A21 changed");
        assert_eq!(cpu.regs.read(false, 31)?, case.a31, "A31 changed");
        assert_eq!(cpu.regs.read(true, 4)?, case.b4, "B4 changed");
        assert_eq!(cpu.regs.read(true, 12)?, 0, "B12 changed");
        assert_eq!(cpu.regs.read(true, 13)?, 0x1182_d548, "B13 changed");
        assert_eq!(cpu.regs.read(true, 31)?, 4, "B31 changed");
        assert!(cpu.loads.is_empty(), "D-STAR frame tail left pending loads");
        assert!(
            cpu.branches.is_empty(),
            "D-STAR frame tail left pending branches"
        );
        assert!(cpu.link.is_none(), "D-STAR frame tail left a link");
        assert!(
            cpu.loop_start.is_none(),
            "D-STAR frame tail left a loop start"
        );
        Ok(())
    }

    #[test]
    fn dstar_frame_tail_loop_matches_scalar_on_edge_cases() -> Result<(), Box<dyn std::error::Error>>
    {
        for case in [
            Case {
                loaded: 0,
                a31: 0,
                b4: 0,
            },
            Case {
                loaded: 0xffff_ffff,
                a31: 0xffff_ffff,
                b4: 0xffff_ffff,
            },
            Case {
                loaded: 0x0000_0080,
                a31: 0,
                b4: 0x1234_5678,
            },
            Case {
                loaded: 0x0000_0001,
                a31: 0,
                b4: 0,
            },
            Case {
                loaded: 0x0000_0055,
                a31: 0,
                b4: 0xffff_ffff,
            },
            Case {
                loaded: 0x0000_00aa,
                a31: 0,
                b4: 0,
            },
            Case {
                loaded: 0x0000_00ff,
                a31: 0,
                b4: 0x0000_0100,
            },
            Case {
                loaded: 0,
                a31: 0x1234,
                b4: 0x0000_0001,
            },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.dstar_frame_tail_loop()?;
            check(&cpu, case, false)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_tail_loop_runs_from_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        for case in [
            Case {
                loaded: 0,
                a31: 0,
                b4: 0,
            },
            Case {
                loaded: 0xffff_ffff,
                a31: 0xffff_ffff,
                b4: 0xffff_ffff,
            },
            Case {
                loaded: 0x0000_0080,
                a31: 0,
                b4: 0x1234_5678,
            },
            Case {
                loaded: 0x0000_00ff,
                a31: 0,
                b4: 0x0000_0100,
            },
            BASE,
        ] {
            let mut cpu = make_cpu(case)?;
            cpu.pc = MARKER;
            cpu.regs.write(false, 5, case.loaded & 0xff)?;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_tail_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (mutation, &(address, _, short, _, _)) in SCHEDULE.iter().enumerate() {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            let width = if short { 2 } else { 4 };
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ 2)?;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_tail_loop()
                .err()
                .with_context(|| format!("accepted changed D-STAR frame tail op {mutation}"))?;
            if !error.to_string().contains("D-STAR frame tail op") {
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
        for header in [0x1180_031c_u32, 0x1180_033c] {
            for mask in [2_u32, 0x1000_0000] {
                let mut cpu = make_cpu(BASE)?;
                let before = snapshot(&cpu)?;
                let current = cpu.memory.load(header, 4)?;
                cpu.memory.store(header, 4, current ^ u64::from(mask))?;
                cpu.memory.changes.clear();
                assert!(
                    cpu.dstar_frame_tail_loop().is_err(),
                    "accepted changed D-STAR frame tail header {mask:#x} at {header:#010x}"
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
    fn dstar_frame_tail_loop_rejects_bad_ilc_and_setup() -> Result<(), Box<dyn std::error::Error>> {
        for ilc in [0_u32, 3, 5, 8, 0xffff_ffff] {
            let mut cpu = make_cpu(BASE)?;
            let before = snapshot(&cpu)?;
            cpu.regs.ilc = ilc;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_tail_loop()
                .err()
                .with_context(|| format!("accepted D-STAR frame tail ILC {ilc}"))?;
            if !error.to_string().contains("D-STAR frame tail loop count") {
                return Err(format!("unexpected ILC error {ilc}: {error}").into());
            }
            assert_eq!(snapshot(&cpu)?, before, "ILC {ilc} wrote state");
            assert_eq!(cpu.pc, ENTRY, "ILC {ilc} moved PC");
            assert!(cpu.memory.changes.is_empty(), "ILC {ilc} wrote memory");
        }
        for mutation in 0..8 {
            let mut cpu = make_cpu(BASE)?;
            match mutation {
                0 => cpu.regs.write(false, 5, cpu.regs.read(false, 5)? ^ 1)?,
                1 => cpu.regs.write(false, 31, cpu.regs.read(false, 31)? ^ 1)?,
                2 => cpu.regs.write(false, 4, 1)?,
                3 => cpu.regs.write(false, 3, POINTER + 1)?,
                4 => cpu.regs.write(false, 3, 0x1184_0000)?,
                5 => cpu
                    .loads
                    .push_back(pending(cpu.clock + 1, false, 31, false, 0)),
                6 => cpu.branches.push_back((0, 0)),
                _ => cpu.loop_start = Some(ENTRY),
            }
            let before = snapshot(&cpu)?;
            cpu.memory.changes.clear();
            let error = cpu
                .dstar_frame_tail_loop()
                .err()
                .with_context(|| format!("accepted bad D-STAR frame tail operand {mutation}"))?;
            if !error.to_string().contains("D-STAR frame tail")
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
    fn dstar_frame_tail_loop_rejects_pending_load_and_handles_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = make_cpu(BASE)?;
        cpu.loads
            .push_back(pending(cpu.clock + 1, false, 31, false, 0));
        assert!(
            cpu.dstar_frame_tail_loop().is_err(),
            "accepted pending load at D-STAR frame tail loop"
        );
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 8;
        assert!(
            cpu.dstar_frame_tail_loop().is_err(),
            "accepted exhausted D-STAR frame tail budget"
        );
        let mut cpu = make_cpu(BASE)?;
        cpu.progress.packets = ISSUE_LIMIT - 9;
        cpu.dstar_frame_tail_loop()?;
        assert_eq!(
            cpu.progress.packets, ISSUE_LIMIT,
            "wrong boundary D-STAR frame tail budget"
        );
        Ok(())
    }

    #[test]
    fn dstar_frame_tail_loop_checks_mask_units() -> Result<(), Box<dyn std::error::Error>> {
        let mask = SCHEDULE
            .iter()
            .find(|&&(address, ..)| address == 0x1180_0314)
            .context("missing D-STAR frame tail mask")?;
        if mask.1 != 0x2e66 {
            return Err("wrong D-STAR frame tail mask bits".into());
        }
        if !spmask(mask.1) {
            return Err("D-STAR frame tail mask is not SPMASK".into());
        }
        if mask.1 & 0x8000 != 0
            || mask.1 & 0x4000 != 0
            || mask.1 & 0x0200 == 0
            || mask.1 & 0x0100 != 0
            || mask.1 & 0x0080 != 0
            || mask.1 & 0x0001 != 0
        {
            return Err("0x2e66 is not SPMASK S2".into());
        }
        let masked = SCHEDULE
            .iter()
            .find(|&&(address, ..)| address == 0x1180_0316)
            .context("missing D-STAR frame tail masked op")?;
        if masked.1 != 0xba63 {
            return Err("wrong D-STAR frame tail masked bits".into());
        }
        if masked.1 & 0x47e != 0x62 {
            return Err("0xba63 is not the S2 byte extract".into());
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_tail_loop_rejects_changed_marker_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        for (address, width, bit) in [
            (0x1180_030c_u32, 4_usize, 0_u32),
            (0x1180_030c, 4, 1),
            (0x1180_0310, 4, 0),
            (0x1180_0310, 4, 1),
            (0x1180_031c, 4, 2),
        ] {
            let mut cpu = make_cpu(BASE)?;
            cpu.pc = MARKER;
            cpu.regs.write(false, 5, BASE.loaded & 0xff)?;
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ (1_u64 << bit))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.issue().is_err(),
                "accepted changed D-STAR frame tail marker packet at {address:#010x} bit {bit}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_frame_tail_loop_matches_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        for case in [
            Case {
                loaded: 0,
                a31: 0,
                b4: 0,
            },
            Case {
                loaded: 0x0000_00ff,
                a31: 0x17,
                b4: 0x9abc_def0,
            },
            Case {
                loaded: 0x1234_5678,
                a31: 0x17,
                b4: 0x9abc_def0,
            },
            BASE,
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: MARKER,
                    ..Trace::default()
                },
            )?;
            cpu.memory.store(POINTER, 4, u64::from(case.loaded))?;
            cpu.regs.write(false, 3, POINTER)?;
            cpu.regs.write(false, 4, 0)?;
            cpu.regs.write(false, 5, case.loaded & 0xff)?;
            cpu.regs.write(false, 10, 0x1182_e9c0)?;
            cpu.regs.write(false, 12, 0x1182_f088)?;
            cpu.regs.write(false, 16, 0x8bc)?;
            cpu.regs.write(false, 21, 0xffc4_ffd1)?;
            cpu.regs.write(false, 31, case.a31)?;
            cpu.regs.write(true, 4, case.b4)?;
            cpu.regs.write(true, 5, 0xdead_beef)?;
            cpu.regs.write(true, 12, 0)?;
            cpu.regs.write(true, 13, 0x1182_d548)?;
            cpu.regs.write(true, 31, 4)?;
            cpu.regs.ilc = ILC;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, case, true)?;
        }
        for (address, width, bit) in [
            (0x1180_030c_u32, 4_usize, 1_u32),
            (0x1180_0310, 4, 1),
            (0x1180_0314, 2, 1),
            (0x1180_0316, 2, 1),
            (0x1180_0318, 4, 1),
            (0x1180_0320, 2, 1),
            (0x1180_0322, 2, 1),
            (0x1180_0324, 2, 1),
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: MARKER,
                    ..Trace::default()
                },
            )?;
            cpu.memory.store(POINTER, 4, u64::from(BASE.loaded))?;
            cpu.regs.write(false, 3, POINTER)?;
            cpu.regs.write(false, 4, 0)?;
            cpu.regs.write(false, 5, BASE.loaded & 0xff)?;
            cpu.regs.write(false, 31, BASE.a31)?;
            cpu.regs.write(true, 4, BASE.b4)?;
            cpu.regs.ilc = ILC;
            let current = cpu.memory.load(address, width)?;
            cpu.memory.store(address, width, current ^ (1_u64 << bit))?;
            cpu.memory.changes.clear();
            assert!(
                cpu.issue().is_err(),
                "accepted changed actual D-STAR frame tail op at {address:#010x} bit {bit}"
            );
        }
        Ok(())
    }
}
