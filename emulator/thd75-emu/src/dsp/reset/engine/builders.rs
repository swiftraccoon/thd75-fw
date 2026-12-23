// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Run mailbox header builders in isolation. The synthetic caller and
//! mailbox seeds never enter the CPU that executes the startup path.

use super::{Cpu, Trace};
use anyhow::{Context as _, Result, bail, ensure};

#[derive(Clone, Copy)]
struct Builder {
    group: u8,
    command: u8,
    pc: u32,
}

// V1.03 leaf entry points. The group and command identify the message
// the ARM peer expects; inspect reports what the loaded routine wrote.
const BUILDERS: [Builder; 17] = [
    Builder {
        group: 0,
        command: 0x80,
        pc: 0x8000_55e0,
    },
    Builder {
        group: 0,
        command: 0x90,
        pc: 0x8000_5b20,
    },
    Builder {
        group: 0,
        command: 0x92,
        pc: 0x8000_5b60,
    },
    Builder {
        group: 1,
        command: 0x90,
        pc: 0x8000_5560,
    },
    Builder {
        group: 1,
        command: 0xa0,
        pc: 0x8000_6820,
    },
    Builder {
        group: 1,
        command: 0x92,
        pc: 0x8000_6860,
    },
    Builder {
        group: 3,
        command: 0x91,
        pc: 0x8000_6760,
    },
    Builder {
        group: 4,
        command: 0x90,
        pc: 0x8000_6560,
    },
    Builder {
        group: 5,
        command: 0x90,
        pc: 0x8000_66a0,
    },
    Builder {
        group: 4,
        command: 0xa0,
        pc: 0x8000_60a0,
    },
    Builder {
        group: 5,
        command: 0xa0,
        pc: 0x8000_60e0,
    },
    Builder {
        group: 4,
        command: 0xa2,
        pc: 0x8000_5ce0,
    },
    Builder {
        group: 5,
        command: 0xa2,
        pc: 0x8000_5d20,
    },
    Builder {
        group: 4,
        command: 0xa4,
        pc: 0x8000_5e60,
    },
    Builder {
        group: 5,
        command: 0xa4,
        pc: 0x8000_5ea0,
    },
    Builder {
        group: 4,
        command: 0xac,
        pc: 0x8000_6020,
    },
    Builder {
        group: 5,
        command: 0xac,
        pc: 0x8000_6060,
    },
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
        .map(|builder| {
            let code = crate::dsp::field(data, offset(builder.pc)?)?;
            probe(&code, builder.pc)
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
    let pc = BUILDERS
        .into_iter()
        .find(|builder| (builder.group, builder.command) == (group, command))
        .context("missing DSP header builder")?
        .pc;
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
            bytes: vec![0; 0x4_6900],
            changes: Vec::new(),
        };
        for (command, builder) in (0x81..).zip(BUILDERS) {
            let pc = builder.pc;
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
    fn headers_follow_guest_constants_including_return_delay_slots()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut image = fixture()?;
        image.store(MAILBOX, 4, 0xdead_beef)?;
        let headers = inspect(&image.bytes)?;
        assert_eq!(headers.len(), BUILDERS.len());
        for ((command, builder), header) in (0x81..).zip(BUILDERS).zip(headers) {
            assert_eq!(
                header,
                Header {
                    pc: builder.pc,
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
    fn receiver_checks_its_own_idle_header_before_publication()
    -> Result<(), Box<dyn std::error::Error>> {
        let [builder, ..] = BUILDERS;
        let pc = builder.pc;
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
    fn malformed_stores_and_unfinished_calls_cannot_publish_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let [builder, ..] = BUILDERS;
        let pc = builder.pc;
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

#[test]
#[ignore = "requires local V1.03 sections"]
fn live_broadcast_and_mode_change_headers() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(
        std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
    );
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    for (pc, group, command, length) in [
        (0x8000_6860, 1, 0x92, 1),
        (0x8000_5be0, 4, 0xa7, 2),
        (0x8000_5c20, 5, 0xa7, 2),
        (0x8000_5c60, 4, 0xad, 0),
        (0x8000_5ca0, 5, 0xad, 0),
    ] {
        let start = offset(pc)?;
        let code = data.get(start..start + 64).context("short DSP builder")?;
        assert_eq!(
            probe(code.try_into()?, pc)?,
            Header {
                pc,
                group,
                command,
                length
            }
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dv_notification_builders_write_group_command_and_length()
-> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(
        std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
    );
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    for (target, group, source, copy, other_copy) in [
        (0x8000_3e40, 4, 0x1182_a218, 0x8000_0d20, 0x8000_1120),
        (0x8000_3ec0, 5, 0x1182_a390, 0x8000_1120, 0x8000_0d20),
    ] {
        for seed in [0_u8, 0x30] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target,
                    link: 0x1180_f7b8,
                    stack: 0x1183_8218,
                    dp: 0x1183_eb20,
                    ..Trace::default()
                },
            )?;
            // Entry registers observed at the live builder call.
            cpu.regs.write(false, 3, 0x8000_97e4)?;
            cpu.regs.write(false, 4, 1)?;
            cpu.regs.write(false, 5, target)?;
            cpu.regs.write(false, 6, 0x1182_9d0c)?;
            cpu.regs.write(true, 4, 0x8000_97d4)?;
            cpu.regs.write(true, 5, 3)?;
            cpu.regs.write(true, 6, 0)?;
            cpu.memory.store(0x8000_0080, 4, u64::from(seed))?;
            let values = [0x1122_u16, 0x3344, 0x5566, 0x7788];
            for (offset, value) in (0..8).step_by(2).zip(values) {
                cpu.memory.store(source + offset, 2, u64::from(value))?;
            }
            cpu.memory.store(other_copy, 8, u64::MAX)?;
            cpu.memory.changes.clear();
            cpu.until(0x1180_f7b8)?;
            assert_eq!(cpu.pc, 0x1180_f7b8);
            assert_eq!(
                cpu.memory.load(0x8000_0080, 4)?,
                u64::from(u32::from_le_bytes([seed | group, 0xaa, 0, 1])),
                "builder {target:#010x} seed {seed:#x}"
            );
            for (offset, value) in (0..8).step_by(2).zip(values) {
                assert_eq!(
                    cpu.memory.load(copy + offset, 2)?,
                    u64::from(value),
                    "builder {target:#010x} copy offset {offset}"
                );
            }
            assert_eq!(
                cpu.memory.load(other_copy, 8)?,
                u64::MAX,
                "builder {target:#010x} wrote the other band's copy"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dv_frame_sync_builder_writes_group_command_and_length() -> Result<(), Box<dyn std::error::Error>>
{
    let path = std::path::PathBuf::from(
        std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
    );
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    for (pc, group) in [(0x8000_6020, 4), (0x8000_6060, 5)] {
        let start = offset(pc)?;
        let code = data.get(start..start + 64).context("short DSP builder")?;
        assert_eq!(
            probe(code.try_into()?, pc)?,
            Header {
                pc,
                group,
                command: 0xac,
                length: 0,
            }
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dv_mode_two_builder_writes_group_command_and_length() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(
        std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
    );
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    for (pc, group) in [(0x8000_60a0, 4), (0x8000_60e0, 5)] {
        let start = offset(pc)?;
        let code = data.get(start..start + 64).context("short DSP builder")?;
        assert_eq!(
            probe(code.try_into()?, pc)?,
            Header {
                pc,
                group,
                command: 0xa0,
                length: 1,
            }
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn group_five_builders_mirror_group_four_instructions() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(
        std::env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?,
    );
    let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
    let cases: [(u32, u32, &[usize]); 3] = [
        (0x8000_3e40, 0x8000_3ec0, &[0, 12]),
        (0x8000_6020, 0x8000_6060, &[24]),
        (0x8000_60a0, 0x8000_60e0, &[24]),
    ];
    for (first, second, expected) in cases {
        let first_start = offset(first)?;
        let second_start = offset(second)?;
        let first_code = data
            .get(first_start..first_start + 64)
            .context("short group 4 builder")?;
        let second_code = data
            .get(second_start..second_start + 64)
            .context("short group 5 builder")?;
        let mut differences = Vec::new();
        for (index, (left, right)) in first_code
            .as_chunks::<4>()
            .0
            .iter()
            .zip(second_code.as_chunks::<4>().0)
            .enumerate()
        {
            if left != right {
                differences.push(index * 4);
            }
        }
        assert_eq!(
            differences.as_slice(),
            expected,
            "group 4 builder {first:#010x} and group 5 builder {second:#010x}"
        );
    }
    Ok(())
}
