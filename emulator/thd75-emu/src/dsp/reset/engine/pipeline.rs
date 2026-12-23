// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Replay bounded V1.03 software pipelines. The marker specifies the
//! initiation interval. Each execute packet advances the stage by one,
//! plus any NOP cycles. Only explicitly checked SPMASK operations and
//! their selected instructions run once. All other stages repeat.

use super::{Cpu, Op, fetch};
use crate::dsp::reset::packet::spmask;
use anyhow::{Context as _, Result, ensure};

// These pipelines drain to a known boundary. Accept the observed
// SPKERNEL stage at each nonzero site, so changing the stage cannot
// silently reuse the same drain schedule.
const fn kernel(op: Op) -> bool {
    let expected = match op.pc {
        0x1180_9398 | 0x1180_93c6 | 0x1180_93f6 | 0x1180_68a2 | 0x1180_82f0 | 0x1181_66b8
        | 0x1181_6700 | 0x1181_1af4 | 0x1181_f2ea | 0x1182_5496 | 0x1182_07d6 => 0x1c67,
        0x1181_3700 | 0x1181_8054 | 0x1180_7822 | 0x1180_870c | 0x1180_8b16 | 0x1180_8b38
        | 0x1181_78ea | 0x8000_8c3a | 0x1180_e556 => 0x9c66,
        0x1180_6912 | 0x1181_f130 => 0x5c67,
        0x1181_f16c => 0x5e67,
        0x1180_7e10 | 0x1180_7f20 | 0x1181_d074 | 0x1182_66a4 => 0x0203_4000,
        0x1182_66f4 | 0x8000_3772 | 0x1182_427a => 0xdc66,
        0x1180_e2a8 => 0x9c67,
        0x1182_2260 | 0x1182_5428 => 0x0403_4000,
        0x1181_3738 | 0x1181_8090 | 0x1180_a2d0 | 0x1181_f28c => 0x0a03_4000,
        0x1182_19a4 | 0x1180_d334 => 0x0c03_4000,
        0x1180_6224 | 0x1180_7e38 | 0x1180_7f50 | 0x1181_7924 | 0x1181_c024 | 0x1181_e110
        | 0x1181_e5b0 | 0x1181_fd4c | 0x1182_0230 | 0x1182_2fc8 | 0x1182_75c8 | 0x1182_7608
        | 0x1182_7648 | 0x1182_7688 => 0x0803_4000,
        _ if op.short => 0x1c66,
        _ => 0x0003_4000,
    };
    op.bits == expected && op.short == (expected <= 0xffff)
}

const fn mask(op: Op) -> bool {
    if op.short {
        spmask(op.bits)
    } else {
        op.bits & 0xf803_ffff == 0x0003_0000
    }
}

// TI SPRUFE8B Table 7-4. Plain SPLOOP takes ILC literally. SPLOOPD
// starts issuing before the four-cycle count handoff completes.
fn extra_iterations(marker: Op, step: u32) -> Result<u32> {
    if marker.pc == 0x1181_cfa8 {
        ensure!(
            !marker.short && marker.bits == 0x8103_8000 && step == 3,
            "wrong DSP six-tap loop"
        );
        return Ok(0);
    }
    if marker.pc == 0x1181_bf04 {
        ensure!(
            marker.short && marker.bits == 0x8f66 && step == 7,
            "wrong receive FIR loop"
        );
        return Ok(1);
    }
    let (plain, delayed) = if marker.short {
        // The fourth interval bit sits above the compact opcode.
        let interval = step - 1;
        (0x0c66 | ((interval & 7) << 7) | ((interval & 8) << 11), 1)
    } else {
        (0x0003_8000 | ((step - 1) << 23), 0x2000)
    };
    match marker.bits ^ plain {
        0 => Ok(0),
        flag if flag == delayed => Ok(4_u32.div_ceil(step)),
        _ => anyhow::bail!("wrong DSP loop marker at {:#x}", marker.pc),
    }
}

fn nop(op: Op) -> Option<u32> {
    if op.short {
        (op.bits & 0x1fff == 0x0c6e).then_some(op.bits >> 13)
    } else {
        (op.bits & !0x1e000 == 0 && op.bits != 0x0001_e000).then_some(op.bits >> 13)
    }
}

