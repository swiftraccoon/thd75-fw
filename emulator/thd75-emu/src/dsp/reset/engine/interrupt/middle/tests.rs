// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::{Cpu, MIXER, word};
use crate::dsp::reset::{engine::BASE, initialized, packet::fetch, prefix::Trace};
use anyhow::{Context as _, Result};
use std::{env, path::PathBuf};

#[test]
fn channel_index_multiply_uses_unsigned_and_signed_halves_after_one_delay_slot()
-> Result<(), Box<dyn std::error::Error>> {
    // MPYUS.M1X A6,B5,A6 at 0xC203840C. Distinct high halves and
    // register banks expose a 32-bit multiply or a missing cross path.
    let mut data = [0; 32];
    data[..4].copy_from_slice(&0x0314_de80_u32.to_le_bytes());
    let mut cpu = Cpu::start(
        &data,
        &Trace {
            target: BASE,
            ..Trace::default()
        },
    )?;
    cpu.regs.write(false, 6, 0x1234_ffff)?;
    cpu.regs.write(true, 5, 0x4321_fffd)?;
    cpu.issue()?;
    cpu.issue()?;
    assert_eq!(cpu.regs.read(false, 6)?, 0x1234_ffff);
    cpu.issue()?;
    assert_eq!(cpu.regs.read(false, 6)?, (-196_605_i32).cast_unsigned());
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn both_channels_dispatch_and_mixer_rejects_a_missing_store()
-> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
    let (mut cpu, _, _) = initialized(&data, BASE, &voice, &crate::dsp::ambe::erased())?;
    cpu.start_tasks()?;
    assert!(cpu.ddr()?.returned());
    cpu.table_setup()?;
    cpu.until(0xc203_5b88)?;
    cpu.channel_setup()?;
    cpu.init_audio()?;
    let before = cpu.clone();
    let first = cpu.memory.changes.len();
    cpu.middle_setup()?;
    assert_eq!(cpu.pc, 0xc203_5ba0);
    assert_eq!(word(&cpu.memory, MIXER + 80)?, 0x3e35_e0d5);
    let external = cpu
        .memory
        .changes
        .iter()
        .skip(first)
        .filter_map(|&(address, _)| (address >= 0x8000_0000).then_some(address));
    let fields = [0xc203_0008, 0xc203_0ff0]
        .into_iter()
        .flat_map(|address| (address + 4..address + 6).chain(address..address + 4));
    assert!(external.eq(fields));
    for (offset, replacement) in [
        (0x17570, 0_u32),       // missing channel SPMASK
        (0x99fdc, 0x1182_58bc), // callback points directly to its return
        (0x962c4, 0x2844_0c6e), // NOP replaces STW A17, *A4(24)
    ] {
        let mut damaged = before.clone();
        damaged
            .memory
            .bytes
            .get_mut(offset..offset + 4)
            .context("short DSP image")?
            .copy_from_slice(&replacement.to_le_bytes());
        assert!(
            damaged.middle_setup().is_err(),
            "accepted change at {offset:#x}"
        );
    }
    Ok(())
}

fn sample(i: u32) -> f32 {
    f32::from_bits(0x3502_8000 + i * 0x2_0000)
}

