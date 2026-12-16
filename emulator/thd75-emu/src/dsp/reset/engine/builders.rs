// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Run mailbox header builders in isolation. The synthetic caller and
//! mailbox seeds never enter the CPU that executes the startup path.

use super::{Cpu, Trace};
use anyhow::{Context as _, Result, bail, ensure};

// V1.03 leaf entry points. Keys identify the message the ARM peer
// expects. Inspect reports what the loaded routine actually wrote.
const BUILDERS: [((u8, u8), u32); 13] = [
    ((0, 0x80), 0x8000_55e0),
    ((0, 0x90), 0x8000_5b20),
    ((0, 0x92), 0x8000_5b60),
    ((1, 0x90), 0x8000_5560),
    ((3, 0x91), 0x8000_6760),
    ((4, 0x90), 0x8000_6560),
    ((5, 0x90), 0x8000_66a0),
    ((4, 0xa0), 0x8000_60a0),
    ((5, 0xa0), 0x8000_60e0),
    ((4, 0xa2), 0x8000_5ce0),
    ((5, 0xa2), 0x8000_5d20),
    ((4, 0xa4), 0x8000_5e60),
    ((5, 0xa4), 0x8000_5ea0),
];
pub(super) const MAILBOX: u32 = 0x8000_0080;
const RETURN: u32 = 0xffff_fffc;
// Distinct upper nibbles also catch loading the flags from a neighboring byte.
const SEED: u32 = 0xc369_3ca5;

#[derive(Debug, PartialEq, Eq)]
pub(in crate::dsp) struct Header {
    pub(in crate::dsp) pc: u32,
    pub(in crate::dsp) group: u8,
    pub(in crate::dsp) command: u8,
    pub(in crate::dsp) length: u8,
}

fn offset(pc: u32) -> Result<usize> {
    let [_, (base, start, size), _] = crate::dsp::COPIES;
    let relative = usize::try_from(u64::from(pc).checked_sub(base).context("bad builder PC")?)?;
    ensure!(relative <= size - 64, "builder outside shared RAM");
    Ok(usize::try_from(start)? + relative)
}

// The only inputs are a leaf's own 64 bytes and the mailbox seed.
// Keep other firmware bytes out of the isolated invocation.
fn run(code: &[u8; 64], pc: u32, seed: u32) -> Result<Header> {
    let mut cpu = Cpu::start(&[], &Trace::default())?;
    cpu.memory.bytes = vec![0; offset(pc)?];
    cpu.memory.bytes.extend_from_slice(code);
    cpu.mailbox_only = true;
    cpu.pc = pc;
    cpu.regs.write(true, 3, RETURN)?;
    cpu.memory.store(MAILBOX, 4, u64::from(seed))?;
    cpu.memory.changes.clear();

    // Each leaf fits in two fetch packets. Let issue retire the B3
    // branch so a final store in a delay slot is still observable.
    for _ in 0..16 {
        if cpu.pc == RETURN {
            break;
        }
        ensure!(
            (pc..pc + 64).contains(&cpu.pc),
            "left builder before return"
        );
        let before = cpu.memory.changes.len();
        cpu.issue()?;
        // The byte trace alone would accept a halfword store at +0
        // in place of the two independent stores to +0 and +1.
        ensure!(
            cpu.memory.changes.len() <= before + 1,
            "expected separate STB packets"
        );
    }
    cpu.retire()?;
    ensure!(
        cpu.pc == RETURN
            && cpu.regs.read(true, 3)? == RETURN
            && cpu.loads.is_empty()
            && cpu.branches.is_empty(),
        "builder did not return cleanly"
    );
    let &[(MAILBOX, flags), (second, command), (fourth, length)] = cpu.memory.changes.as_slice()
    else {
        bail!("unexpected builder stores");
    };
    ensure!(
        second == MAILBOX + 1 && fourth == MAILBOX + 3 && u32::from(flags) & 0xf0 == seed & 0xf0,
        "builder changed reserved header bits or bytes"
    );
    Ok(Header {
        pc,
        group: flags & 15,
        command,
        length,
    })
}

fn probe(code: &[u8; 64], pc: u32) -> Result<Header> {
    let execute = |seed| run(code, pc, seed).with_context(|| format!("DSP builder at {pc:#010x}"));
    let header = execute(SEED)?;
    ensure!(
        header == execute(!SEED)?,
        "seed-dependent DSP header at {pc:#010x}"
    );
    Ok(header)
}

pub(in crate::dsp::reset) fn inspect(data: &[u8]) -> Result<Vec<Header>> {
    BUILDERS
        .into_iter()
        .map(|(_, pc)| {
            let code = crate::dsp::field(data, offset(pc)?)?;
            probe(&code, pc)
        })
        .collect()
}

// Read the code from the immutable section mapped for this ARM guest.
// No ARM state changes until the caller accepts the entire header.
pub(crate) fn runtime_header(
    cpu: &crate::machine::Cpu<'_>,
    group: u8,
    command: u8,
    length: usize,
) -> Result<[u8; 3]> {
    let (_, pc) = BUILDERS
        .into_iter()
        .find(|&(key, _)| key == (group, command))
        .context("missing DSP header builder")?;
    let mut code = [0; 64];
    cpu.mem_read(crate::devices::DSP + u64::try_from(offset(pc)?)?, &mut code)?;
    // Repeat with this receiver's idle bytes. Two test patterns alone
    // cannot rule out a patched instruction conditional on the old flag.
    let mut current = [0; 4];
    cpu.mem_read(u64::from(MAILBOX), &mut current)?;
    let header = checked_header(&code, pc, current)?;
    ensure!(
        (header.group, header.command, usize::from(header.length)) == (group, command, length),
        "incompatible DSP header at {pc:#010x} for group {group} command {command:#04x} length {length}"
    );
    Ok([header.group, header.command, header.length])
}

