// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::Cpu;
use crate::dsp::reset::prefix::Trace;
use anyhow::{Context as _, Result};
use std::{env, path::PathBuf};

const SP: u32 = 0x1183_e2b0;
const INPUT: u32 = SP + 296;
const OUTPUT: u32 = INPUT + 48;
const COEFFICIENTS: u32 = 0x1183_d1d8;
const WINDOW: u32 = 0x1182_e530;

fn at_call() -> Result<Cpu> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut cpu = Cpu::start(
        &data,
        &Trace {
            target: 0x1180_6520,
            stack: SP,
            ..Trace::default()
        },
    )?;
    let desc = 0x1182_d60c;
    cpu.regs.write(false, 16, desc)?;
    cpu.regs.write(true, 17, INPUT)?;
    cpu.regs.write(true, 0, OUTPUT + 4)?;
    cpu.regs.write(true, 1, OUTPUT + 48)?;
    cpu.regs.write(true, 2, 8)?;
    for (offset, value) in [(0, COEFFICIENTS), (4, WINDOW), (8, 0x0011_0018)] {
        cpu.memory.store(desc + offset, 4, u64::from(value))?;
    }
    Ok(cpu)
}

// Calculate each output independently, without the guest's packed lanes,
// parallel issue or pointer alignment. Each sum of two samples wraps at
// 16 bits before multiplication. Only the centre sample is unpaired.
fn reference(window: &[i16; 56], h: &[i16; 17]) -> Result<[i16; 24]> {
    let mut output = [0; 24];
    for (y, row) in output.iter_mut().zip(window.array_windows::<33>()) {
        let mut total = (1_i32 << 14) + i32::from(row[16]) * i32::from(h[16]);
        for ((left, right), tap) in row.iter().zip(row.iter().rev()).zip(h).take(16) {
            total = total.wrapping_add(i32::from(left.wrapping_add(*right)) * i32::from(*tap));
        }
        *y = u16::try_from((total >> 15) & 0xffff)?.cast_signed();
    }
    Ok(output)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn signed_history_and_decimation_match_scalar_filter() -> Result<(), Box<dyn std::error::Error>> {
    let start = at_call()?;
    let stock = start.halfwords::<17>(COEFFICIENTS)?;
    let mut outer = [0; 17];
    outer[0] = i16::MAX;
    let mut centre = [0; 17];
    centre[16] = i16::MIN;
    for taps in [stock, outer, centre, [i16::MIN; 17]] {
        let mut cpu = start.clone();
        for (i, tap) in (0..).zip(taps) {
            cpu.memory
                .store(COEFFICIENTS + 2 * i, 2, u64::from(tap.cast_unsigned()))?;
        }
        // Old samples 24..55 become the first 32 inputs. Distinct
        // signs on both sides catch swaps and lost carries.
        let mut window = [0; 56];
        for (i, s) in (0_i16..).zip(&mut window) {
            *s = i.wrapping_mul(19_913).wrapping_add(26_849);
        }
        for (i, s) in (0..).zip(window) {
            let ptr = if i < 32 {
                WINDOW + 48 + 2 * i
            } else {
                INPUT + 2 * (i - 32)
            };
            cpu.memory.store(ptr, 2, u64::from(s.cast_unsigned()))?;
        }
        let expected = reference(&window, &taps)?;
        assert_eq!(cpu.receive_fir(0x1182_d5e0, INPUT)?, OUTPUT);
        assert_eq!(cpu.halfwords::<56>(WINDOW)?, window);
        assert_eq!(cpu.halfwords::<24>(OUTPUT)?, expected);
        let samples = cpu.decimate_fir(OUTPUT)?;
        assert!(
            samples.iter().eq(expected.iter().skip(2).step_by(3)),
            "wrong decimation phase"
        );
        assert_eq!(cpu.pc, 0x1180_6548);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn six_taps_use_the_last_five_samples_and_ignore_padding() -> Result<(), Box<dyn std::error::Error>>
{
    const TAPS: u32 = 0x1183_d468;
    const HISTORY: u32 = 0x1182_e740;
    const DESC: u32 = 0x1182_d634;
    let mut start = at_call()?;
    start.pc = 0x1180_6548;
    start.regs.write(false, 11, 0x1182_d5e0)?;
    start.regs.write(false, 12, DESC)?;
    start.regs.write(true, 11, 255)?;
    start.memory.store(0x1182_e030, 1, 0)?;
    for (offset, value) in [(0, TAPS), (4, HISTORY), (8, 0x0006_0008)] {
        start.memory.store(DESC + offset, 4, u64::from(value))?;
    }
    let samples = [
        -4_i16, 50, -293, 477, -881, 59, -512, 19, 321, 265, -77, 312, -9,
    ];
    for (i, s) in (0..).zip(samples) {
        let ptr = if i < 5 {
            HISTORY + 16 + 2 * i
        } else {
            INPUT + 96 + 2 * (i - 5)
        };
        start.memory.store(ptr, 2, u64::from(s.cast_unsigned()))?;
    }
    start.memory.store(TAPS + 12, 4, 0x1234_5678)?;
    start.memory.store(HISTORY + 26, 4, 0x7654_3210)?;
    start.memory.store(HISTORY + 30, 2, 0x7654)?;
    let stock = start.halfwords::<6>(TAPS)?;
    for taps in [stock, [1, -2389, 32120, -723, 1101, -10031]] {
        let mut cpu = start.clone();
        for (i, tap) in (0..).zip(taps) {
            cpu.memory
                .store(TAPS + 2 * i, 2, u64::from(tap.cast_unsigned()))?;
        }
        let actual = cpu.short_fir(0x1182_d5e0, INPUT + 96)?;
        assert_eq!(cpu.pc, 0x1180_65fc);
        assert_eq!(cpu.halfwords::<13>(HISTORY)?, samples);
        for (y, row) in actual.into_iter().zip(samples.array_windows::<6>()) {
            let sum: i32 = row
                .iter()
                .zip(taps)
                .map(|(x, h)| i32::from(*x) * i32::from(h))
                .sum();
            assert_eq!(i32::from(y), sum >> 15);
        }
    }
    for (addr, width) in [
        (0x1182_66f0, 2),
        (0x1181_cf84, 4),
        (0x1181_cfa8, 4),
        (0x1181_d0b0, 4),
        (0x1181_d0c0, 4),
    ] {
        let mut bad = start.clone();
        bad.memory.store(addr, width, 0)?;
        assert!(
            bad.short_fir(0x1182_d5e0, INPUT + 96).is_err(),
            "accepted damage at {addr:#x}"
        );
    }
    Ok(())
}

const Q15_MASKED: &[(u32, u32)] = &[
    (0x1181_cfb2, 0x2ce6),
    (0x1181_cfb4, 0x0c1d_005a),
    (0x1181_cfc0, 0x000f_0000),
    (0x1181_cfc4, 0x099b_9058),
    (0x1181_cfc8, 0x0e1c_405a),
    (0x1181_cfd0, 0x6fe7),
    (0x1181_cfd2, 0x2026),
    (0x1181_cfd4, 0x01fb_11e0),
    (0x1181_cfd8, 0x0000_5a5a),
    (0x1181_cfe0, 0x0c80_002a),
    (0x1181_cfe8, 0xa856),
    (0x1181_cfea, 0x2d67),
    (0x1181_cfec, 0xcad6_1008),
    (0x1181_cff0, 0x8a66),
    (0x1181_cff2, 0x2d66),
    (0x1181_d000, 0xca00_0028),
    (0x1181_d01c, 0x0013_0000),
    (0x1181_d020, 0x0b80_0028),
    (0x1181_d028, 0x2ee7),
    (0x1181_d02a, 0x07a7),
    (0x1181_d02c, 0x0480_002a),
    (0x1181_d038, 0x2f46),
    (0x1181_d03a, 0x2ee6),
    (0x1181_d040, 0x0d00_a35a),
    (0x1181_d044, 0x0400_002a),
    (0x1181_d048, 0x2f66),
    (0x1181_d04a, 0x0313),
    (0x1181_d04c, 0x0b00_0028),
    (0x1181_d050, 0x000b_0000),
    (0x1181_d054, 0x0d80_a35a),
];

fn short_fir_loop() -> Result<Cpu> {
    const FILTER: u32 = 0x1182_d5e0;
    const TAPS: u32 = 0x1183_d468;
    const HISTORY: u32 = 0x1182_e740;
    const DESC: u32 = 0x1182_d634;
    let mut cpu = at_call()?;
    cpu.pc = 0x1180_6548;
    cpu.regs.write(false, 11, FILTER)?;
    cpu.regs.write(false, 12, DESC)?;
    cpu.regs.write(true, 11, 255)?;
    cpu.memory.store(0x1182_e030, 1, 0)?;
    for (offset, value) in [(0, TAPS), (4, HISTORY), (8, 0x0006_0008)] {
        cpu.memory.store(DESC + offset, 4, u64::from(value))?;
    }
    let samples = [
        -4_i16, 50, -293, 477, -881, 59, -512, 19, 321, 265, -77, 312, -9,
    ];
    for (i, s) in (0..).zip(samples) {
        let ptr = if i < 5 {
            HISTORY + 16 + 2 * i
        } else {
            INPUT + 96 + 2 * (i - 5)
        };
        cpu.memory.store(ptr, 2, u64::from(s.cast_unsigned()))?;
    }
    cpu.until(0x1182_7560)?;
    let desc = cpu.regs.read(false, 4)?;
    let out = cpu.regs.read(true, 4)?;
    let history = FILTER + 0x1160;
    assert_eq!(desc, FILTER + 0x54, "wrong six-tap descriptor");
    assert_eq!(
        cpu.bank::<3>(desc)?,
        [TAPS, history, 0x0006_0008],
        "wrong six-tap descriptor words"
    );
    assert_eq!(cpu.regs.read(true, 3)?, 0x1180_65fc, "wrong link");
    assert_eq!(cpu.regs.read(false, 6)?, INPUT + 96, "wrong input");
    assert_eq!(out.checked_add(96), Some(INPUT + 96), "wrong output");
    let carry = cpu.halfwords::<5>(history + 16)?;
    let samples = cpu.halfwords::<8>(INPUT + 96)?;
    cpu.until(0x1182_66c0)?;
    cpu.until(0x1182_66ec)?;
    cpu.pipeline(0x1182_66f8, 1, 5, &[])?;
    cpu.until(0x1182_6706)?;
    cpu.pipeline(
        0x1182_6718,
        2,
        2,
        &[(0x1182_670c, 0x2c67), (0x1182_670e, 0x72c6)],
    )?;
    cpu.until(0x1182_7572)?;
    cpu.until(0x1181_cf60)?;
    assert_eq!(cpu.regs.read(false, 4)?, history, "wrong history");
    assert_eq!(cpu.regs.read(true, 4)?, TAPS, "wrong taps");
    assert_eq!(cpu.regs.read(false, 6)?, out, "wrong output pointer");
    assert_eq!(cpu.regs.read(true, 6)?, 6, "wrong tap count");
    assert_eq!(cpu.regs.read(false, 8)?, 8, "wrong sample count");
    assert_eq!(cpu.halfwords(history)?, carry, "wrong carried samples");
    assert_eq!(cpu.halfwords(history + 10)?, samples, "wrong new samples");
    cpu.until(0x1181_cf84)?;
    let _reload = cpu.loop_schedule()(0x0774_03a2, false)?;
    cpu.until(0x1181_cfa8)?;
    Ok(cpu)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn q15_fir_groups_accepts_aprs_three_group_schedule() -> Result<(), Box<dyn std::error::Error>> {
    let base = short_fir_loop()?;
    for (ilc, a1, b29) in [(14_u32, 2_u32, 14_u32), (14, 5, 14), (5, 2, 5), (2, 1, 2)] {
        let mut cpu = base.clone();
        cpu.regs.ilc = ilc;
        cpu.regs.write(false, 1, a1)?;
        cpu.regs.write(true, 29, b29)?;
        cpu.pipeline(0x1181_d080, 3, ilc, Q15_MASKED)?;
        assert_eq!(
            cpu.pc, 0x1181_d108,
            "wrong Q15 FIR end for ILC {ilc} A1 {a1}"
        );
    }
    for (ilc, a1, b29) in [(14, 3, 14), (14, 2, 5), (5, 5, 5), (2, 2, 2)] {
        let mut cpu = base.clone();
        cpu.regs.ilc = ilc;
        cpu.regs.write(false, 1, a1)?;
        cpu.regs.write(true, 29, b29)?;
        assert!(
            cpu.pipeline(0x1181_d080, 3, ilc, Q15_MASKED).is_err(),
            "accepted wrong Q15 FIR schedule ILC {ilc} A1 {a1} B29 {b29}"
        );
    }
    Ok(())
}

const FIR_MASKED: &[(u32, u32)] = &[
    (0x1181_bf0c, 0x000f_0000),
    (0x1181_bf10, 0x0878_0fda),
    (0x1181_bf14, 0x08eb_d078),
    (0x1181_bf20, 0x2ce7),
    (0x1181_bf22, 0x0ca0),
    (0x1181_bf24, 0x02fb_907a),
    (0x1181_bf32, 0x2c67),
    (0x1181_bf34, 0x0384_a358),
    (0x1181_bf40, 0x000b_0000),
    (0x1181_bf44, 0x0223_e05a),
    (0x1181_bf48, 0x0023_0000),
    (0x1181_bf4c, 0x0d9c_9ce2),
    (0x1181_bf50, 0xec66),
    (0x1181_bf52, 0xaf56),
    (0x1181_bf54, 0x0378_da42),
    (0x1181_bf64, 0xac66),
    (0x1181_bf66, 0x111d),
    (0x1181_bf78, 0x6c66),
    (0x1181_bf84, 0x0480_0040),
    (0x1181_bf9c, 0x0017_0000),
    (0x1181_bfa0, 0x0800_a358),
    (0x1181_bfa4, 0x0e20_16a0),
    (0x1181_bfb4, 0x000f_0000),
    (0x1181_bfb8, 0x0380_a358),
    (0x1181_bfd0, 0x036c_0fda),
    (0x1181_bfd4, 0x00b3_0000),
    (0x1181_bfd8, 0x0400_0028),
    (0x1181_bfdc, 0x046c_06a2),
    (0x1181_bfe0, 0x03ec_08f2),
    (0x1181_bff4, 0x00a3_0000),
    (0x1181_bff8, 0x08ec_08f2),
    (0x1181_bffc, 0x0ec6_2ff2),
];

fn fm_fir_loop() -> Result<Cpu> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut cpu = Cpu::start(
        &data,
        &Trace {
            target: 0x1181_bf04,
            stack: 0x1183_e310,
            ..Trace::default()
        },
    )?;
    let descriptors: [(u32, u32, u32, u32); 2] = [
        (0x1183_372c, 0x1183_d358, 0x1183_4190, 0x0001_0018),
        (0x1183_3744, 0x1183_cca0, 0x1183_3cf8, 0x0021_0018),
    ];
    for (desc, taps, state, shape) in descriptors {
        for (offset, value) in [(0, taps), (4, state), (8, shape)] {
            cpu.memory.store(desc + offset, 4, u64::from(value))?;
        }
    }
    for (bank, reg, value) in [
        (false, 0, 5_u32),
        (false, 1, 0x1180_8608),
        (false, 3, 0x1183_3d00),
        (false, 4, 0x1183_3cf8),
        (false, 6, 0x1183_e4e8),
        (false, 8, 0x18),
        (false, 9, 0x1183_3cf8),
        (false, 11, 0x1183_35a8),
        (false, 13, 0x1182_9d92),
        (false, 14, 0x1182_9da6),
        (false, 16, 0x1183_e4e8),
        (false, 18, 0x2f38_63b3),
        (false, 20, 0xbee1_8c81),
        (false, 22, 0x1183_e3d4),
        (false, 23, 0x1183_e438),
        (false, 30, 0x1183_3cf8),
        (true, 1, 1),
        (true, 2, 0x1183_35b5),
        (true, 3, 0x1182_41f8),
        (true, 4, 0x1183_cca0),
        (true, 5, 7),
        (true, 6, 0x21),
        (true, 8, 0xf),
        (true, 9, 0x21),
        (true, 13, 0x1183_35b0),
        (true, 15, 0x1183_e310),
        (true, 26, 0x84),
        (true, 30, 0x1183_cca0),
        (true, 31, 8),
    ] {
        cpu.regs.write(bank, reg, value)?;
    }
    cpu.regs.ilc = 7;
    Ok(cpu)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn fir_groups_accepts_fm_and_aprs_reload_schedules() -> Result<(), Box<dyn std::error::Error>> {
    let base = fm_fir_loop()?;
    for (outputs, reload) in [(24_u32, 5_u32), (12, 2)] {
        let mut cpu = base.clone();
        cpu.regs.write(false, 8, outputs)?;
        cpu.regs.write(false, 0, reload)?;
        cpu.pipeline(0x1181_c030, 7, 8, FIR_MASKED)?;
        assert_eq!(
            cpu.pc, 0x1181_c0cc,
            "wrong FIR end for outputs {outputs} reload {reload}"
        );
    }
    for (outputs, reload) in [(24, 2), (12, 5), (12, 0), (24, 0)] {
        let mut cpu = base.clone();
        cpu.regs.write(false, 8, outputs)?;
        cpu.regs.write(false, 0, reload)?;
        assert!(
            cpu.pipeline(0x1181_c030, 7, 8, FIR_MASKED).is_err(),
            "accepted wrong FIR schedule outputs {outputs} reload {reload}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn reject_changed_history_reload_and_decimation() -> Result<(), Box<dyn std::error::Error>> {
    let mut start = at_call()?;
    for (addr, width) in [
        (0x1182_41d6, 2), // input store
        (0x1181_bef8, 4), // RILC write
        (0x1181_bf04, 2), // predicated SPLOOPD
        (0x1181_bf66, 2), // centre load
        (0x1181_c084, 2), // SPMASKR
        (0x1181_c088, 4), // output store
        (0x1181_c0a8, 4), // outer branch
    ] {
        let mut damaged = start.clone();
        damaged.memory.store(addr, width, 0)?;
        assert!(
            damaged.receive_fir(0x1182_d5e0, INPUT).is_err(),
            "accepted damage at {addr:#x}"
        );
    }
    assert_eq!(start.receive_fir(0x1182_d5e0, INPUT)?, OUTPUT);
    start.memory.store(0x1180_6534, 4, 0)?;
    assert!(
        start.decimate_fir(OUTPUT).is_err(),
        "accepted missing decimator load"
    );
    Ok(())
}
