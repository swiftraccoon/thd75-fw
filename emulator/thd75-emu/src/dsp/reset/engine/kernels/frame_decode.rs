// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! D-STAR frame decode bit-count loops at `0x1180_04f0`, `0x1180_1b4c`
//! and `0x1180_1b7a`.

use super::{Cpu, Op, fetch};
use anyhow::{Context as _, Result, bail, ensure};

const STEP: u32 = 2;
const ILC_04F0: u32 = 6;
const ILC_1B7A: u32 = 10;
const MAX_ILC: u32 = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Marker,
    Setup,
    Mask,
    Once,
    Body,
    Kernel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variant {
    Bits,
    Extended,
}

struct ScheduleOp {
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    header: u32,
    role: Role,
}

const fn op(
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    header: u32,
    role: Role,
) -> ScheduleOp {
    ScheduleOp {
        pc,
        bits,
        short,
        parallel,
        header,
        role,
    }
}

// The SPLOOPD ii=2 marker, its setup packet, the SPMASK and body
// packets through the SPKERNEL, and the final header. SPMASK D2
// (`0xac66`) masks the one-time `B7 = A3` move; the two bit extracts,
// the B6 shift, and the B7 and B8 accumulations repeat.
const SCHEDULE_04F0: &[ScheduleOp] = &[
    op(
        0x1180_04e8,
        0x0083_a000,
        false,
        true,
        0xe240_0300,
        Role::Marker,
    ),
    op(
        0x1180_04ec,
        0x037b_edfa,
        false,
        false,
        0xe240_0300,
        Role::Setup,
    ),
    op(0x1180_04f0, 0xac66, true, true, 0xe240_0300, Role::Mask),
    op(0x1180_04f2, 0xf1d7, true, true, 0xe240_0300, Role::Once),
    op(
        0x1180_04f4,
        0x0298_2f5a,
        false,
        true,
        0xe240_0300,
        Role::Body,
    ),
    op(
        0x1180_04f8,
        0x021b_df0a,
        false,
        false,
        0xe240_0300,
        Role::Body,
    ),
    op(0x1180_0500, 0x4743, true, true, 0xe8a0_0023, Role::Body),
    op(0x1180_0502, 0xa3f1, true, true, 0xe8a0_0023, Role::Body),
    op(
        0x1180_0504,
        0x0411_0842,
        false,
        false,
        0xe8a0_0023,
        Role::Body,
    ),
    op(0x1180_0508, 0x1c66, true, false, 0xe8a0_0023, Role::Kernel),
];

const SCHEDULE_1B4C: &[ScheduleOp] = &[
    op(
        0x1180_1b44,
        0x0083_a000,
        false,
        true,
        0xe900_30c0,
        Role::Marker,
    ),
    op(
        0x1180_1b48,
        0x0344_9dfa,
        false,
        false,
        0xe900_30c0,
        Role::Setup,
    ),
    op(0x1180_1b4c, 0xac66, true, true, 0xe900_30c0, Role::Mask),
    op(0x1180_1b4e, 0xf1d7, true, true, 0xe900_30c0, Role::Once),
    op(
        0x1180_1b50,
        0x0298_2f5a,
        false,
        true,
        0xe900_30c0,
        Role::Body,
    ),
    op(
        0x1180_1b54,
        0x021b_df0a,
        false,
        false,
        0xe900_30c0,
        Role::Body,
    ),
    op(0x1180_1b58, 0x4743, true, true, 0xe900_30c0, Role::Body),
    op(0x1180_1b5a, 0xa3f1, true, true, 0xe900_30c0, Role::Body),
    op(
        0x1180_1b60,
        0x0411_0842,
        false,
        false,
        0xeac0_2308,
        Role::Body,
    ),
    op(0x1180_1b64, 0x1c66, true, false, 0xeac0_2308, Role::Kernel),
];

// The 0x1180_1b7a loop shares the same bit-count body but also adds
// one-time setup operations: SPMASK D2,L1 (`0xac67`) masks `A3 += B8`
// and `B8 = 0`, and SPMASK S1 (`0x2d66`) masks `A12 = A3 & 0xff`.
// The marker packet sets `A3 = B7`, XORs A17 into B6 and clears B7.
const SCHEDULE_1B7A: &[ScheduleOp] = &[
    op(0x1180_1b70, 0x0ce7, true, true, 0xeac0_2308, Role::Marker),
    op(0x1180_1b72, 0x73c6, true, true, 0xeac0_2308, Role::Setup),
    op(
        0x1180_1b74,
        0x0344_ddfa,
        false,
        true,
        0xeac0_2308,
        Role::Setup,
    ),
    op(0x1180_1b78, 0x0393, true, false, 0xeac0_2308, Role::Setup),
    op(0x1180_1b7a, 0xac67, true, true, 0xeac0_2308, Role::Mask),
    op(
        0x1180_1b80,
        0x01a0_7078,
        false,
        true,
        0xe200_0300,
        Role::Once,
    ),
    op(
        0x1180_1b84,
        0x0400_0042,
        false,
        true,
        0xe200_0300,
        Role::Once,
    ),
    op(
        0x1180_1b88,
        0x0298_2f5a,
        false,
        true,
        0xe200_0300,
        Role::Body,
    ),
    op(
        0x1180_1b8c,
        0x021b_df0a,
        false,
        false,
        0xe200_0300,
        Role::Body,
    ),
    op(0x1180_1b90, 0x2d66, true, true, 0xe200_0300, Role::Mask),
    op(0x1180_1b92, 0x4743, true, true, 0xe200_0300, Role::Body),
    op(
        0x1180_1b94,
        0x060f_1808,
        false,
        true,
        0xe200_0300,
        Role::Once,
    ),
    op(
        0x1180_1b98,
        0x0411_0842,
        false,
        true,
        0xe200_0300,
        Role::Body,
    ),
    op(0x1180_1ba0, 0xa3f1, true, false, 0xe220_0000, Role::Body),
    op(0x1180_1ba2, 0x1c66, true, false, 0xe220_0000, Role::Kernel),
];