// Expand the load protection cycles into the pipeline schedule. Only
// these guest loads use PROT in the supported loops. Repeating them
// must not stall independent stages issued alongside them.
fn protected_load(op: &mut Op) -> Result<bool> {
    let protected = op.header & 0x10_0000 != 0;
    let load = match op.pc {
        0x1180_dc58 => Some((0x0191_9664, false)),
        0x1181_d9b8 => Some((0x0191_3664, false)),
        0x1182_7bf8 => Some((0x0ff8_36e6, false)),
        0x1180_9894 => Some((0x08c4_0204, false)),
        0x1182_66f0 => Some((0x0e3c, false)),
        0x1181_3898 | 0x1181_3458 => Some((0x0190_7664, false)),
        0x1180_6534 | 0x1180_8614 => Some((0x0190_7644, false)),
        0x1181_36e0 => Some((0x041c_3764, true)),
        0x1181_3714 => Some((0x0320_3764, true)),
        0x1181_8032 => Some((0x1dcd, true)),
        0x1181_8034 => Some((0x041c_3764, false)),
        0x1180_83ec | 0x1181_7944 => Some((0x0418_3764, true)),
        0x1181_36e4 | 0x1181_3718 | 0x1180_83f0 | 0x1181_7948 => Some((0x1dcd, false)),
        0x1180_7d8c | 0x1180_7ea8 | 0x1180_8538 => Some((0x03a0_3724, false)),
        0x1181_7894 => Some((0x03a4_3724, false)),
        0x1181_c2e0 => Some((0x0d4c, false)),
        _ => None,
    };
    if let Some(expected) = load {
        ensure!(
            protected && (op.bits, op.parallel) == expected,
            "changed DSP PROT load at {:#x}",
            op.pc
        );
        op.header &= !0x10_0000;
        return Ok(true);
    }
    ensure!(
        !protected
            || matches!(
                op.pc & !31,
                0x1180_6520
                    | 0x1180_9880
                    | 0x1182_66e0
                    | 0x1180_7d80
                    | 0x1180_7ea0
                    | 0x1180_83e0
                    | 0x1180_8600
                    | 0x1181_7880
                    | 0x1181_7940
                    | 0x1181_36e0
                    | 0x1181_3700
                    | 0x1181_3880
                    | 0x1181_8020
                    | 0x1181_3440
                    | 0x1180_dc60
                    | 0x1182_3120
                    | 0x1181_c2e0
            ),
        "unsupported DSP PROT packet"
    );
    Ok(false)
}

impl Cpu {
    // A schedule describes the bounded body through the last parallel
    // SPKERNEL instruction. Retire PROT loads at their normal deadlines,
    // with the corresponding gap in the stage offsets.
    pub(super) fn pipeline(
        &mut self,
        end: u32,
        step: u32,
        count: u32,
        masked: &[(u32, u32)],
    ) -> Result<()> {
        ensure!(
            matches!(step, 1..=8 | 10 | 12)
                && (1..=4096).contains(&count)
                && end > self.pc
                && (end - self.pc <= 256 || (self.pc, end) == (0x1181_bf04, 0x1181_c030)),
            "invalid DSP loop bounds"
        );
        let mut pc = self.pc;
        let mut next = || {
            ensure!(pc < end, "missing DSP kernel");
            let op = fetch(&self.memory.bytes, pc)?;
            pc = op.next;
            Ok::<Op, anyhow::Error>(op)
        };
        let marker = next()?;
        let extra = extra_iterations(marker, step)?;
        let mut setup = Vec::new();
        let mut last = marker;
        while last.parallel {
            last = next()?;
            setup.push(last);
        }
        let mut once = Vec::new();
        let mut body = Vec::new();
        let mut offset = 0;
        let mut done = false;
        let mut choices = masked.iter().peekable();
        while !done {
            let mut delay = 0;
            loop {
                last = next()?;
                if protected_load(&mut last)? {
                    delay = 4;
                }
                if kernel(last) {
                    ensure!(!done, "duplicate DSP kernel marker");
                    done = true;
                } else if let Some(wait) = nop(last) {
                    delay = delay.max(wait);
                } else if choices.peek().is_some_and(|&&(addr, _)| addr == last.pc) {
                    let (_, bits) = *choices.next().context("missing DSP mask")?;
                    ensure!(last.bits == bits, "changed DSP setup at {:#x}", last.pc);
                    if !mask(last) {
                        once.push((offset, last));
                    }
                } else {
                    ensure!(!mask(last), "unlisted DSP mask at {:#x}", last.pc);
                    body.push((offset, last));
                }
                if !last.parallel {
                    break;
                }
            }
            offset += 1 + delay;
        }
        ensure!(
            last.next == end && choices.next().is_none() && !body.is_empty(),
            "wrong DSP pipeline extent"
        );
        self.check_budget(1)?;
        self.shared_packet(setup)?;
        if marker.short {
            self.progress.compact += 1;
        } else {
            self.progress.wide += 1;
        }
        ensure!(
            self.regs.ilc.checked_add(extra) == Some(count),
            "wrong DSP count at {:#010x}, ILC {} step {step}",
            self.pc,
            self.regs.ilc
        );
        if marker.pc == 0x1181_bf04 {
            return self.fir_groups(count, &once, &body, last);
        }
        if marker.pc == 0x1181_cfa8 {
            return self.short_fir_groups(&once, &body, last);
        }
        self.filter_loop(step, count, &once, &body, last)
    }

