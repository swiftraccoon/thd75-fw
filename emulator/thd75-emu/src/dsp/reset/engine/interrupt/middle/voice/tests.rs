// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::Cpu;
use crate::dsp::reset::{engine::Load, prefix::Trace};
use anyhow::{Context as _, Result};
use std::{env, path::PathBuf};

const SP: u32 = 0x1183_e2b0;
const CHANNEL: u32 = 0x1182_d5e0;
const MIX: u32 = 0x1182_d388;
const FIR_TAPS: u32 = 0x1182_9ae8;
const WINDOW: u32 = 0x1182_e5d8;

fn at_call() -> Result<Cpu> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let mut cpu = Cpu::start(
        &data,
        &Trace {
            target: 0x1180_65fc,
            stack: SP,
            ..Trace::default()
        },
    )?;
    cpu.regs.write(false, 10, 0x1182_d624)?;
    cpu.regs.write(false, 11, CHANNEL)?;
    cpu.regs.write(true, 12, MIX)?;
    cpu.memory.store(CHANNEL + 116, 1, 0)?;
    for (desc, taps, state, shape) in [
        (0x1182_d644, 0x1183_c810, 0x1182_e768, 0x0005_0004),
        (0x1182_d618, 0x1183_cc08, 0x1182_e5b0, 0x0004_0008),
        (0x1182_d624, FIR_TAPS, WINDOW, 0x0050_0008),
    ] {
        for (offset, value) in [(0, taps), (4, state), (8, shape)] {
            cpu.memory.store(desc + offset, 4, u64::from(value))?;
        }
    }
    // Keep all guest loops intact. With each biquad an identity and
    // only the newest sample selected in each FIR window, the gains
    // and clipping can be checked independently of filter arithmetic.
    for (taps, state, stages) in [(0x1183_c810, 0x1182_e768, 5), (0x1183_cc08, 0x1182_e5b0, 4)] {
        for i in 0..stages {
            cpu.memory.store(state + 8 * i, 8, 0)?;
            cpu.memory
                .store(taps + 20 * i, 4, u64::from(1.0_f32.to_bits()))?;
            cpu.memory.store(taps + 20 * i + 4, 8, 0)?;
            cpu.memory.store(taps + 20 * i + 12, 8, 0)?;
        }
    }
    for i in 0..88 {
        cpu.memory.store(WINDOW + 4 * i, 4, 0)?;
    }
    for i in 0..80 {
        let tap = if i == 79 { 1.0_f32 } else { 0.0 };
        cpu.memory
            .store(FIR_TAPS + 4 * i, 4, u64::from(tap.to_bits()))?;
    }
    Ok(cpu)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn half_rate_loop_uses_the_first_increment_and_runs_nine_cycles()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = at_call()?;
    cpu.until(0x1180_6608)?;
    let before = cpu.clock;
    cpu.skip_even_sample()?;
    assert_eq!(cpu.pc, 0x1180_6628);
    assert_eq!(cpu.clock - before, 9);
    assert_eq!(cpu.regs.read(false, 0)?, 0);
    assert_eq!(cpu.regs.read(false, 3)?, SP + 298);
    assert_eq!(cpu.regs.read(false, 4)?, SP + 304);
    assert_eq!(cpu.regs.read(true, 0)?, 3);
    assert_eq!(cpu.regs.read(true, 4)?, 4);
    Ok(())
}

