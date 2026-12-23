// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! SPLOOP setup packet boundaries.

use super::Cpu;
use crate::dsp::reset::{
    packet::{BASE, fetch},
    prefix::Trace,
};
use anyhow::{Context as _, Result};

// Eight compact operations occupy four words; the header marks each
// slot short and supplies the parallel bits for all eight halves.
fn cpu(parallel: u32) -> Result<Cpu> {
    let mut words = [0x0c6e_0c6e; 8];
    words[0] = 0x0c6e_0c66;
    words[7] = 0xe1e0_0000 | parallel;
    let image: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    Cpu::start(
        &image,
        &Trace {
            target: BASE,
            ..Trace::default()
        },
    )
}

fn sploop_cpu(marker: u32, header: u32) -> Result<Cpu> {
    let mut words = [0x0c6e_0c6e; 8];
    words[0] = (0xdb6f << 16) | marker;
    words[7] = header;
    let image: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    Cpu::start(
        &image,
        &Trace {
            target: BASE,
            ..Trace::default()
        },
    )
}

fn branch_cpu(op: u32, header: u32) -> Result<Cpu> {
    let mut words = [0_u32; 8];
    words[0] = (0x0c6e << 16) | op;
    words[1] = 0x0c6e_0c6e;
    words[2] = 0x0c6e_0c6e;
    words[3] = 0x0c6e_0c6e;
    words[7] = header;
    let image: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    Cpu::start(
        &image,
        &Trace {
            target: BASE,
            ..Trace::default()
        },
    )
}

const fn sbs7(n3: u32, scst7: u32, bank: bool) -> u32 {
    (n3 << 13) | ((scst7 & 0x7f) << 6) | 0x0a | if bank { 1 } else { 0 }
}

const fn sbu8(ucst8: u32, bank: bool) -> u32 {
    (0b11 << 14) | ((ucst8 & 0xff) << 6) | 0x0a | if bank { 1 } else { 0 }
}

const fn sbs7c(n3: u32, scst7: u32, invert: bool, bank: bool) -> u32 {
    (n3 << 13)
        | ((scst7 & 0x7f) << 6)
        | 0x2a
        | if invert { 0x10 } else { 0 }
        | if bank { 1 } else { 0 }
}

const fn sbu8c(ucst8: u32, invert: bool, bank: bool) -> u32 {
    (0b11 << 14)
        | ((ucst8 & 0xff) << 6)
        | 0x2a
        | if invert { 0x10 } else { 0 }
        | if bank { 1 } else { 0 }
}

#[test]
fn sploop_setup_ends_a_non_parallel_packet_after_itself() -> Result<(), Box<dyn std::error::Error>>
{
    let cpu = cpu(0)?;
    let insn = fetch(&cpu.memory.bytes, BASE)?;
    assert!(!insn.parallel, "SPLOOP setup must be non-parallel");
    assert_eq!(cpu.packet_end(insn)?, BASE + 2);
    Ok(())
}

#[test]
fn sploop_setup_skips_parallel_operations_to_the_packet_end()
-> Result<(), Box<dyn std::error::Error>> {
    let cpu = cpu(0x01)?;
    let insn = fetch(&cpu.memory.bytes, BASE)?;
    assert!(insn.parallel, "SPLOOP setup must be parallel");
    assert_eq!(cpu.packet_end(insn)?, BASE + 4);
    Ok(())
}

#[test]
fn sploop_setup_accepts_the_eighth_operation_as_the_packet_end()
-> Result<(), Box<dyn std::error::Error>> {
    let cpu = cpu(0x7f)?;
    let insn = fetch(&cpu.memory.bytes, BASE)?;
    assert_eq!(cpu.packet_end(insn)?, BASE + 16);
    Ok(())
}

