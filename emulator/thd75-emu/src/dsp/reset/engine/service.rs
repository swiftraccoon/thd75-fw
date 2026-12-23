// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Separate two questions. Does the startup task queue a message and
//! get control back? What happens if the service call at 0x11814c18
//! runs with that queue? The second experiment supplies only the PC.

use super::{
    Cpu,
    builders::MAILBOX,
    post::{Post, ROWS, ring_index, word},
    tasks,
};
use anyhow::{Context as _, Result, ensure};

mod dstar;

const SERVICE_CALL: u32 = 0x1181_4c18;
const SEQUENCE: u32 = 0x8000_98a0;
const READY_FLAG: u32 = crate::dsp::reset::memory::RESOURCE_STATUS;
const NEXT_WAIT: u32 = 0x1180_f46c;
// The DV notification builders at 0x80003e40 (band A) and 0x80003ec0
// (band B) copy eight bytes from their L2 source to shared RAM before
// writing the mailbox header. The copy is part of the guest routine, not
// a stray store: it runs four LDHU/STH pairs independent of B15 and the
// incoming flag nibble.
const DV_COPY_BYTES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyKind {
    None,
    Dstar { source: u32, dest: u32 },
    Dv { source: u32, dest: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Builder {
    pc: u32,
    group: u8,
    command: u8,
    length: u8,
    copy: CopyKind,
}

// Every V1.03 mailbox header builder that can reach publication. The
// group is the low nibble; the incoming flags supply the high nibble.
// Copy builders write their source bytes before the three header stores.
const BUILDERS: &[Builder] = &[
    Builder {
        pc: 0x8000_55e0,
        group: 0,
        command: 0x80,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5b20,
        group: 0,
        command: 0x90,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5b60,
        group: 0,
        command: 0x92,
        length: 2,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5560,
        group: 1,
        command: 0x90,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6820,
        group: 1,
        command: 0xa0,
        length: 2,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6860,
        group: 1,
        command: 0x92,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6760,
        group: 3,
        command: 0x91,
        length: 4,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6560,
        group: 4,
        command: 0x90,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_66a0,
        group: 5,
        command: 0x90,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5be0,
        group: 4,
        command: 0xa7,
        length: 2,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5c20,
        group: 5,
        command: 0xa7,
        length: 2,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5c60,
        group: 4,
        command: 0xad,
        length: 0,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5ca0,
        group: 5,
        command: 0xad,
        length: 0,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_60a0,
        group: 4,
        command: 0xa0,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_60e0,
        group: 5,
        command: 0xa0,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5ce0,
        group: 4,
        command: 0xa2,
        length: 0,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5d20,
        group: 5,
        command: 0xa2,
        length: 0,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5e60,
        group: 4,
        command: 0xa4,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5ea0,
        group: 5,
        command: 0xa4,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6020,
        group: 4,
        command: 0xac,
        length: 0,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6060,
        group: 5,
        command: 0xac,
        length: 0,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6320,
        group: 1,
        command: 0x95,
        length: 2,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_6360,
        group: 1,
        command: 0x94,
        length: 2,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_3d40,
        group: 4,
        command: 0xa4,
        length: 1,
        copy: CopyKind::Dstar {
            source: 0x1182_a108,
            dest: 0x8000_0c10,
        },
    },
    Builder {
        pc: 0x8000_3dc0,
        group: 5,
        command: 0xa4,
        length: 1,
        copy: CopyKind::Dstar {
            source: 0x1182_a280,
            dest: 0x8000_1010,
        },
    },
    Builder {
        pc: 0x8000_3e40,
        group: 4,
        command: 0xaa,
        length: 1,
        copy: CopyKind::Dv {
            source: 0x1182_a218,
            dest: 0x8000_0d20,
        },
    },
    Builder {
        pc: 0x8000_3ec0,
        group: 5,
        command: 0xaa,
        length: 1,
        copy: CopyKind::Dv {
            source: 0x1182_a390,
            dest: 0x8000_1120,
        },
    },
    Builder {
        pc: 0x8000_5d60,
        group: 4,
        command: 0xaf,
        length: 1,
        copy: CopyKind::None,
    },
    Builder {
        pc: 0x8000_5da0,
        group: 5,
        command: 0xaf,
        length: 1,
        copy: CopyKind::None,
    },
];

fn builder(pc: u32) -> Option<Builder> {
    BUILDERS.iter().copied().find(|builder| builder.pc == pc)
}

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Publication {
    pub(in crate::dsp) packet: [u8; 20],
    pub(in crate::dsp) groups: u32,
    pub(in crate::dsp) ready: u8,
}

// Validate the builder's optional source copy and its exact three header
// stores. The source snapshot is empty for builders without a copy.
fn check_header(
    builder: u32,
    flags: u8,
    changes: &[(u32, u8)],
    source: &[u8],
) -> Result<(u8, u8, u8)> {
    let spec =
        self::builder(builder).with_context(|| format!("unknown DSP builder {builder:#010x}"))?;
    let copy_len = match spec.copy {
        CopyKind::None => 0,
        CopyKind::Dstar { .. } => dstar::COPY_BYTES,
        CopyKind::Dv { .. } => DV_COPY_BYTES,
    };
    ensure!(
        source.len() == copy_len,
        "wrong DSP builder source length {} for {builder:#010x}",
        source.len()
    );
    let header = match spec.copy {
        CopyKind::None => changes,
        CopyKind::Dstar { dest, .. } | CopyKind::Dv { dest, .. } => {
            let copy = changes
                .get(..copy_len)
                .context("missing DSP builder copy")?;
            for (index, (&(address, byte), expected)) in
                copy.iter().zip(source.iter().copied()).enumerate()
            {
                let offset = u32::try_from(index).context("DSP builder copy offset overflow")?;
                ensure!(
                    address == dest + offset && byte == expected,
                    "invalid DSP builder copy at {address:#010x}"
                );
            }
            changes
                .get(copy_len..)
                .context("missing DSP builder header")?
        }
    };
    let &[(MAILBOX, group), (second, command), (fourth, length)] = header else {
        anyhow::bail!("unexpected queued DSP builder stores");
    };
    ensure!(
        group == (flags & 0xf0) | spec.group
            && second == MAILBOX + 1
            && fourth == MAILBOX + 3
            && command == spec.command
            && length == spec.length,
        "invalid queued DSP header for builder {builder:#010x}"
    );
    Ok((group, command, length))
}

impl Cpu {
    pub(super) fn return_to_sender(&mut self, post: &Post) -> Result<()> {
        let active = self.progress.handoffs.last().context("missing sender")?;
        let task = self
            .progress
            .tasks
            .get(active.index)
            .context("unknown sender")?;
        let sender = task.record;
        let ready = active.ready;
        let stack = active.stack;
        self.until(0x1182_1cc0)?;
        ensure!(
            self.regs.read(false, 4)? == post.mailbox && self.regs.read(false, 6)? == u32::MAX,
            "expected another DSP receive"
        );
        self.until(0x1182_5d40)?;
        ensure!(
            self.regs.read(true, 4)? == sender + 16
                && self.memory.load(tasks::READY, 4)? == u64::from(ready),
            "DSP sender did not regain priority"
        );
        self.until(0x1182_2a48)?;
        self.until(0x8000_23b8)?;
        self.until(0xc203_5aec)?;
        ensure!(
            self.regs.read(true, 15)?.checked_add(8) == Some(stack)
                && self.memory.load(0x1183_a6e4, 4)? == u64::from(sender)
                && self.writebacks == 1
                && self.loads.is_empty()
                && self.branches.is_empty()
                && self.link.is_none()
                && self.loop_start.is_none(),
            "incomplete DSP return to DDR"
        );
        Ok(())
    }

    // Read the whole stack record, including the unused tail which
    // the type-one producer deliberately leaves in place.
    fn request_service(&mut self, post: &Post) -> Result<()> {
        self.pc = SERVICE_CALL;
        self.issue()?;
        ensure!(
            self.pc == 0x1182_9940 && self.regs.read(true, 3)? == SERVICE_CALL + 4,
            "wrong DSP service call"
        );
        self.until(0x8000_4640)?;
        let sp = self.regs.read(true, 15)?;
        let record = sp.checked_sub(28).context("DSP service stack underflow")?;
        let mut message = [0; 24];
        for (byte, address) in message.iter_mut().zip(record..) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        message[..4].copy_from_slice(&1_u32.to_le_bytes());
        message[4..8].copy_from_slice(&0x8000_69c0_u32.to_le_bytes());
        self.until(0x1182_2700)?;
        let (_, rx, ready) = self.deliver(post.mailbox, record, &message)?;
        ensure!(
            rx == post.receiver && ready == post.ready,
            "different DSP receiver on service"
        );
        self.until(0x1180_f748)?;
        self.until(0x1180_f7a4)?;
        Ok(())
    }

    fn enter_builder(&mut self, builder: u32) -> Result<()> {
        ensure!(
            self.pc == 0x1180_f7a4 && self.regs.read(false, 5)? == builder,
            "incorrect DSP ring callback"
        );
        // The indirect B through A5 has five delay slots.
        for _ in 0..6 {
            self.issue()?;
        }
        ensure!(
            self.pc == builder && self.regs.read(true, 3)? == 0x1180_f7b8,
            "missed queued DSP builder"
        );
        Ok(())
    }

    fn build_header(&mut self, builder: u32, flags: u8) -> Result<(u8, u8, u8)> {
        self.enter_builder(builder)?;
        let spec = self::builder(builder)
            .with_context(|| format!("unknown DSP builder {builder:#010x}"))?;
        let (source_address, source_len) = match spec.copy {
            CopyKind::None => (0, 0),
            CopyKind::Dstar { source, .. } => (source, dstar::COPY_BYTES),
            CopyKind::Dv { source, .. } => (source, DV_COPY_BYTES),
        };
        let mut source = [0; dstar::COPY_BYTES];
        for (byte, address) in source
            .get_mut(..source_len)
            .context("bad DSP builder source length")?
            .iter_mut()
            .zip(source_address..)
        {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        let before = self.memory.changes.len();
        self.until(0x1180_f7b8)?;
        let changes = self
            .memory
            .changes
            .get(before..)
            .context("missing DSP builder stores")?;
        check_header(
            builder,
            flags,
            changes,
            source
                .get(..source_len)
                .context("bad DSP builder source length")?,
        )
    }

    pub(super) fn service(&mut self, post: &Post) -> Result<Publication> {
        let groups = self.progress.packets;
        let changes = self.memory.changes.len();
        self.request_service(post)?;
        self.publish(post, groups, changes, 0)
    }

    // Both paths call the original ring builder. The interrupt path
    // has appended one further entry before servicing the first one.
    pub(super) fn publish(
        &mut self,
        post: &Post,
        groups: u32,
        changes: usize,
        queued: u32,
    ) -> Result<Publication> {
        self.publish_row(post, groups, changes, 0, queued)
    }

    // The interrupt receiver can publish a later row only once the ARM
    // has returned the previous header. Check both ring cursors and the
    // outstanding service token before executing the indirect branch.
    pub(super) fn publish_row(
        &mut self,
        post: &Post,
        groups: u32,
        changes: usize,
        read: u32,
        queued: u32,
    ) -> Result<Publication> {
        ensure!(
            queued < ROWS && read <= u32::MAX - (queued + 1).max(2),
            "unsupported DSP ring position"
        );
        let row = post.ring + 20 * ring_index(read);
        let builder = word(&self.memory, row)?;
        let mut data = [0; 16];
        for (byte, address) in data.iter_mut().zip(row + 4..) {
            *byte = u8::try_from(self.memory.load(address, 1)?)?;
        }
        let dp = self.regs.read(true, 14)?;
        let cursor = dp.checked_add(0x44).context("bad DSP data pointer")?;
        let written = ring_index(read + queued + 1);
        ensure!(
            dp == 0x1183_eb20
                && word(&self.memory, cursor)? == written
                && word(&self.memory, cursor + 4)? == ring_index(read)
                && word(&self.memory, cursor + 8)? == queued + 1
                && word(&self.memory, cursor + 12)? == 1
                && (read != 0 || (builder == post.builder && data == post.payload))
                && self.unconsumed.len() == usize::try_from(queued + 1)?
                && self.unconsumed.front().is_some_and(|expected| {
                    expected[..4] == builder.to_le_bytes() && expected[4..] == data
                }),
            "incorrect DSP ring before publication"
        );
        let ready = u8::try_from(self.memory.load(READY_FLAG, 1)?)?;
        let flags = u8::try_from(self.memory.load(MAILBOX, 1)?)?;
        let sequence = u8::try_from(self.memory.load(SEQUENCE, 1)?)?;
        ensure!(
            flags & 0x80 == 0
                && sequence == read.to_le_bytes()[0]
                && self.writebacks == read + 1
                && self.signals == if read == 0 { None } else { Some(2) },
            "DSP mailbox still busy or out of sequence"
        );
        let (group, command, length) = self.build_header(builder, flags)?;
        let start = self.memory.changes.len();
        self.until(0x1182_99e0)?;
        let payload = (MAILBOX + 4..).zip(data);
        let commit = [
            (MAILBOX + 2, sequence),
            (SEQUENCE, sequence.wrapping_add(1)),
            (MAILBOX, group | 0x80),
        ];
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(start)
                .take(19)
                .copied()
                .eq(payload.chain(commit))
                && self.writebacks == read + 2,
            "DSP payload or publication order mismatch"
        );
        let mut packet = [0; 20];
        packet[..4].copy_from_slice(&[group | 0x80, command, sequence, length]);
        packet[4..].copy_from_slice(&data);
        self.until(0x1180_f8a4)?;
        self.signals = Some(0);
        self.until(NEXT_WAIT)?;
        ensure!(
            self.signals == Some(2)
                && self.regs.read(true, 14)? == dp
                && word(&self.memory, cursor)? == written
                && word(&self.memory, cursor + 4)? == ring_index(read + 1)
                && self.memory.load(cursor + 8, 8)? == u64::from(queued)
                && !self
                    .memory
                    .changes
                    .iter()
                    .skip(changes)
                    .any(|&(addr, _)| addr == READY_FLAG),
            "incomplete DSP service or changed ARM ready flag"
        );
        for (addr, byte) in (MAILBOX..).zip(packet) {
            ensure!(
                self.memory.load(addr, 1)? == u64::from(byte),
                "DSP packet changed after publication"
            );
        }
        let _published = self.unconsumed.pop_front();
        Ok(Publication {
            packet,
            groups: self.progress.packets - groups,
            ready,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy_len(spec: Builder) -> usize {
        match spec.copy {
            CopyKind::None => 0,
            CopyKind::Dstar { .. } => dstar::COPY_BYTES,
            CopyKind::Dv { .. } => DV_COPY_BYTES,
        }
    }

    fn source_for(spec: Builder) -> Vec<u8> {
        (0..copy_len(spec))
            .map(|index| 0x11_u8.wrapping_add(u8::try_from(index).unwrap_or(0).wrapping_mul(7)))
            .collect()
    }

    fn changes_for(spec: Builder, source: &[u8], flags: u8) -> Vec<(u32, u8)> {
        let mut changes = Vec::new();
        match spec.copy {
            CopyKind::None => {}
            CopyKind::Dstar { dest, .. } | CopyKind::Dv { dest, .. } => {
                changes.extend((dest..).zip(source.iter().copied()));
            }
        }
        changes.push((MAILBOX, (flags & 0xf0) | spec.group));
        changes.push((MAILBOX + 1, spec.command));
        changes.push((MAILBOX + 3, spec.length));
        changes
    }

    fn replace(changes: &mut [(u32, u8)], index: usize, value: (u32, u8)) -> Result<()> {
        *changes.get_mut(index).context("missing change")? = value;
        Ok(())
    }

    #[test]
    fn builder_table_accepts_each_exact_header() -> Result<(), Box<dyn std::error::Error>> {
        for spec in BUILDERS {
            let source = source_for(*spec);
            for flags in [0, 0x30, 0x04] {
                let changes = changes_for(*spec, &source, flags);
                assert_eq!(
                    check_header(spec.pc, flags, &changes, &source)?,
                    ((flags & 0xf0) | spec.group, spec.command, spec.length),
                    "builder {:#010x} flags {flags:#x}",
                    spec.pc
                );
            }
        }
        Ok(())
    }

    #[test]
    fn builder_table_rejects_wrong_group_command_length_and_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        for spec in BUILDERS {
            let source = source_for(*spec);
            let base = changes_for(*spec, &source, 0);
            let header = copy_len(*spec);
            let mutations = [
                ("low nibble", header, (MAILBOX, spec.group ^ 1)),
                ("high nibble", header, (MAILBOX, 0x10 | spec.group)),
                ("command", header + 1, (MAILBOX + 1, spec.command ^ 1)),
                ("length", header + 2, (MAILBOX + 3, spec.length ^ 1)),
                ("second address", header + 1, (MAILBOX + 2, spec.command)),
                ("fourth address", header + 2, (MAILBOX + 2, spec.length)),
            ];
            for (what, index, replacement) in mutations {
                let mut wrong = base.clone();
                replace(&mut wrong, index, replacement)?;
                assert!(
                    check_header(spec.pc, 0, &wrong, &source).is_err(),
                    "accepted {what} for builder {:#010x}",
                    spec.pc
                );
            }
            let mut wrong = base.clone();
            assert!(
                wrong.pop().is_some(),
                "missing header store for builder {:#010x}",
                spec.pc
            );
            assert!(
                check_header(spec.pc, 0, &wrong, &source).is_err(),
                "accepted missing header store for builder {:#010x}",
                spec.pc
            );
            let mut wrong = base.clone();
            wrong.push((MAILBOX + 4, 0));
            assert!(
                check_header(spec.pc, 0, &wrong, &source).is_err(),
                "accepted extra header store for builder {:#010x}",
                spec.pc
            );
            let mut wrong = base.clone();
            wrong.insert(0, (0x8000_0d20, 0));
            assert!(
                check_header(spec.pc, 0, &wrong, &source).is_err(),
                "accepted copy side effect for builder {:#010x}",
                spec.pc
            );
            assert!(
                check_header(spec.pc, 0x10, &base, &source).is_err(),
                "accepted wrong flag nibble for builder {:#010x}",
                spec.pc
            );
            if copy_len(*spec) > 0 {
                let mut wrong = base.clone();
                let (address, byte) = *wrong.first().context("missing copy byte")?;
                replace(&mut wrong, 0, (address, byte ^ 1))?;
                assert!(
                    check_header(spec.pc, 0, &wrong, &source).is_err(),
                    "accepted corrupted copy data for builder {:#010x}",
                    spec.pc
                );
                let mut wrong = base.clone();
                replace(&mut wrong, 0, (address + 1, byte))?;
                assert!(
                    check_header(spec.pc, 0, &wrong, &source).is_err(),
                    "accepted shifted copy base for builder {:#010x}",
                    spec.pc
                );
                let short = source.get(..copy_len(*spec) - 1).context("short source")?;
                assert!(
                    check_header(spec.pc, 0, &base, short).is_err(),
                    "accepted short source for builder {:#010x}",
                    spec.pc
                );
            } else {
                assert!(
                    check_header(spec.pc, 0, &base, &[0]).is_err(),
                    "accepted source for builder {:#010x} without copy",
                    spec.pc
                );
            }
        }
        Ok(())
    }

    #[test]
    fn unknown_builder_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let changes = [(MAILBOX, 0), (MAILBOX + 1, 0), (MAILBOX + 3, 0)];
        let error = check_header(0x8000_0000, 0, &changes, &[])
            .err()
            .ok_or("accepted unknown DSP builder")?;
        assert!(
            error.to_string().contains("unknown DSP builder"),
            "unexpected unknown builder error: {error:#}"
        );
        Ok(())
    }

    #[test]
    fn dv_builders_do_not_cross_talk() -> Result<(), Box<dyn std::error::Error>> {
        let dv: Vec<_> = BUILDERS
            .iter()
            .copied()
            .filter(|spec| matches!(spec.copy, CopyKind::Dv { .. }))
            .collect();
        for spec in &dv {
            let source = source_for(*spec);
            for other in &dv {
                if other.pc == spec.pc {
                    continue;
                }
                let changes = changes_for(*other, &source, 0);
                let error = check_header(spec.pc, 0, &changes, &source)
                    .err()
                    .ok_or("accepted the other band's DV copy")?;
                assert!(
                    error.to_string().contains("invalid DSP builder copy"),
                    "unexpected DV cross-talk error for {:#010x}: {error:#}",
                    spec.pc
                );
            }
        }
        Ok(())
    }

    #[test]
    fn playback_and_recording_builders_pin_group_command_and_length()
    -> Result<(), Box<dyn std::error::Error>> {
        for (pc, group, command, length) in [(0x8000_6320, 1, 0x95, 2), (0x8000_6360, 1, 0x94, 2)] {
            let spec = builder(pc).context("missing control builder")?;
            assert_eq!(
                (spec.group, spec.command, spec.length),
                (group, command, length),
                "control builder {pc:#010x}"
            );
            let changes = [
                (MAILBOX, group),
                (MAILBOX + 1, command),
                (MAILBOX + 3, length),
            ];
            assert_eq!(
                check_header(pc, 0, &changes, &[])?,
                (group, command, length),
                "control builder {pc:#010x} header"
            );
        }
        Ok(())
    }
}