// SP+8 holds side PCM, then the gained side samples, then main audio.
// Read the transient side samples from the guest's byte store history.
fn side_output(cpu: &Cpu) -> Result<[u32; 4]> {
    let mut output = [0; 4];
    for (i, word) in (0..).zip(&mut output) {
        let mut data = [0; 4];
        for (offset, byte) in (0..).zip(&mut data) {
            let addr = SP + 8 + i * 4 + offset;
            *byte = cpu
                .memory
                .changes
                .iter()
                .filter(|&&(a, _)| a == addr)
                .nth(1)
                .context("missing side gain store")?
                .1;
        }
        *word = u32::from_le_bytes(data);
    }
    Ok(output)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn odd_samples_feed_side_chain_and_only_decimated_audio_reaches_mix()
-> Result<(), Box<dyn std::error::Error>> {
    const SIDE_GAIN: f32 = f32::from_bits(0x40fe_2f5e);
    const LIMIT: f32 = f32::from_bits(0x3d81_3856);
    const OUTPUT_GAIN: f32 = f32::from_bits(0x41b3_1902);
    let start = at_call()?;
    let second = [7_i16, i16::MIN, -9, 501, 11, -23, -13, i16::MAX];
    // At unity gain the two adjacent magnitudes straddle the clip
    // threshold. Flip their signs to exercise both stores in each lane.
    let audio = [i16::MIN, i16::MAX, 2067, -2067, 2068, -2068, -200, 0];
    for (side, main, gain) in [
        (second, [0; 8], 1.0_f32),
        ([0; 8], audio, 1.0),
        ([0; 8], audio.map(i16::saturating_neg), 1.0),
        (second, audio, 0.5625),
    ] {
        let mut cpu = start.clone();
        cpu.memory
            .store(CHANNEL + 40, 4, u64::from(gain.to_bits()))?;
        for (addr, input) in [(SP + 296, side), (SP + 392, main)] {
            for (i, x) in (0..).zip(input) {
                cpu.memory
                    .store(addr + 2 * i, 2, u64::from(x.cast_unsigned()))?;
            }
        }
        cpu.memory.changes.clear();
        let odd = [side[1], side[3], side[5], side[7]];
        assert_eq!(cpu.voice_filters(CHANNEL, MIX)?, odd);
        assert_eq!(cpu.pc, 0x1180_6918);
        assert_eq!(
            side_output(&cpu)?,
            odd.map(|x| (f32::from(x) / 32768.0 * (gain * SIDE_GAIN)).to_bits())
        );
        let clipped = main.map(|x| (f32::from(x) / 32768.0 * gain).clamp(-LIMIT, LIMIT));
        assert_eq!(cpu.bank::<8>(SP + 8)?, clipped.map(f32::to_bits));
        assert_eq!(
            cpu.bank::<8>(MIX)?,
            clipped.map(|x| (x * OUTPUT_GAIN).to_bits())
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn reject_unsupported_mode_or_damaged_voice_loops() -> Result<(), Box<dyn std::error::Error>> {
    let mut start = at_call()?;
    start
        .memory
        .store(CHANNEL + 40, 4, u64::from(1.0_f32.to_bits()))?;
    for (addr, width, replacement) in [
        (CHANNEL + 116, 1, 3), // unsupported side chain
        (0x1180_6618, 4, 0),   // conditional pointer update
        (0x1180_6620, 2, 0),   // half-rate stop predicate
        (0x1180_6800, 4, 0),   // masked channel gain load
        (0x1180_6860, 4, 0),   // masked upper clip limit
        (0x1180_6914, 4, 0),   // mix store
    ] {
        let mut bad = start.clone();
        bad.memory.store(addr, width, replacement)?;
        assert!(
            bad.voice_filters(CHANNEL, MIX).is_err(),
            "accepted change at {addr:#x}"
        );
    }
    let _half_rate = start.voice_filters(CHANNEL, MIX)?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn half_rate_aliases_share_the_schedule_and_accept_a_pending_a5_load()
-> Result<(), Box<dyn std::error::Error>> {
    let base = at_call()?;
    for entry in [0x1181_2d88, 0x1181_3b54, 0x1181_48f4, 0x1181_4934] {
        let mut cpu = base.clone();
        let input = 0x1183_e2b0;
        cpu.pc = entry;
        cpu.regs.write(false, 0, 1)?;
        cpu.regs.write(false, 3, input)?;
        cpu.regs.write(false, 4, 0)?;
        cpu.regs.write(true, 0, 0)?;
        cpu.regs.write(true, 4, 0)?;
        cpu.regs.write(false, 5, 0)?;
        cpu.loads.push_back(Load {
            due: cpu.clock + 3,
            bank: false,
            reg: 5,
            pair: false,
            value: 0x1182_d548,
        });
        let before = cpu.clock;
        cpu.skip_even_sample()?;
        assert_eq!(cpu.pc, entry + 0x20, "wrong alias end at {entry:#x}");
        assert_eq!(cpu.clock - before, 9, "wrong alias cycles at {entry:#x}");
        assert_eq!(
            cpu.regs.read(false, 3)?,
            input + 2,
            "wrong alias A3 at {entry:#x}"
        );
        assert_eq!(
            cpu.regs.read(false, 4)?,
            input + 8,
            "wrong alias A4 at {entry:#x}"
        );
        assert_eq!(cpu.regs.read(true, 0)?, 3, "wrong alias B0 at {entry:#x}");
        assert_eq!(cpu.regs.read(true, 4)?, 4, "wrong alias B4 at {entry:#x}");
        assert_eq!(
            cpu.regs.read(false, 5)?,
            0x1182_d548,
            "pending A5 load did not retire at {entry:#x}"
        );
    }
    // A pending load to a register the loop writes is rejected.
    let mut cpu = base.clone();
    cpu.pc = 0x1181_48f4;
    cpu.regs.write(false, 0, 1)?;
    cpu.regs.write(false, 3, 0x1183_e2b0)?;
    cpu.loads.push_back(Load {
        due: cpu.clock + 3,
        bank: false,
        reg: 4,
        pair: false,
        value: 0,
    });
    assert!(cpu.skip_even_sample().is_err(), "accepted pending A4 load");
    // A load that matures after the loop is rejected.
    let mut cpu = base;
    cpu.pc = 0x1181_48f4;
    cpu.regs.write(false, 0, 1)?;
    cpu.regs.write(false, 3, 0x1183_e2b0)?;
    cpu.loads.push_back(Load {
        due: cpu.clock + 10,
        bank: false,
        reg: 5,
        pair: false,
        value: 0,
    });
    assert!(
        cpu.skip_even_sample().is_err(),
        "accepted late pending load"
    );
    Ok(())
}