#[test]
fn sploop_setup_rejects_eight_parallel_operations() -> Result<(), Box<dyn std::error::Error>> {
    let cpu = cpu(0xff)?;
    let insn = fetch(&cpu.memory.bytes, BASE)?;
    let error = cpu
        .packet_end(insn)
        .err()
        .context("accepted an all-parallel execute packet")?;
    assert!(
        error.to_string().contains("too long"),
        "unexpected packet error: {error}"
    );
    Ok(())
}

#[test]
fn sploopd_marker_sets_loop_start_for_all_intervals_and_rs()
-> Result<(), Box<dyn std::error::Error>> {
    // Figure H-5: bit 0 selects SPLOOPD, bit 14 and bits 9..7 hold ii-1.
    for marker in [0x0c66_u32, 0x0c67, 0x0ce6, 0x0ce7, 0x4c66, 0x4ce7] {
        for rs in [0_u32, 0x8_0000] {
            let header = 0xe1e0_0001 | rs;
            let mut cpu = sploop_cpu(marker, header)?;
            let insn = fetch(&cpu.memory.bytes, BASE)?;
            assert!(insn.short, "marker {marker:#06x} must be compact");
            assert!(insn.parallel, "marker {marker:#06x} must be parallel");
            assert_eq!(insn.bits, marker, "wrong marker bits");
            assert_eq!(
                cpu.packet_end(insn)?,
                BASE + 4,
                "wrong SPLOOP packet end for {marker:#06x}"
            );
            cpu.compact(insn)?;
            assert_eq!(
                cpu.loop_start,
                Some(BASE + 4),
                "marker {marker:#06x} rs {rs:#x} did not start the loop"
            );
            assert_eq!(cpu.wait, 0, "marker {marker:#06x} set a wait");
            assert_eq!(cpu.progress.compact, 1, "marker {marker:#06x} not counted");
        }
    }
    Ok(())
}

#[test]
fn nop_is_not_a_sploop_marker() -> Result<(), Box<dyn std::error::Error>> {
    let mut cpu = sploop_cpu(0x0c6e, 0xe1e0_0000)?;
    let insn = fetch(&cpu.memory.bytes, BASE)?;
    assert!(!insn.parallel, "NOP must be non-parallel");
    cpu.compact(insn)?;
    assert_eq!(cpu.loop_start, None, "NOP started a loop");
    assert_eq!(cpu.wait, 0, "NOP set a wait");
    Ok(())
}

#[test]
fn sbs7_branches_with_signed_offset_and_n3_delay() -> Result<(), Box<dyn std::error::Error>> {
    let header = 0xe1e0_8000; // layout 0x0f, BR=1
    let forward = BASE + 32;
    let backward = BASE.wrapping_sub(2);

    // N3=0: five delay-slot packets before the target.
    let mut cpu = branch_cpu(sbs7(0, 16, false), header)?;
    cpu.issue()?;
    assert_eq!(cpu.wait, 0, "N3=0 wait");
    for _ in 1..5 {
        cpu.issue()?;
    }
    assert_eq!(cpu.pc, BASE + 10, "N3=0 branched too early");
    cpu.issue()?;
    assert_eq!(cpu.pc, forward, "N3=0 did not reach the target");

    // N3=2: two inserted NOP cycles shorten the remaining delay slots.
    let mut cpu = branch_cpu(sbs7(2, 16, false), header)?;
    cpu.issue()?;
    assert_eq!(cpu.wait, 2, "N3=2 wait");
    for _ in 1..3 {
        cpu.issue()?;
    }
    assert_eq!(cpu.pc, BASE + 6, "N3=2 branched too early");
    cpu.issue()?;
    assert_eq!(cpu.pc, forward, "N3=2 did not reach the target");

    // N3=5: the branch matures with the BNOP packet.
    let mut cpu = branch_cpu(sbs7(5, 16, false), header)?;
    cpu.issue()?;
    assert_eq!(cpu.wait, 5, "N3=5 wait");
    assert_eq!(cpu.pc, forward, "N3=5 did not branch immediately");

    // Negative scst7 is sign extended.
    let mut cpu = branch_cpu(sbs7(0, 0x7f, false), header)?;
    for _ in 0..5 {
        cpu.issue()?;
    }
    assert_eq!(cpu.pc, BASE + 10, "backward branch taken too early");
    cpu.issue()?;
    assert_eq!(cpu.pc, backward, "backward branch target");
    Ok(())
}