fn active_channels() -> Result<Cpu> {
    use super::super::tests::source_one;
    use crate::dsp::reset::engine::Pins;

    let mut cpu = source_one()?;
    let post = cpu.start_probe(Pins::STOCK)?;
    let published = cpu.trigger(&post)?;
    let transfer = cpu.transfer_frame(&[0; 144])?;
    let _rx = cpu.begin_frame(&published, transfer.rx_link)?;
    cpu.until(0x1181_4d10)?;
    cpu.first_audio()?;

    // Isolate the channel handler. Stage identical ramps at the outputs
    // of the input stage and open both channels for one service block.
    for (channel, base) in (0..).zip(super::CHANNELS) {
        cpu.memory.store(0x1183_4570 + 4 * channel, 1, 3)?;
        let input = word(&cpu.memory, base + 8)?;
        for i in 0..24 {
            cpu.memory
                .store(input + i * 4, 4, u64::from(sample(i).to_bits()))?;
        }
    }
    Ok(cpu)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn active_channel_preserves_history_polarity_and_shared_filter_selection()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = active_channels()?;
    let before = cpu.clone();
    let first = cpu.memory.changes.len();
    assert!(cpu.middle_calls()?.is_none(), "unexpected open DSP channel");
    assert_eq!(cpu.pc, 0x1181_4d24);
    for (channel, base) in (0..).zip(super::CHANNELS) {
        let output = 0x1182_d3c8 + channel * 96;
        let mut state = 0.0;
        for i in 0..24 {
            let value = if channel == 0 { sample(i) } else { -sample(i) };
            // The guest rounds both MPYSP results before ADDSP.
            let forward = value * 0.0002;
            let feedback = state * 0.9998;
            state = forward + feedback;
            let expected = (value - state) * f32::from_bits(0x404a_62c2);
            assert_eq!(
                word(&cpu.memory, output + 4 * i)?,
                expected.to_bits(),
                "channel {channel} sample {i}"
            );
        }
        assert_eq!(word(&cpu.memory, base + 72)?, state.to_bits());
        assert_eq!(word(&cpu.memory, base + 56)?, 0);
    }
    assert_eq!(cpu.memory.load(0x1182_a224, 2)?, 6000);
    assert_eq!(cpu.memory.load(0x1182_a39c, 2)?, 5999);
    assert_eq!(
        cpu.memory
            .changes
            .iter()
            .skip(first)
            .filter(|&&(a, _)| a == 0x1183_5e70)
            .count(),
        1,
        "shared history must clear once"
    );
    for pc in [
        0x1180_d330, // second polarity XOR
        0x1181_fd48, // per-channel history store
        0x1181_b848, // selected-channel history store
    ] {
        let mut damaged = before.clone();
        damaged.memory.store(pc, 4, 0)?;
        assert!(
            damaged.middle_calls().is_err(),
            "missing instruction at {pc:#010x}"
        );
    }
    Ok(())
}

