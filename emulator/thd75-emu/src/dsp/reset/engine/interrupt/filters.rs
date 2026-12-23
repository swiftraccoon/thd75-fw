// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Startup and wake from Battery Saver clear the full filter history.
//! Group 0 command 17 and group 1 commands 4 and 6 reset different subsets.
//! Counts and destinations come from the same guest descriptors.

use super::{Cpu, Signal, word};
use anyhow::{Result, ensure};

// Byte address of the 32-bit filter reset flags word.
const FLAGS: u32 = 0x1183_35ac;

impl Cpu {
    // Every filter history has (taps + block size - 1) elements. The
    // wider descriptors include two extra words before the pointers.
    fn reset_filter(&mut self, start: u32) -> Result<()> {
        self.until(start)?;
        let entry = self.regs.read(false, 4)?;
        ensure!(
            (0x1183_35a8..0x1183_39c8).contains(&entry),
            "invalid DSP filter descriptor"
        );
        let ptr = if start == 0x1182_75a0 {
            entry
        } else {
            entry + 8
        };
        let out = word(&self.memory, ptr + 4)?;
        let width = if start == 0x1182_7660 { 2 } else { 4 };
        let dims = word(&self.memory, ptr + 8)?;
        let total = (dims >> 16) + (dims & 0xffff);
        ensure!(
            (2..=1025).contains(&total),
            "invalid DSP filter dimensions {dims:#x}"
        );
        let link = self.regs.read(true, 3)?;
        self.until(start + 0x1a)?;
        ensure!(self.regs.read(false, 4)? == out, "wrong DSP filter output");
        self.clear_history_loop(start + 0x2c, out, width, total - 1, 0)?;
        self.until(link)
    }