fn checked_header(code: &[u8; 64], pc: u32, current: [u8; 4]) -> Result<Header> {
    ensure!(current[0] & 0xf0 == 0, "DSP header flags still set");
    let expected = probe(code, pc)?;
    let header = run(code, pc, u32::from_le_bytes(current))?;
    ensure!(
        header == expected,
        "mailbox-dependent DSP header at {pc:#010x}"
    );
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::memory::Memory;

    const fn immediate(reg: u32, value: u32) -> u32 {
        (reg << 23) | (value << 7) | 0x28
    }

    const fn store(reg: u32, offset: u32) -> u32 {
        (reg << 23) | (3 << 18) | (offset << 13) | 0x234
    }

    // Synthetic wide-only leaves. Both command and length stores are
    // deliberately placed after the branch, in separate delay slots.
    fn fixture() -> Result<Memory> {
        let mut image = Memory {
            bytes: vec![0; 0x4_6800],
            changes: Vec::new(),
        };
        for (command, (_, pc)) in (0x81..).zip(BUILDERS) {
            let words = [
                immediate(3, 0x80),
                immediate(3, 0x8000) | 0x40,
                (4 << 23) | (3 << 18) | 0x214, // LDBU *A3,A4
                immediate(6, command),
                immediate(7, 12),
                1 << 13,                                    // NOP 2
                (4 << 23) | (4 << 18) | (16 << 13) | 0xf58, // AND -16,A4,A4
                (4 << 23) | (4 << 18) | (9 << 13) | 0xfd8,  // OR 9,A4,A4
                store(4, 0),
                (3 << 18) | 0x362, // B B3
                store(6, 1),
                store(7, 3),
                2 << 13, // NOP 3
            ];
            for (address, value) in (pc..).step_by(4).zip(words) {
                image.store(address, 4, u64::from(value))?;
            }
        }
        Ok(image)
    }

    #[test]
    fn headers_follow_guest_constants_including_return_delay_slots() -> Result<()> {
        let mut image = fixture()?;
        image.store(MAILBOX, 4, 0xdead_beef)?;
        let headers = inspect(&image.bytes)?;
        assert_eq!(headers.len(), BUILDERS.len());
        for ((command, (_, pc)), header) in (0x81..).zip(BUILDERS).zip(headers) {
            assert_eq!(
                header,
                Header {
                    pc,
                    group: 9,
                    command,
                    length: 12
                }
            );
        }
        assert_eq!(image.load(MAILBOX, 4)?, 0xdead_beef);
        Ok(())
    }

    #[test]
    fn receiver_checks_its_own_idle_header_before_publication() -> Result<()> {
        let [(_, pc), ..] = BUILDERS;
        let mut image = fixture()?;
        // Insert CMPEQ 0,A4,A0 and [A0] MVK 0,A6 before the AND.
        // Neither diagnostic pattern has a zero first byte.
        for slot in (6..=12).rev() {
            let from = pc + 4 * slot;
            image.store(from + 8, 4, image.load(from, 4)?)?;
        }
        image.store(pc + 24, 4, (4 << 18) | 0xa58)?;
        image.store(pc + 28, 4, u64::from(immediate(6, 0) | 0xc000_0000))?;
        let code = crate::dsp::field(&image.bytes, offset(pc)?)?;
        assert_eq!(checked_header(&code, pc, [1, 0, 0, 0])?.command, 0x81);
        assert!(checked_header(&code, pc, [0; 4]).is_err());
        assert!(checked_header(&code, pc, [0x10, 0, 0, 0]).is_err());
        Ok(())
    }

    #[test]
    fn malformed_stores_and_unfinished_calls_cannot_publish_headers() -> Result<()> {
        let [(_, pc), ..] = BUILDERS;
        for (slot, replacement) in [
            (2, (4 << 23) | (3 << 18) | (4 << 13) | 0x214), // outside header
            (2, (4 << 23) | (3 << 18) | (1 << 13) | 0x214), // wrong flag source
            (6, 0),                                         // group still depends on the seed
            (6, immediate(4, 0xa0)),                        // only one seed preserves its high bits
            (9, 0),                                         // no return
            (9, (2 << 18) | 0x362),                         // B B2
            (10, 0),                                        // missing command
            (10, store(6, 2)),                              // reserved byte
            (11, store(7, 1)),                              // duplicate command
            (12, store(7, 3)),                              // extra write
        ] {
            let mut image = fixture()?;
            image.store(pc + slot * 4, 4, u64::from(replacement))?;
            assert!(
                inspect(&image.bytes).is_err(),
                "accepted slot {slot}={replacement:#x}"
            );
        }
        let mut image = fixture()?;
        image.store(pc + 8 * 4, 4, u64::from(store(4, 0) + 0x20))?; // STH
        image.store(pc + 10 * 4, 4, 0)?;
        assert!(inspect(&image.bytes).is_err(), "accepted a halfword store");
        Ok(())
    }
}