struct Site {
    entry: u32,
    end: u32,
    schedule: &'static [ScheduleOp],
    variant: Variant,
    exact_ilc: Option<u32>,
    max_ilc: u32,
}

const SITES: [Site; 3] = [
    Site {
        entry: 0x1180_04f0,
        end: 0x1180_050a,
        schedule: SCHEDULE_04F0,
        variant: Variant::Bits,
        exact_ilc: Some(ILC_04F0),
        max_ilc: ILC_04F0,
    },
    Site {
        entry: 0x1180_1b4c,
        end: 0x1180_1b66,
        schedule: SCHEDULE_1B4C,
        variant: Variant::Bits,
        exact_ilc: None,
        max_ilc: MAX_ILC,
    },
    Site {
        entry: 0x1180_1b7a,
        end: 0x1180_1ba4,
        schedule: SCHEDULE_1B7A,
        variant: Variant::Extended,
        exact_ilc: Some(ILC_1B7A),
        max_ilc: ILC_1B7A,
    },
];

struct ExtendedExpected {
    b6: u32,
    b4: u32,
    b5: u32,
    b7: u32,
    b8: u32,
    a3: u32,
}

struct FrameDecodePipeline {
    once: Vec<(u32, Op)>,
    body: Vec<(u32, Op)>,
    kernel: Op,
}

impl Cpu {
    fn frame_decode_setup(
        &self,
        site: &Site,
        ilc: u32,
        count: u32,
    ) -> Result<Option<ExtendedExpected>> {
        match site.variant {
            Variant::Bits => {
                match site.entry {
                    0x1180_04f0 => {
                        ensure!(
                            self.regs.read(true, 6)?
                                == self.regs.read(true, 31)? ^ self.regs.read(true, 30)?,
                            "DSP frame decode setup did not XOR B31 and B30 into B6"
                        );
                        ensure!(
                            self.regs.read(false, 3)? <= 0xff,
                            "DSP frame decode A3 was not masked to a byte"
                        );
                    }
                    0x1180_1b4c => {
                        ensure!(
                            self.regs.read(true, 6)?
                                == self.regs.read(true, 4)? ^ self.regs.read(false, 17)?,
                            "DSP frame decode setup did not XOR B4 and A17 into B6"
                        );
                    }
                    _ => bail!("unknown DSP frame decode site"),
                }
                Ok(None)
            }
            Variant::Extended => {
                ensure!(
                    self.regs.read(true, 4)? == 0,
                    "unexpected DSP frame decode B4"
                );
                ensure!(
                    self.regs.read(true, 5)? == ilc,
                    "DSP frame decode setup did not load ILC from B5"
                );
                ensure!(
                    self.regs.read(true, 6)? == 0x00ff_ffff ^ self.regs.read(false, 17)?,
                    "DSP frame decode setup did not XOR A17 into the masked B6"
                );
                ensure!(
                    self.regs.read(true, 7)? == 0,
                    "DSP frame decode setup did not clear B7"
                );
                let a3 = self.regs.read(false, 3)?;
                let initial_b8 = self.regs.read(true, 8)?;
                let mut b6 = self.regs.read(true, 6)?;
                let mut b7 = 0_u32;
                let mut b8 = 0_u32;
                let mut b4 = 0_u32;
                let mut b5 = 0_u32;
                for _ in 0..count {
                    b5 = b6 & 1;
                    b4 = (b6 >> 1) & 1;
                    b7 = b7.wrapping_add(b5);
                    b8 = b8.wrapping_add(b4);
                    b6 >>= 2;
                }
                Ok(Some(ExtendedExpected {
                    b6,
                    b4,
                    b5,
                    b7,
                    b8,
                    a3: a3.wrapping_add(initial_b8),
                }))
            }
        }
    }