    // Execute a bounded SPLOOP or SPLOOPD with fixed stage offsets. Masked
    // instructions issue only in the first iteration. Each stage reads
    // the register state before any instruction from that cycle writes.
    pub(super) fn filter_loop(
        &mut self,
        step: u32,
        count: u32,
        once: &[(u32, Op)],
        body: &[(u32, Op)],
        end: Op,
    ) -> Result<()> {
        ensure!(
            matches!(step, 1..=8 | 10 | 12) && (1..=4096).contains(&count),
            "invalid DSP stage count"
        );
        let last = body.last().context("empty DSP pipeline")?.0;
        ensure!(
            last <= 256 && once.iter().all(|&(at, _)| at <= last),
            "unexpected DSP loop stage"
        );
        let cycles = (count - 1) * step + last + 1;
        self.check_budget(cycles)?;
        // An instruction at stage s issues every step cycles until the
        // last iteration drains. Bucket stages by phase once to avoid
        // testing every lane on cycles where it cannot issue. Keep the
        // input order inside each phase, including parallel operations.
        let mut buckets: [Vec<_>; 12] = std::array::from_fn(|_| Vec::new());
        let phases = buckets.get_mut(..step as usize).context("bad DSP phase")?;
        for &(at, op) in body {
            phases
                .get_mut((at % step) as usize)
                .context("bad DSP stage")?
                .push((at, op));
        }
        let span = step * count;
        for (cycle, phase) in (0..cycles).zip(phases.iter().cycle()) {
            let setup = once.iter().filter(|(at, _)| cycle == *at);
            let active = phase
                .iter()
                .filter(|&&(at, _)| cycle.wrapping_sub(at) < span);
            self.shared_packet(setup.chain(active).map(|&(_, op)| op))?;
        }
        self.regs.ilc = 0;
        self.pc = end.next;
        self.check_loop_entry()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{packet::BASE, prefix::Trace};

    #[test]
    fn masked_setup_runs_once_and_the_two_loop_types_observe_different_counts()
    -> Result<(), Box<dyn std::error::Error>> {
        // One setup ADD.L1 runs beside the repeated ADD.L2, followed
        // by the kernel marker. The first counter must advance once.
        const MASK: u32 = 0x0007_0000;
        const ADD_A: u32 = (4 << 23) | (4 << 18) | (1 << 13) | 0x58;
        const ADD_B: u32 = ADD_A | 2;
        let setup = [(BASE + 4, MASK), (BASE + 8, ADD_A)];
        for (marker, ilc) in [(0x0083_8000_u32, 5), (0x0083_a000, 3)] {
            let data: Vec<u8> = [marker, MASK | 1, ADD_A | 1, ADD_B, 0x0003_4000, 0, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.regs.ilc = ilc;
            cpu.regs.write(false, 4, 10)?;
            cpu.regs.write(true, 4, 20)?;
            let end = BASE + 20;
            assert!(
                cpu.clone().pipeline(end, 2, 5, &[]).is_err(),
                "unlisted SPMASK"
            );
            assert!(
                cpu.clone().pipeline(end, 2, 6, &setup).is_err(),
                "incorrect count"
            );
            assert!(
                cpu.clone().pipeline(end - 4, 2, 5, &setup).is_err(),
                "missing kernel"
            );
            let mut wrong_stage = cpu.clone();
            wrong_stage.memory.store(BASE + 16, 4, 0x0203_4000)?;
            assert!(
                wrong_stage.pipeline(end, 2, 5, &setup).is_err(),
                "unexpected kernel stage"
            );
            let mut wrong_setup = cpu.clone();
            wrong_setup
                .memory
                .store(BASE + 8, 4, u64::from((ADD_A | 1) ^ (1 << 18)))?;
            assert!(
                wrong_setup.pipeline(end, 2, 5, &setup).is_err(),
                "changed masked setup"
            );
            cpu.pipeline(end, 2, 5, &setup)?;
            assert_eq!(cpu.pc, end);
            assert_eq!(cpu.regs.ilc, 0);
            assert_eq!(cpu.regs.read(false, 4)?, 11);
            assert_eq!(cpu.regs.read(true, 4)?, 25);
        }
        Ok(())
    }

    #[test]
    fn spmask_predicate_requires_bit_13() -> Result<(), Box<dyn std::error::Error>> {
        // Figure H-8 fixes bits 13:8 = 101100 and bits 6:1 = 110011.
        for (bits, expected) in [
            (0x2c66_u32, true),
            (0x4c67, false),
            (0x4ce7, false),
            (0x4d67, false),
            (0x4de7, false),
            (0x8f66, false),
        ] {
            let mut data = vec![0_u8; 32];
            data.get_mut(0..2)
                .ok_or("short packet")?
                .copy_from_slice(&u16::try_from(bits)?.to_le_bytes());
            data.get_mut(28..32)
                .ok_or("short packet")?
                .copy_from_slice(&0xe020_0000_u32.to_le_bytes());
            let op = fetch(&data, BASE)?;
            assert_eq!(mask(op), expected, "SPMASK mask for {bits:#06x}");
        }
        Ok(())
    }

    #[test]
    fn double_dot_products_select_overlapping_lanes_and_saturate()
    -> Result<(), Box<dyn std::error::Error>> {
        // Two pairs with different selectors. The second product
        // crosses to A16. Only one lane overflows a signed word.
        let data: Vec<u8> = [0x1344_85b0_u32, 0x1b42_55f2, 0, 0, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 4, 0xfffe_0001)?;
        cpu.regs.write(false, 5, 0xfffc_0003)?;
        cpu.regs.write(false, 17, 0x0006_0005)?;
        cpu.regs.write(false, 16, 0x8000_8000)?;
        cpu.regs.write(true, 18, 0x0001_0002)?;
        cpu.regs.write(true, 19, 0x8000_8000)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 6)?, 0);
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 6)?, (-7_i32).cast_unsigned());
        assert_eq!(cpu.regs.read(false, 7)?, 8);
        assert_eq!(cpu.regs.read(true, 22)?, 0);
        cpu.issue()?;
        assert_eq!(cpu.regs.read(true, 22)?, 0x3fff_8000);
        assert_eq!(cpu.regs.read(true, 23)?, 0x7fff_ffff);
        Ok(())
    }

    #[test]
    fn packed_receive_math_respects_lane_width_and_issue_latency()
    -> Result<(), Box<dyn std::error::Error>> {
        // ADD2 A27,A22,A20 || ROTL A19,16,A6 then DOTP2 A20,A6,A6.
        // The dot product must see the unrotated A6 from the delay slot.
        let data: Vec<u8> = [0x0a5b_60b9_u32, 0x034e_07b0, 0x031a_8330, 0, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 27, 0xfffe_ffff)?;
        cpu.regs.write(false, 22, 0x0005_0003)?;
        cpu.regs.write(false, 19, 0x1234_abcd)?;
        cpu.regs.write(false, 6, 0xfffd_0004)?;
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 20)?, 0x0003_0002);
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 6)?, 0xfffd_0004);
        for _ in 0..3 {
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 6)?, 0xabcd_1234);
        }
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 6)?, u32::MAX);
        Ok(())
    }

    #[test]
    fn packed_multiply_and_delayed_move_retire_before_the_shifts()
    -> Result<(), Box<dyn std::error::Error>> {
        // MPY2 A8,A4,A7:A6 || MVD B0,B1. Distinct signed lanes make a
        // swapped pair or a stale shift count observable on the next read.
        let multiply = 0x0311_0030_u32;
        let delay = 0x0083_40f2;
        let high = 0x081c_6de0; // SHR A7,A3,A16
        let low = 0x0318_3de2; // SHR A6,B1,B6
        let data: Vec<u8> = [multiply | 1, delay, 0, 0, 0, high | 1, low, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: BASE,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 8, 0x0003_fffd)?;
        cpu.regs.write(false, 4, 0xfffb_0007)?;
        cpu.regs.write(false, 3, 34)?;
        cpu.regs.write(true, 0, 2)?;
        for _ in 0..4 {
            cpu.issue()?;
        }
        assert_eq!(cpu.regs.read(false, 6)?, 0);
        assert_eq!(cpu.regs.read(true, 1)?, 0);
        cpu.issue()?;
        assert_eq!(cpu.regs.read(false, 6)?, (-21_i32).cast_unsigned());
        assert_eq!(cpu.regs.read(false, 7)?, (-15_i32).cast_unsigned());
        assert_eq!(cpu.regs.read(false, 16)?, u32::MAX);
        assert_eq!(cpu.regs.read(true, 6)?, (-6_i32).cast_unsigned());
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_tail_packet_fetches_dsz3_compacts() -> Result<(), Box<dyn std::error::Error>> {
        use anyhow::Context as _;
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1180_e7c4,
                ..Trace::default()
            },
        )?;
        let marker = fetch(&cpu.memory.bytes, 0x1180_e7c4)?;
        assert_eq!(
            (marker.bits, marker.short, marker.parallel),
            (0x0d67, true, false),
            "DSZ=3 SPLOOPD marker"
        );
        let next = fetch(&cpu.memory.bytes, 0x1180_e7c6)?;
        assert_eq!(
            (next.bits, next.short, next.parallel),
            (0x0f3c, true, false),
            "DSZ=3 Dinc load"
        );
        Ok(())
    }
}