// Run the stock polarity preamble to the channel reset entry.
fn channel_reset_entry() -> Result<(Cpu, u32)> {
    let mut cpu = active_channels()?;
    let [base, _] = super::CHANNELS;
    let desc = base + 56;
    cpu.enter_channels()?;
    cpu.clear_outputs(0, base)?;
    assert_eq!(cpu.pc, 0x1180_d174, "unexpected DSP channel entry");
    cpu.until(0x1180_d2dc)?;
    cpu.pipeline(
        0x1180_d2f4,
        2,
        12,
        &[(0x1180_d2e8, 0x2c67), (0x1180_d2ea, 0x7246)],
    )?;
    cpu.until(0x1181_f860)?;
    cpu.until(0x1180_d350)?;
    cpu.until(0x1180_5b40)?;
    assert_eq!(cpu.pc, 0x1180_5b40, "unexpected DSP reset entry");
    assert_eq!(cpu.regs.read(false, 4)?, desc, "wrong DSP reset base");
    assert_eq!(
        cpu.regs.read(true, 3)?,
        0x1180_d38c,
        "wrong DSP reset caller"
    );
    assert_eq!(
        cpu.regs.read(false, 6)?,
        0x1182_d3c8,
        "wrong DSP reset output"
    );
    assert_eq!(cpu.regs.read(false, 11)?, desc, "wrong DSP channel pointer");
    Ok((cpu, desc))
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn aprs_channel_reset_selects_shared_filter() -> Result<(), Box<dyn std::error::Error>> {
    let (mut cpu, desc) = channel_reset_entry()?;
    assert_eq!(cpu.memory.load(desc + 6, 1)?, 0, "stock channel polarity");
    assert_eq!(
        cpu.memory.load(0x1183_5b48, 1)?,
        0,
        "unexpected shared filter channel"
    );
    assert_eq!(
        cpu.memory.load(0x1183_5b49, 1)?,
        0,
        "unexpected shared filter selector"
    );
    assert_eq!(
        cpu.memory.load(0x1182_a0dd, 1)?,
        0,
        "unexpected shared filter mode"
    );
    for (offset, width) in [(0x38, 1), (0x208, 2), (0x218, 2), (0x248, 1)] {
        assert_eq!(
            cpu.memory.load(0x1183_5b50 + offset, width)?,
            0,
            "shared filter already initialized at {offset:#x}"
        );
    }

    // Manually supplied APRS enable request: this isolates the channel
    // reset and does not claim full live completion.
    cpu.memory.store(desc, 4, 0x0080_0000)?;
    cpu.channel_resets()?;
    assert_eq!(cpu.pc, 0x1180_633c, "wrong DSP reset return");
    assert_eq!(cpu.regs.read(false, 11)?, desc, "lost DSP channel pointer");
    assert_eq!(word(&cpu.memory, desc)?, 0, "unconsumed DSP reset flags");
    assert_eq!(
        cpu.memory.load(desc + 6, 1)?,
        1,
        "wrong DSP channel polarity"
    );
    assert_eq!(
        cpu.memory.load(0x1183_5b50 + 0x38, 1)?,
        1,
        "shared filter not selected"
    );
    assert_eq!(
        cpu.memory.load(0x1183_5b50 + 0x208, 2)?,
        90,
        "wrong shared filter history"
    );
    assert_eq!(
        cpu.memory.load(0x1183_5b50 + 0x218, 2)?,
        2,
        "wrong shared filter taps"
    );
    assert_eq!(
        cpu.memory.load(0x1183_5b50 + 0x248, 1)?,
        1,
        "shared filter not ready"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn channel_reset_rebuilds_coefficients_and_histories_for_carrier_change()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut cpu, desc) = channel_reset_entry()?;
    let before = cpu.clone();
    for (pc, bits, header, short, parallel) in [
        (0x1180_5b40, 0x25f7, 0xe7a0_0b63, true, true),
        (0x1180_5cb8, 0x020c_1fda, 0, false, true),
        (0x1180_5f26, 0x0c66, 0xe440_0808, true, true),
        (0x1180_6260, 0x062c_c234, 0, false, true),
    ] {
        let op = fetch(&cpu.memory.bytes, pc)?;
        assert_eq!(op.bits, bits, "instruction bits at {pc:#010x}");
        assert_eq!(op.header, header, "instruction header at {pc:#010x}");
        assert_eq!(op.short, short, "short flag at {pc:#010x}");
        assert_eq!(op.parallel, parallel, "parallel flag at {pc:#010x}");
    }
    cpu.memory.store(desc, 4, 0x01ff_0006)?;
    cpu.channel_resets()?;
    assert_eq!(cpu.pc, 0x1180_633c, "wrong DSP reset return");
    assert_eq!(cpu.regs.read(false, 11)?, desc, "lost DSP channel pointer");
    assert_eq!(word(&cpu.memory, desc)?, 0, "unconsumed DSP reset flags");
    assert_eq!(
        cpu.memory.load(desc + 6, 1)?,
        1,
        "wrong DSP channel polarity"
    );
    assert_eq!(
        cpu.memory.load(0x1183_5b50 + 0x38, 1)?,
        1,
        "shared filter not selected"
    );
    assert_eq!(
        cpu.memory.load(0x1183_5b50 + 0x248, 1)?,
        1,
        "shared filter not ready"
    );

    // Exact flag combinations only: extra or missing high bits and
    // unsupported low-bit combinations must not take this path.
    for flags in [
        0x01ff_0001,
        0x01ff_0003,
        0x01ff_0005,
        0x01ff_0007,
        0x01ff_000a,
        0x01ff_000b,
        0x01ff_000d,
        0x01ff_000e,
        0x01fe_0006,
    ] {
        let mut bad = before.clone();
        bad.memory.store(desc, 4, flags)?;
        assert!(
            bad.channel_resets().is_err(),
            "accepted DSP reset flags {flags:#010x}"
        );
    }

    // The descriptor channel byte, call headers and history header are
    // part of the observed path. Corrupting each must fail.
    let mut bad = before.clone();
    bad.memory.store(desc, 4, 0x01ff_0006)?;
    bad.memory.store(desc + 4, 1, 1)?;
    assert!(
        bad.channel_resets().is_err(),
        "accepted wrong DSP reset descriptor"
    );

    let mut bad = before.clone();
    bad.memory.store(desc, 4, 0x01ff_0006)?;
    bad.memory.store(0x1180_5cbc, 4, 0xe000_0000)?;
    assert!(
        bad.channel_resets().is_err(),
        "accepted wrong DSP coefficient call header"
    );

    let mut bad = before.clone();
    bad.memory.store(desc, 4, 0x01ff_0006)?;
    bad.memory.store(0x1180_5f3c, 4, 0xe440_0800)?;
    assert!(
        bad.channel_resets().is_err(),
        "accepted wrong DSP history reset header"
    );

    let mut bad = before;
    bad.memory.store(desc, 4, 0x01ff_0006)?;
    bad.memory.store(0x1180_627c, 4, 0xe000_0000)?;
    assert!(
        bad.channel_resets().is_err(),
        "accepted wrong DSP filter call header"
    );
    Ok(())
}