    fn frame_decode_pipeline(&self, site: &Site) -> Result<FrameDecodePipeline> {
        let mut once = Vec::with_capacity(site.schedule.len());
        let mut body = Vec::with_capacity(site.schedule.len());
        let mut kernel = None;
        let mut stage = 0_u32;
        for expected in site.schedule {
            let op = fetch(&self.memory.bytes, expected.pc)?;
            match expected.role {
                Role::Marker | Role::Setup => continue,
                Role::Mask => {}
                Role::Once => once.push((stage, op)),
                Role::Body => body.push((stage, op)),
                Role::Kernel => kernel = Some(op),
            }
            if !op.parallel {
                stage += 1;
            }
        }
        let kernel = kernel.context("missing DSP frame decode kernel")?;
        Ok(FrameDecodePipeline { once, body, kernel })
    }

    // The 0x1180_04f0 setup XORs B31 and B30 into B6; the
    // 0x1180_1b4c setup XORs B4 and A17 into B6; the 0x1180_1b7a
    // marker packet sets A3 = B7, XORs A17 into B6 and clears B7.
    // SPLOOPD ii=2 adds two iterations to ILC. The 0x1180_04f0 loop
    // runs with ILC = 6 (eight pairs); 0x1180_1b4c takes ILC from B31
    // at 0x1180_1098 (observed 10, twelve pairs); 0x1180_1b7a runs
    // with ILC = 10 set by 0x1180_1b6a. The masked setup operations
    // run once; the two extracts, the B6 shift and the B7 and B8
    // accumulations repeat.
    pub(super) fn dstar_frame_decode_loop(&mut self) -> Result<()> {
        let site = SITES
            .iter()
            .find(|site| site.entry == self.pc)
            .with_context(|| format!("unexpected DSP frame decode loop at {:#010x}", self.pc))?;
        for (index, expected) in site.schedule.iter().enumerate() {
            let op = fetch(&self.memory.bytes, expected.pc)?;
            let next = site
                .schedule
                .get(index + 1)
                .map_or(site.end, |next| next.pc);
            ensure!(
                op.pc == expected.pc
                    && op.bits == expected.bits
                    && op.short == expected.short
                    && op.parallel == expected.parallel
                    && op.header == expected.header
                    && op.next == next,
                "unexpected DSP frame decode op at {:#010x}",
                expected.pc
            );
        }
        let ilc = self.regs.ilc;
        ensure!(
            ilc <= site.max_ilc && site.exact_ilc.is_none_or(|expected| ilc == expected),
            "unexpected DSP frame decode loop count {ilc}"
        );
        let count = ilc
            .checked_add(2)
            .context("DSP frame decode loop count overflow")?;
        let expected = self.frame_decode_setup(site, ilc, count)?;
        self.check_loop_entry()?;
        self.progress.loops += 1;
        self.progress.iterations += count;
        let pipeline = self.frame_decode_pipeline(site)?;
        self.filter_loop(STEP, count, &pipeline.once, &pipeline.body, pipeline.kernel)?;
        if let Some(expected) = expected {
            ensure!(
                self.regs.read(true, 6)? == expected.b6
                    && self.regs.read(true, 4)? == expected.b4
                    && self.regs.read(true, 5)? == expected.b5
                    && self.regs.read(true, 7)? == expected.b7
                    && self.regs.read(true, 8)? == expected.b8
                    && self.regs.read(false, 3)? == expected.a3
                    && self.regs.read(false, 12)? == expected.a3 & 0xff,
                "DSP frame decode bit accumulators did not match B6"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Cpu, ILC_1B7A, ILC_04F0, MAX_ILC, Role, SITES, STEP, ScheduleOp, Site, Variant};
    use crate::dsp::reset::{
        engine::{ISSUE_LIMIT, Load},
        prefix::Trace,
    };
    use anyhow::{Context as _, Result};

    #[derive(Clone, Copy)]
    struct Case {
        b6: u32,
        a3: u32,
        b8: u32,
        ilc: u32,
    }

    const BASE: Case = Case {
        b6: 0x7706,
        a3: 0x14,
        b8: 0,
        ilc: ILC_04F0,
    };

    const VOICE_CASES: [Case; 4] = [
        Case {
            b6: 0x00ff_ffff,
            a3: 0x1234_5678,
            b8: 0x9abc_def0,
            ilc: ILC_1B7A,
        },
        Case {
            b6: 0x00aa_aa55,
            a3: 0xffff_ffff,
            b8: 0xffff_ffff,
            ilc: ILC_1B7A,
        },
        Case {
            b6: 0x0080_0001,
            a3: 0x8000_0000,
            b8: 1,
            ilc: ILC_1B7A,
        },
        Case {
            b6: 0x0055_5555,
            a3: 0x0f0f_0f0f,
            b8: 0xf0f0_f0f0,
            ilc: ILC_1B7A,
        },
    ];

    // Independent scalar model of the masked two-stage bit loop.
    // The one-time move sets B7 = A3; each iteration extracts bit 0
    // into B5 and bit 1 into B4, shifts B6 right by two, and
    // accumulates B5 into B7 and B4 into B8.
    const fn scalar_bits(case: Case, count: u32) -> (u32, u32, u32, u32, u32) {
        let mut b6 = case.b6;
        let mut b7 = case.a3;
        let mut b8 = case.b8;
        let mut b5 = 0_u32;
        let mut b4 = 0_u32;
        let mut i = 0;
        while i < count {
            b5 = b6 & 1;
            b4 = (b6 >> 1) & 1;
            b6 >>= 2;
            b7 = b7.wrapping_add(b5);
            b8 = b8.wrapping_add(b4);
            i += 1;
        }
        (b6, b4, b5, b7, b8)
    }

    // The extended loop adds the initial B8 to A3, clears B8, sets A12
    // to the low byte of A3, and starts B7 at zero.
    const fn scalar_extended(case: Case, count: u32) -> (u32, u32, u32, u32, u32, u32, u32) {
        let mut b6 = case.b6;
        let mut b7 = 0_u32;
        let mut b8 = 0_u32;
        let mut b5 = 0_u32;
        let mut b4 = 0_u32;
        let mut i = 0;
        while i < count {
            b5 = b6 & 1;
            b4 = (b6 >> 1) & 1;
            b6 >>= 2;
            b7 = b7.wrapping_add(b5);
            b8 = b8.wrapping_add(b4);
            i += 1;
        }
        let a3 = case.a3.wrapping_add(case.b8);
        (b6, b4, b5, b7, b8, a3, a3 & 0xff)
    }

    fn site(entry: u32) -> Result<&'static Site> {
        SITES
            .iter()
            .find(|site| site.entry == entry)
            .context("missing DSP frame decode site")
    }

    fn install(cpu: &mut Cpu, site: &Site) -> Result<()> {
        for expected in site.schedule {
            let width = if expected.short { 2 } else { 4 };
            let value = if expected.short {
                u64::from(expected.bits)
            } else {
                u64::from(expected.bits | u32::from(expected.parallel))
            };
            cpu.memory.store(expected.pc, width, value)?;
            let header_address = (expected.pc & !0x1f) + 0x1c;
            cpu.memory
                .store(header_address, 4, u64::from(expected.header))?;
        }
        Ok(())
    }

    fn make_cpu(entry: u32, case: Case) -> Result<Cpu> {
        let site = site(entry)?;
        let image = vec![0; 0x4_0000];
        let mut cpu = Cpu::start(
            &image,
            &Trace {
                target: entry,
                ..Trace::default()
            },
        )?;
        install(&mut cpu, site)?;
        cpu.regs.write(true, 6, case.b6)?;
        cpu.regs.write(false, 3, case.a3)?;
        cpu.regs.write(true, 8, case.b8)?;
        cpu.regs.write(true, 4, 0xdead_beef)?;
        cpu.regs.write(true, 5, 0xdead_beef)?;
        cpu.regs.write(true, 7, 0xdead_beef)?;
        cpu.regs.write(true, 30, 0x6458)?;
        cpu.regs.write(true, 31, case.b6 ^ 0x6458)?;
        cpu.regs.write(true, 17, case.b6 ^ 0x00ff_ffa0)?;
        cpu.regs.write(false, 17, 0xaaaa_aaaa)?;
        cpu.regs.write(false, 4, case.b6 ^ 0xaaaa_aaaa)?;
        cpu.regs.ilc = case.ilc;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn setup_registers(cpu: &mut Cpu, entry: u32, case: Case, setup: bool) -> Result<()> {
        match entry {
            0x1180_04f0 => {
                cpu.regs.write(true, 31, case.b6 ^ 0x6458)?;
                cpu.regs.write(true, 30, 0x6458)?;
                cpu.regs.write(true, 6, case.b6)?;
                cpu.regs.write(false, 3, case.a3)?;
                cpu.regs.write(true, 8, case.b8)?;
            }
            0x1180_1b4c => {
                cpu.regs.write(true, 4, case.b6 ^ 0xaaaa_aaaa)?;
                cpu.regs.write(false, 17, 0xaaaa_aaaa)?;
                cpu.regs.write(true, 6, case.b6)?;
                cpu.regs.write(false, 3, case.a3)?;
                cpu.regs.write(true, 8, case.b8)?;
            }
            0x1180_1b7a => {
                cpu.regs.write(true, 4, 0)?;
                cpu.regs.write(true, 5, case.ilc)?;
                cpu.regs.write(false, 17, case.b6 ^ 0x00ff_ffff)?;
                cpu.regs
                    .write(true, 6, if setup { 0x00ff_ffff } else { case.b6 })?;
                cpu.regs.write(true, 7, if setup { case.a3 } else { 0 })?;
                cpu.regs.write(false, 3, case.a3)?;
                cpu.regs.write(true, 8, case.b8)?;
            }
            _ => anyhow::bail!("unknown DSP frame decode site"),
        }
        Ok(())
    }

    fn check(cpu: &Cpu, entry: u32, case: Case, setup: bool) -> Result<()> {
        let site = site(entry)?;
        let count = case.ilc + 2;
        let cycles = 2 * count;
        let (clock, packets, compact, wide) = match (site.variant, setup) {
            (Variant::Bits, false) => (cycles, cycles, 2 * count + 1, 3 * count),
            (Variant::Bits, true) => (cycles + 1, cycles + 1, 2 * count + 1, 3 * count + 2),
            (Variant::Extended, false) => (cycles, cycles, 2 * count, 3 * count + 3),
            (Variant::Extended, true) => (cycles + 1, cycles + 1, 2 * count + 3, 3 * count + 4),
        };
        assert_eq!(cpu.pc, site.end, "wrong DSP frame decode return PC");
        assert_eq!(cpu.regs.ilc, 0, "ILC not cleared");
        assert_eq!(cpu.clock, clock, "wrong DSP frame decode cycle count");
        assert_eq!(
            cpu.progress.packets, packets,
            "wrong DSP frame decode packet count"
        );
        assert_eq!(cpu.progress.loops, 1, "wrong DSP frame decode loop count");
        assert_eq!(
            cpu.progress.iterations, count,
            "wrong DSP frame decode iteration count"
        );
        assert_eq!(
            cpu.progress.compact, compact,
            "wrong DSP frame decode compact count"
        );
        assert_eq!(cpu.progress.wide, wide, "wrong DSP frame decode wide count");
        match site.variant {
            Variant::Bits => {
                let (b6, b4, b5, b7, b8) = scalar_bits(case, count);
                assert_eq!(cpu.regs.read(true, 6)?, b6, "wrong final B6");
                assert_eq!(cpu.regs.read(true, 4)?, b4, "wrong final B4");
                assert_eq!(cpu.regs.read(true, 5)?, b5, "wrong final B5");
                assert_eq!(cpu.regs.read(true, 7)?, b7, "wrong final B7");
                assert_eq!(cpu.regs.read(true, 8)?, b8, "wrong final B8");
                assert_eq!(cpu.regs.read(false, 3)?, case.a3, "wrong final A3");
            }
            Variant::Extended => {
                let (b6, b4, b5, b7, b8, a3, a12) = scalar_extended(case, count);
                assert_eq!(cpu.regs.read(true, 6)?, b6, "wrong final B6");
                assert_eq!(cpu.regs.read(true, 4)?, b4, "wrong final B4");
                assert_eq!(cpu.regs.read(true, 5)?, b5, "wrong final B5");
                assert_eq!(cpu.regs.read(true, 7)?, b7, "wrong final B7");
                assert_eq!(cpu.regs.read(true, 8)?, b8, "wrong final B8");
                assert_eq!(cpu.regs.read(false, 3)?, a3, "wrong final A3");
                assert_eq!(cpu.regs.read(false, 12)?, a12, "wrong final A12");
            }
        }
        assert!(cpu.loads.is_empty(), "DSP frame decode left pending loads");
        assert!(
            cpu.branches.is_empty(),
            "DSP frame decode left pending branches"
        );
        assert!(cpu.link.is_none(), "DSP frame decode left a link");
        assert!(
            cpu.loop_start.is_none(),
            "DSP frame decode left a loop start"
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

    fn schedule_op(site: &Site, address: u32) -> Result<&ScheduleOp> {
        site.schedule
            .iter()
            .find(|op| op.pc == address)
            .context("missing DSP frame decode schedule op")
    }

    const fn sploopd_ii(op: u32) -> u32 {
        ((((op >> 14) & 1) << 3) | ((op >> 7) & 7)) + 1
    }

    #[test]
    fn dstar_frame_decode_loop_spmask_and_units_match_ti() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(spmask_units(0xac66), 0x20, "0xac66 is SPMASK D2");
        assert_eq!(spmask_units(0xac67), 0x21, "0xac67 is SPMASK D2,L1");
        assert_eq!(spmask_units(0x2d66), 0x04, "0x2d66 is SPMASK S1");
        assert_eq!(0x0ce7 & 0x0c66, 0x0c66, "0x0ce7 has SPLOOPD fixed bits");
        assert_eq!(0x0ce7 & 1, 1, "0x0ce7 is SPLOOPD");
        assert_eq!(sploopd_ii(0x0ce7), 2, "0x0ce7 is SPLOOPD ii=2");
        // 0xf1d7 is compact MV.D2 B7 = A3.
        assert_eq!(0xf1d7 & 0x26, 0x06, "0xf1d7 is compact MV");
        assert_eq!((0xf1d7 >> 3) & 3, 2, "0xf1d7 unit is D");
        assert_eq!(0xf1d7 & 1, 1, "0xf1d7 side is B");
        // 0x02982f5a is AND.L2 B6,1,B5.
        assert_eq!(0x0298_2f5a & 0x1c, 0x18, "0x02982f5a is .L");
        assert_eq!(0x0298_2f5a & 2, 2, "0x02982f5a side is B");
        // 0x021bdf0a is EXTU.S2 B6,30,31,B4.
        assert_eq!(0x021b_df0a & 0x3c, 0x08, "0x021bdf0a is .S");
        assert_eq!(0x021b_df0a & 2, 2, "0x021bdf0a side is B");
        assert_eq!(0x021b_df0a & 0xfc, 0x08, "0x021bdf0a is EXT/EXTU");
        // 0x4743 is compact SHRU.S2 B6,2,B6.
        assert_eq!(0x4743 & 0x40e, 0x402, "0x4743 is Ssh5");
        assert_eq!(0x4743 & 1, 1, "0x4743 side is B");
        assert_eq!(0x4743 & 0x60, 0x40, "0x4743 is Ssh5 not S2sh");
        assert_eq!((0x4743 >> 13) & 7, 2, "0x4743 shift low bits");
        assert_eq!((0x4743 >> 11) & 3, 0, "0x4743 shift high bits");
        assert_eq!((0x4743 >> 5) & 3, 2, "0x4743 is SHRU");
        // 0xa3f1 is compact ADD.L2 B5,B7,B7.
        assert_eq!(0xa3f1 & 0x40e, 0, "0xa3f1 is L3");
        assert_eq!(0xa3f1 & 1, 1, "0xa3f1 side is B");
        // 0x04110842 is ADD.D2 B8,B4,B8.
        assert_eq!(0x0411_0842 & 0x7c, 0x40, "0x04110842 is .D");
        assert_eq!(0x0411_0842 & 2, 2, "0x04110842 side is B");
        // 0x01a07078 is ADD.L1X A3,B8,A3.
        assert_eq!(0x01a0_7078 & 0x1c, 0x18, "0x01a07078 is .L");
        assert_eq!(0x01a0_7078 & 2, 0, "0x01a07078 side is A");
        // 0x04000042 is MVK.D2 0,B8.
        assert_eq!(0x0400_0042 & 0x7c, 0x40, "0x04000042 is .D");
        assert_eq!(0x0400_0042 & 2, 2, "0x04000042 side is B");
        // 0x060f1808 is EXTU.S1 A3,24,24,A12.
        assert_eq!(0x060f_1808 & 0x3c, 0x08, "0x060f1808 is .S");
        assert_eq!(0x060f_1808 & 2, 0, "0x060f1808 side is A");
        assert_eq!(0x060f_1808 & 0xfc, 0x08, "0x060f1808 is EXT/EXTU");
        for site in SITES.iter().filter(|site| site.variant == Variant::Bits) {
            assert_eq!(
                schedule_op(site, site.entry + 2)?.bits,
                0xf1d7,
                "missing MV.D2 at {:#010x}",
                site.entry + 2
            );
        }
        let extended = site(0x1180_1b7a)?;
        for address in [0x1180_1b80, 0x1180_1b84, 0x1180_1b94] {
            assert_eq!(
                schedule_op(extended, address)?.role,
                Role::Once,
                "{address:#010x} must be masked once"
            );
        }
        let mut stages = Vec::new();
        let mut stage = 0_u32;
        for op in extended
            .schedule
            .iter()
            .filter(|op| !matches!(op.role, Role::Marker | Role::Setup))
        {
            if matches!(op.role, Role::Once | Role::Body) {
                stages.push((stage, op.pc));
            }
            if !op.parallel {
                stage += 1;
            }
        }
        assert_eq!(
            stages,
            vec![
                (0, 0x1180_1b80),
                (0, 0x1180_1b84),
                (0, 0x1180_1b88),
                (0, 0x1180_1b8c),
                (1, 0x1180_1b92),
                (1, 0x1180_1b94),
                (1, 0x1180_1b98),
                (1, 0x1180_1ba0),
            ],
            "wrong DSP frame decode stages"
        );
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_matches_scalar_on_edge_cases()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in [0x1180_04f0_u32, 0x1180_1b4c, 0x1180_1b7a] {
            let ilc = if entry == 0x1180_04f0 {
                ILC_04F0
            } else if entry == 0x1180_1b4c {
                10
            } else {
                ILC_1B7A
            };
            for case in [
                Case {
                    b6: 0,
                    a3: 0,
                    b8: 0,
                    ilc,
                },
                Case {
                    b6: 0xffff_ffff,
                    a3: 0xff,
                    b8: 0xffff_ffff,
                    ilc,
                },
                Case {
                    b6: 0xaaaa_aaaa,
                    a3: 0x55,
                    b8: 0x1234_5678,
                    ilc,
                },
                Case {
                    b6: 0x5555_5555,
                    a3: 0xaa,
                    b8: 0x8765_4321,
                    ilc,
                },
                Case {
                    b6: 0x8000_0001,
                    a3: 0,
                    b8: 0,
                    ilc,
                },
                Case {
                    b6: BASE.b6,
                    a3: BASE.a3,
                    b8: BASE.b8,
                    ilc,
                },
            ] {
                let mut cpu = make_cpu(entry, case)?;
                setup_registers(&mut cpu, entry, case, false)?;
                cpu.dstar_frame_decode_loop()?;
                check(&cpu, entry, case, false)?;
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_runs_from_setup_packet() -> Result<(), Box<dyn std::error::Error>> {
        for entry in [0x1180_04f0_u32, 0x1180_1b4c, 0x1180_1b7a] {
            let site = site(entry)?;
            let marker = site
                .schedule
                .first()
                .context("missing DSP frame decode marker")?
                .pc;
            let ilc = if entry == 0x1180_04f0 {
                ILC_04F0
            } else if entry == 0x1180_1b4c {
                10
            } else {
                ILC_1B7A
            };
            for case in [
                Case {
                    b6: 0,
                    a3: 0,
                    b8: 0,
                    ilc,
                },
                Case {
                    b6: 0xffff_ffff,
                    a3: 0xff,
                    b8: 0xffff_ffff,
                    ilc,
                },
                Case {
                    b6: BASE.b6,
                    a3: BASE.a3,
                    b8: BASE.b8,
                    ilc,
                },
            ] {
                let mut cpu = make_cpu(entry, case)?;
                setup_registers(&mut cpu, entry, case, true)?;
                cpu.pc = marker;
                cpu.memory.changes.clear();
                cpu.issue()?;
                check(&cpu, entry, case, true)?;
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_rejects_changed_instructions_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in [0x1180_04f0_u32, 0x1180_1b4c, 0x1180_1b7a] {
            let site = site(entry)?;
            let ilc = if entry == 0x1180_04f0 {
                ILC_04F0
            } else if entry == 0x1180_1b4c {
                10
            } else {
                ILC_1B7A
            };
            let case = Case {
                b6: BASE.b6,
                a3: BASE.a3,
                b8: BASE.b8,
                ilc,
            };
            for (mutation, expected) in site.schedule.iter().enumerate() {
                let mut cpu = make_cpu(entry, case)?;
                setup_registers(&mut cpu, entry, case, false)?;
                let width = if expected.short { 2 } else { 4 };
                let current = cpu.memory.load(expected.pc, width)?;
                cpu.memory.store(expected.pc, width, current ^ 2)?;
                cpu.memory.changes.clear();
                let error = cpu
                    .dstar_frame_decode_loop()
                    .err()
                    .with_context(|| format!("accepted changed DSP frame decode op {mutation}"))?;
                if !error.to_string().contains("frame decode") {
                    return Err(
                        format!("unexpected error at {:#010x}: {error}", expected.pc).into(),
                    );
                }
            }
            for (mutation, expected) in site.schedule.iter().enumerate() {
                let mut cpu = make_cpu(entry, case)?;
                setup_registers(&mut cpu, entry, case, false)?;
                let header_address = (expected.pc & !0x1f) + 0x1c;
                cpu.memory
                    .store(header_address, 4, u64::from(expected.header ^ 0x100))?;
                cpu.memory.changes.clear();
                let error = cpu.dstar_frame_decode_loop().err().with_context(|| {
                    format!("accepted changed DSP frame decode header {mutation}")
                })?;
                if !error.to_string().contains("frame decode") {
                    return Err(format!(
                        "unexpected header error at {header_address:#010x}: {error}"
                    )
                    .into());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_rejects_bad_setup_count_and_pending_state()
    -> Result<(), Box<dyn std::error::Error>> {
        for entry in [0x1180_04f0_u32, 0x1180_1b4c, 0x1180_1b7a] {
            let ilc = if entry == 0x1180_04f0 {
                ILC_04F0
            } else if entry == 0x1180_1b4c {
                10
            } else {
                ILC_1B7A
            };
            let case = Case {
                b6: BASE.b6,
                a3: BASE.a3,
                b8: BASE.b8,
                ilc,
            };
            for &count in if entry == 0x1180_04f0 {
                &[0, 5, 7, 8][..]
            } else if entry == 0x1180_1b4c {
                &[15, 16, 0xffff][..]
            } else {
                &[0, 6, 9, 11, 12][..]
            } {
                let mut cpu = make_cpu(entry, case)?;
                setup_registers(&mut cpu, entry, case, false)?;
                cpu.regs.ilc = count;
                assert!(
                    cpu.dstar_frame_decode_loop().is_err(),
                    "accepted DSP frame decode count {count} at {entry:#010x}"
                );
            }
            let mut cpu = make_cpu(entry, case)?;
            setup_registers(&mut cpu, entry, case, false)?;
            cpu.regs.write(true, 6, 0xdead_beef)?;
            assert!(
                cpu.dstar_frame_decode_loop().is_err(),
                "accepted bad DSP frame decode setup at {entry:#010x}"
            );
            let mut cpu = make_cpu(entry, case)?;
            setup_registers(&mut cpu, entry, case, false)?;
            cpu.loads.push_back(Load {
                due: cpu.clock + 1,
                bank: false,
                reg: 31,
                pair: false,
                value: 0,
            });
            assert!(
                cpu.dstar_frame_decode_loop().is_err(),
                "accepted pending load at {entry:#010x}"
            );
            let cycles = 2 * (ilc + 2);
            let mut cpu = make_cpu(entry, case)?;
            setup_registers(&mut cpu, entry, case, false)?;
            cpu.progress.packets = ISSUE_LIMIT - (cycles - 1);
            assert!(
                cpu.dstar_frame_decode_loop().is_err(),
                "accepted exhausted DSP frame decode budget at {entry:#010x}"
            );
            let mut cpu = make_cpu(entry, case)?;
            setup_registers(&mut cpu, entry, case, false)?;
            cpu.progress.packets = ISSUE_LIMIT - cycles;
            cpu.dstar_frame_decode_loop()?;
            assert_eq!(
                cpu.progress.packets, ISSUE_LIMIT,
                "wrong boundary DSP frame decode budget at {entry:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_1b4c_accepts_variable_ilc() -> Result<(), Box<dyn std::error::Error>>
    {
        for ilc in [0, 1, 6, 10, 14] {
            let case = Case {
                b6: 0x1234_5678,
                a3: 0x42,
                b8: 0x99,
                ilc,
            };
            let mut cpu = make_cpu(0x1180_1b4c, case)?;
            setup_registers(&mut cpu, 0x1180_1b4c, case, false)?;
            cpu.dstar_frame_decode_loop()?;
            check(&cpu, 0x1180_1b4c, case, false)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_1b7a_rejects_changed_setup_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let case = Case {
            b6: 0x00ff_f913,
            a3: 0,
            b8: 0,
            ilc: ILC_1B7A,
        };
        for (bank, reg, value) in [
            (true, 4, 1),
            (true, 5, ILC_1B7A - 1),
            (true, 6, 0x00ff_f913 ^ 1),
            (true, 7, 1),
        ] {
            let mut cpu = make_cpu(0x1180_1b7a, case)?;
            setup_registers(&mut cpu, 0x1180_1b7a, case, false)?;
            cpu.regs.write(bank, reg, value)?;
            assert!(
                cpu.dstar_frame_decode_loop().is_err(),
                "accepted bad 0x1180_1b7a setup register {reg}"
            );
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_1b7a_matches_scalar_on_voice_cases()
    -> Result<(), Box<dyn std::error::Error>> {
        let marker = site(0x1180_1b7a)?
            .schedule
            .first()
            .context("missing DSP frame decode marker")?
            .pc;
        for case in VOICE_CASES {
            for setup in [false, true] {
                let mut cpu = make_cpu(0x1180_1b7a, case)?;
                setup_registers(&mut cpu, 0x1180_1b7a, case, setup)?;
                if setup {
                    cpu.pc = marker;
                    cpu.memory.changes.clear();
                    cpu.issue()?;
                } else {
                    cpu.dstar_frame_decode_loop()?;
                }
                check(&cpu, 0x1180_1b7a, case, setup)?;
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn dstar_frame_decode_loop_matches_actual_sections() -> Result<(), Box<dyn std::error::Error>> {
        use std::{env, path::PathBuf};
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(dir.join("DATA_00E0_0x00E00000.bin"))?;
        for entry in [0x1180_04f0_u32, 0x1180_1b4c, 0x1180_1b7a] {
            let site = site(entry)?;
            let marker = site
                .schedule
                .first()
                .context("missing DSP frame decode marker")?
                .pc;
            let ilc = if entry == 0x1180_04f0 {
                ILC_04F0
            } else if entry == 0x1180_1b4c {
                10
            } else {
                ILC_1B7A
            };
            for case in [
                Case {
                    b6: 0,
                    a3: 0,
                    b8: 0,
                    ilc,
                },
                Case {
                    b6: 0xffff_ffff,
                    a3: 0xff,
                    b8: 0xffff_ffff,
                    ilc,
                },
                Case {
                    b6: BASE.b6,
                    a3: BASE.a3,
                    b8: BASE.b8,
                    ilc,
                },
            ] {
                let mut cpu = Cpu::start(
                    &data,
                    &Trace {
                        target: marker,
                        ..Trace::default()
                    },
                )?;
                setup_registers(&mut cpu, entry, case, true)?;
                cpu.regs.ilc = case.ilc;
                cpu.memory.changes.clear();
                cpu.issue()?;
                check(&cpu, entry, case, true)?;
            }
        }
        let marker = site(0x1180_1b7a)?
            .schedule
            .first()
            .context("missing DSP frame decode marker")?
            .pc;
        for case in VOICE_CASES {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: marker,
                    ..Trace::default()
                },
            )?;
            setup_registers(&mut cpu, 0x1180_1b7a, case, true)?;
            cpu.regs.ilc = case.ilc;
            cpu.memory.changes.clear();
            cpu.issue()?;
            check(&cpu, 0x1180_1b7a, case, true)?;
        }
        Ok(())
    }

    #[test]
    fn dstar_frame_decode_loop_step_and_count_are_consistent()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(STEP, 2, "unexpected DSP frame decode step");
        let counts = [ILC_04F0, ILC_1B7A, MAX_ILC];
        let (first, rest) = counts.split_first().ok_or("missing frame decode counts")?;
        assert_eq!(first + 2, 8, "unexpected DSP frame decode count");
        let (second, rest) = rest.split_first().ok_or("missing frame decode counts")?;
        assert_eq!(second + 2, 12, "unexpected DSP frame decode count");
        let third = rest.first().ok_or("missing frame decode count")?;
        assert_eq!(third + 2, 16, "unexpected DSP frame decode count");
        Ok(())
    }
}