#[test]
fn sbs7_branch_accepts_high_register_header() -> Result<(), Box<dyn std::error::Error>> {
    let header = 0xe1e8_8000; // layout 0x0f, RS=1, BR=1
    let mut cpu = branch_cpu(sbs7(0, 16, true), header)?;
    for _ in 0..6 {
        cpu.issue()?;
    }
    assert_eq!(cpu.pc, BASE + 32, "RS branch target");
    Ok(())
}

#[test]
fn bnop_neighbors_use_unsigned_offsets_and_predicates() -> Result<(), Box<dyn std::error::Error>> {
    let header = 0xe1e0_8000;
    let target = BASE + 32;

    // F-18 Sbu8: unsigned byte offset and N3=5.
    let mut cpu = branch_cpu(sbu8(16, false), header)?;
    cpu.issue()?;
    assert_eq!(cpu.wait, 5, "Sbu8 wait");
    assert_eq!(cpu.pc, target, "Sbu8 target");

    // F-20 Sbs7c and F-21 Sbu8c: predicate side and inversion.
    for (invert, bank, active) in [
        (false, false, true),
        (false, false, false),
        (true, false, true),
        (true, false, false),
        (false, true, true),
        (false, true, false),
        (true, true, true),
        (true, true, false),
    ] {
        let predicate = if invert {
            u32::from(!active)
        } else {
            u32::from(active)
        };
        let mut cpu = branch_cpu(sbu8c(16, invert, bank), header)?;
        cpu.regs.write(bank, 0, predicate)?;
        cpu.issue()?;
        assert_eq!(cpu.wait, 5, "Sbu8c wait");
        let expected = if active { target } else { BASE + 2 };
        assert_eq!(
            cpu.pc, expected,
            "Sbu8c invert {invert} bank {bank} active {active}"
        );

        let mut cpu = branch_cpu(sbs7c(0, 16, invert, bank), header)?;
        cpu.regs.write(bank, 0, predicate)?;
        for _ in 0..6 {
            cpu.issue()?;
        }
        let expected = if active { target } else { BASE + 12 };
        assert_eq!(
            cpu.pc, expected,
            "Sbs7c invert {invert} bank {bank} active {active}"
        );
    }
    Ok(())
}

#[test]
fn bnop_requires_the_branch_expansion_flag() -> Result<(), Box<dyn std::error::Error>> {
    let header = 0xe1e0_0000; // BR=0
    // Offset zero keeps bit 10 clear, so with BR=0 this is S3
    // ADD A0,A0,A0 (SPRUFE8B Figure F-22), not a branch.
    let mut cpu = branch_cpu(sbs7(0, 0, false), header)?;
    cpu.regs.write(false, 0, 5)?;
    cpu.issue()?;
    assert_eq!(cpu.regs.read(false, 0)?, 10, "BR=0 S3 ADD A0,A0,A0");
    assert_eq!(cpu.pc, BASE + 2, "BR=0 branched");

    // With BR=1 the same opcode is Sbs7 BNOP .S1 0, N3=0.
    let header = 0xe1e0_8000; // BR=1
    let mut cpu = branch_cpu(sbs7(0, 0, false), header)?;
    cpu.issue()?;
    assert_eq!(cpu.wait, 0, "Sbs7 N3=0 wait");
    for _ in 0..5 {
        cpu.issue()?;
    }
    assert_eq!(cpu.pc, BASE, "BR=1 Sbs7 branch target");
    Ok(())
}