    // The first issue group can include an unrelated four-byte flag
    // store. Verify the subsequent stores byte for byte, including order.
    fn clear_history_loop(
        &mut self,
        end: u32,
        out: u32,
        width: u32,
        count: u32,
        prefix: usize,
    ) -> Result<()> {
        ensure!((1..=1024).contains(&count), "invalid DSP history length");
        let size = width * count;
        ensure!(
            (0x1183_39c8..=0x1183_4580 - size).contains(&out),
            "invalid DSP history pointer {out:#x}"
        );
        let first = self.memory.changes.len();
        self.pipeline(end, 1, count, &[])?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first + prefix)
                .copied()
                .eq((out..out + size).map(|a| (a, 0))),
            "invalid DSP history clear"
        );
        Ok(())
    }

    // The descriptor pointer load at 0x118165d4, for example, retires
    // after the marker. Read the descriptor separately for validation.
    fn reset_pairs(&mut self, pc: u32, end: u32, descriptor: u32, prefix: usize) -> Result<()> {
        self.until(pc)?;
        let out = word(&self.memory, descriptor)?;
        self.clear_history_loop(end, out, 8, self.regs.ilc, prefix)
    }

    pub(super) fn filter_start(&mut self) -> Result<()> {
        let link = self.regs.read(true, 3)?;
        ensure!(self.pc == 0x1181_6440, "wrong DSP filter entry");
        let flags = word(&self.memory, FLAGS)?;
        if self.signals == Some(2) {
            ensure!(link == 0x1180_7664, "unexpected DSP filter reset link");
            if flags != 0 {
                self.check_filter_command(flags)?;
            }
        } else {
            ensure!(flags == 255, "unsupported DSP filter flags");
        }
        if flags == 0xff {
            self.reset_initial_filters()?;
        } else {
            if flags & 0x08 != 0 {
                self.reset_first_pairs()?;
            }
            if flags & 0x10 != 0 {
                self.reset_eq_pairs()?;
            }
        }
        // Bits 2 through 7 are the partial resets. Bit 2 is zeroed by the
        // guest instructions themselves; bits 5, 6 and 7 select the
        // wider descriptors, with bit 5 resetting two histories.
        if flags & 0x20 != 0 {
            self.reset_filter(0x1182_7620)?;
            self.reset_filter(0x1182_75a0)?;
        }
        if flags & 0x40 != 0 {
            self.reset_filter(0x1182_7620)?;
        }
        if flags & 0x80 != 0 {
            self.reset_filter(0x1182_7620)?;
        }
        self.until(link)?;
        ensure!(word(&self.memory, FLAGS)? == 0, "filter reset flags remain");
        self.check_loop_entry()
    }

    // Partial resets run on the command frame. A full reset after
    // publication requires the wake notification six frames later.
    fn check_filter_command(&self, flags: u32) -> Result<()> {
        let (opcode, callback) = match flags {
            0x04 => (0x1601, 0x8000_68a0),
            0x10 => (0x0601, 0x8000_64a0),
            0x18 => (0x1100, 0x8000_3220),
            0x80 | 0xe0 => (0x0401, 0x8000_5420),
            0xff => (0x1000, 0x8000_6d60),
            _ => anyhow::bail!("unsupported DSP filter flags {flags:#x}"),
        };
        let count = word(&self.memory, 0x8000_97e0)?;
        let sequence = count.wrapping_sub(1) & 0xff;
        let header = word(&self.memory, 0x1182_9c60)?;
        ensure!(
            count != 0
                && header == (sequence << 16) | opcode
                && word(&self.memory, 0x8000_98a4)? == callback,
            "unexpected DSP filter reset after publication {flags:#x} command={header:#010x}"
        );
        if flags == 0xff {
            let Some(post) = self.progress.post.as_ref() else {
                anyhow::bail!("missing DSP power mailbox");
            };
            let (_, builders) = self.check_queue(post, [0])?;
            ensure!(
                builders == [0x8000_5b20]
                    && self.memory.load(super::GATE, 8)? == 0
                    && self.memory.load(0x8000_0130, 1)? == 0,
                "missing DSP wake notification"
            );
        } else {
            ensure!(
                self.command_signal == Some(Signal::Cleared),
                "unacknowledged DSP filter reset"
            );
        }
        Ok(())
    }

    fn reset_initial_filters(&mut self) -> Result<()> {
        self.reset_filter(0x1182_75a0)?;
        self.reset_pairs(0x1181_64c8, 0x1181_64d4, 0x1183_395c, 0)?;
        self.reset_filter(0x1182_7660)?;
        self.until(0x1182_8540)?;
        self.reset_filter(0x1182_75a0)?;
        self.reset_filter(0x1182_75a0)?;
        self.reset_pairs(0x1181_655a, 0x1181_656a, 0x1183_35dc, 4)?;
        self.reset_pairs(0x1181_65a2, 0x1181_65b0, 0x1183_35fc, 4)?;
        self.reset_pairs(0x1181_65da, 0x1181_65ea, 0x1183_3938, 4)?;
        self.reset_three_pairs()
    }

    fn reset_first_pairs(&mut self) -> Result<()> {
        self.reset_pairs(0x1181_6678, 0x1181_668a, 0x1183_3730, 4)?;
        self.reset_pairs(0x1181_66b0, 0x1181_66ba, 0x1183_3748, 0)
    }

    fn reset_three_pairs(&mut self) -> Result<()> {
        self.reset_first_pairs()?;
        self.reset_eq_pairs()
    }

    fn reset_eq_pairs(&mut self) -> Result<()> {
        self.reset_pairs(0x1181_66f2, 0x1181_6702, 0x1183_373c, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    #[test]
    fn partial_filter_reset_requires_the_acknowledged_command_and_callback()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(
            &vec![0; 0x6_0000],
            &Trace {
                target: 0x1181_6440,
                link: 0x1180_7664,
                ..Trace::default()
            },
        )?;
        cpu.signals = Some(2);
        let ack = Some(Signal::Cleared);
        cpu.command_signal = ack;
        for (flags, opcode, callback) in [
            (0x04, 0x1601, 0x8000_68a0),
            (0x80, 0x0401, 0x8000_5420),
            (0xe0, 0x0401, 0x8000_5420),
            (0x18, 0x1100, 0x8000_3220),
            (0x10, 0x0601, 0x8000_64a0),
        ] {
            cpu.memory.store(0x8000_98a4, 4, callback)?;
            for sequence in [7, 8, 255, 256, 257] {
                let header = ((sequence & 0xff) << 16) | opcode;
                cpu.memory.store(0x1182_9c60, 4, header)?;
                cpu.memory.store(0x8000_97e0, 4, sequence + 1)?;
                cpu.check_filter_command(flags)?;
                cpu.memory.store(0x8000_97e0, 4, sequence + 2)?;
                assert!(
                    cpu.check_filter_command(flags).is_err(),
                    "accepted stale command"
                );
            }
        }
        cpu.memory.store(0x8000_97e0, 4, 9)?;
        for (flags, header, callback, signal) in [
            (0xff, 0x0008_0401, 0x8000_5420, ack),
            (0xff, 0x0008_1000, 0x8000_6d60, None),
            (0x04, 0x0008_1681, 0x8000_68a0, ack),
            (0x04, 0x0007_1601, 0x8000_68a0, ack),
            (0x04, 0x0008_0401, 0x8000_68a0, ack),
            (0x04, 0x0008_1601, 0x8000_5420, ack),
            (0x04, 0x0008_1601, 0x8000_68a0, None),
            (0x80, 0x0008_0481, 0x8000_5420, ack),
            (0x80, 0x0007_0401, 0x8000_5420, ack),
            (0x80, 0x0008_1601, 0x8000_5420, ack),
            (0x80, 0x0008_0401, 0x8000_3220, ack),
            (0x80, 0x0008_0401, 0x8000_5420, None),
            (0x10, 0x0008_0601, 0x8000_3220, ack),
            (0x10, 0x0008_0681, 0x8000_64a0, ack),
            (0x10, 0x0008_0601, 0x8000_64a0, None),
            (0x18, 0x0007_1100, 0x8000_3220, ack),
            (0x18, 0x0008_1100, 0x8000_5420, ack),
            (0x18, 0x0008_1100, 0x8000_3220, None),
            (0xe0, 0x0008_0481, 0x8000_5420, ack),
            (0xe0, 0x0007_0401, 0x8000_5420, ack),
            (0xe0, 0x0008_0401, 0x8000_3220, ack),
            (0xe0, 0x0008_0401, 0x8000_5420, None),
        ] {
            cpu.command_signal = signal;
            cpu.memory.store(FLAGS, 4, flags)?;
            cpu.memory.store(0x1182_9c60, 4, header)?;
            cpu.memory.store(0x8000_98a4, 4, callback)?;
            let before = cpu.memory.changes.len();
            assert!(cpu.filter_start().is_err(), "unexpected partial reset");
            assert_eq!(cpu.pc, 0x1181_6440);
            assert_eq!(cpu.memory.changes.len(), before);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn filter_history_uses_the_guest_dimensions_and_preserves_its_neighbors()
    -> Result<(), Box<dyn std::error::Error>> {
        const DESCRIPTOR: u32 = 0x1183_3684;
        const OUT: u32 = 0x1183_4030;
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        for (target, offset, width) in [
            (0x1182_75a0, 0, 4),
            (0x1182_7620, 8, 4),
            (0x1182_7660, 8, 2),
        ] {
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target,
                    table: DESCRIPTOR,
                    link: 0x1181_64a4,
                    ..Trace::default()
                },
            )?;
            cpu.memory
                .store(DESCRIPTOR + offset + 4, 4, u64::from(OUT))?;
            cpu.memory.store(DESCRIPTOR + offset + 8, 4, 0x0003_0002)?;
            let length = 4 * width;
            for i in OUT - 1..=OUT + length {
                cpu.memory.store(i, 1, 0x55)?;
            }
            let mut damaged = cpu.clone();
            cpu.reset_filter(target)?;
            assert_eq!(cpu.memory.load(OUT - 1, 1)?, 0x55);
            assert_eq!(cpu.memory.load(OUT + length, 1)?, 0x55);
            for i in OUT..OUT + length {
                assert_eq!(cpu.memory.load(i, 1)?, 0);
            }
            damaged
                .memory
                .store(DESCRIPTOR + offset + 8, 4, 0xffff_ffff)?;
            let before = damaged.memory.changes.len();
            assert!(
                damaged.reset_filter(target).is_err(),
                "invalid filter dimensions accepted"
            );
            assert_eq!(damaged.memory.changes.len(), before);
        }
        Ok(())
    }

    fn partial_cpu(data: &[u8], flags: u32, count: u32, header: u32, callback: u32) -> Result<Cpu> {
        let mut cpu = Cpu::start(
            data,
            &Trace {
                target: 0x1181_6440,
                link: 0x1180_7664,
                ..Trace::default()
            },
        )?;
        cpu.signals = Some(2);
        cpu.command_signal = Some(Signal::Cleared);
        cpu.memory.store(FLAGS, 4, u64::from(flags))?;
        cpu.memory.store(0x8000_97e0, 4, u64::from(count))?;
        cpu.memory.store(0x1182_9c60, 4, u64::from(header))?;
        cpu.memory.store(0x8000_98a4, 4, u64::from(callback))?;
        Ok(cpu)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn partial_filter_bit_four_follows_the_guest_flow() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        // Bit 2 (menu 150): the guest clears the flag and zeroes the
        // field at 0x1183_3624 without calling a history helper.
        let mut cpu = partial_cpu(&data, 4, 31, 0x001e_1601, 0x8000_68a0)?;
        for i in 0x1183_3620..=0x1183_362b {
            cpu.memory.store(i, 1, 0x55)?;
        }
        let before = cpu.memory.changes.len();
        cpu.filter_start()?;
        assert_eq!(cpu.pc, 0x1180_7664, "bit 2 did not return to the caller");
        assert_eq!(word(&cpu.memory, FLAGS)?, 0, "bit 2 left flags set");
        assert_eq!(
            word(&cpu.memory, 0x1183_3624)?,
            0,
            "bit 2 did not zero its field"
        );
        assert_eq!(
            cpu.memory.load(0x1183_3620, 4)?,
            0x5555_5555,
            "bit 2 changed the preceding field"
        );
        assert_eq!(
            cpu.memory.load(0x1183_3628, 4)?,
            0x5555_5555,
            "bit 2 changed the following field"
        );
        assert!(
            cpu.memory
                .changes
                .iter()
                .skip(before)
                .any(|&(address, byte)| address == 0x1183_3624 && byte == 0),
            "bit 2 did not store zero at 0x1183_3624"
        );
        assert!(
            cpu.memory
                .changes
                .iter()
                .skip(before)
                .any(|&(address, byte)| address == FLAGS && byte == 0),
            "bit 2 did not clear the flags word"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn partial_filter_bit_eighty_follows_the_guest_flow() -> Result<(), Box<dyn std::error::Error>>
    {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        // Bit 7 (menu 102 IF): the guest calls the wider helper at
        // 0x1182_7620 with descriptor 0x1183_36f4 and clears only the
        // 31-word history at 0x1183_3c78.
        let mut cpu = partial_cpu(&data, 0x80, 42, 0x0029_0401, 0x8000_5420)?;
        cpu.memory.store(0x1183_3700, 4, 0x1183_3c78)?;
        cpu.memory.store(0x1183_3704, 4, 0x0008_0018)?;
        let out = 0x1183_3c78;
        let size = 4 * 31;
        for i in 0x1183_3b78..0x1183_3b78 + 124 {
            cpu.memory.store(i, 1, 0x55)?;
        }
        for i in out - 4..=out + size + 4 {
            cpu.memory.store(i, 1, 0x55)?;
        }
        cpu.filter_start()?;
        assert_eq!(cpu.pc, 0x1180_7664, "bit 7 did not return to the caller");
        assert_eq!(word(&cpu.memory, FLAGS)?, 0, "bit 7 left flags set");
        for i in out - 4..out {
            assert_eq!(
                cpu.memory.load(i, 1)?,
                0x55,
                "bit 7 changed the history prefix at {i:#x}"
            );
        }
        for i in out..out + size {
            assert_eq!(
                cpu.memory.load(i, 1)?,
                0,
                "bit 7 did not clear the history at {i:#x}"
            );
        }
        for i in out + size..=out + size + 4 {
            assert_eq!(
                cpu.memory.load(i, 1)?,
                0x55,
                "bit 7 changed the history suffix at {i:#x}"
            );
        }
        for i in 0x1183_3b78..0x1183_3b78 + 124 {
            assert_eq!(
                cpu.memory.load(i, 1)?,
                0x55,
                "bit 7 changed the bit 5 history at {i:#x}"
            );
        }
        Ok(())
    }
}
