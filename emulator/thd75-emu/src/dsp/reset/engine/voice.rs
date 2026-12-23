// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The voice database's eight-byte version check in the DSP startup task.

use super::{Cpu, Op};
use anyhow::{Result, ensure};

const START: u32 = 0x1181_fdf8;

impl Cpu {
    pub(super) fn voice_loop(&mut self) -> Result<()> {
        // TI SPRUFE8B Table 7-4. SPLOOPD 2 adds two iterations to
        // the count loaded from B4 in the entry packet.
        ensure!(
            self.pc == START && self.regs.read(true, 4)? == 6,
            "unexpected DSP voice comparison loop"
        );
        self.check_loop_entry()?;
        self.check_budget(24)?;
        let mut take = self.loop_schedule();
        let _start = take(0x0ce7, true)?;
        let setup = [take(0xd2c6, true)?, take(0xda6f, false)?];
        let _mask = take(0x2ce6, true)?; // SPMASK L2
        let status = take(0x9247, true)?;
        let voice = take(0x0f4c, false)?;
        let expected = take(0x04a0_3696, false)?;
        let _nop = take(0x4c6e, false)?; // NOP 3
        let _mask = take(0x2ce6, true)?;
        let error = take(0xf1c7, true)?;
        let pointer = take(0x7246, false)?;
        let _mask = take(0x2ce6, true)?;
        let valid = take(0xc047, true)?;
        let compare = take(0x0024_9a78, false)?;
        let mismatch = [
            take(0xa247, true)?,
            take(0x4b6f, true)?,
            take(0xd28c_0214, false)?,
        ];
        let _kernel = take(0x0403_4000, true)?;
        let store = take(0xd394_02b6, false)?;
        let nop = take(0x0c6e, false)?;
        let restore = take(0x9246, false)?;
        let result = take(0x0018_0fda, false)?;

        // The two loads mature at +5 and +6. Each mismatch clears B6
        // and issues its own status load and store. A later match never
        // resets B6 because the three masked L2 moves execute only once.
        let stages: [(u32, &[Op]); 6] = [
            (0, &[voice]),
            (1, &[expected]),
            (5, &[pointer]),
            (6, &[compare]),
            (7, &mismatch),
            (8, &[store]),
        ];
        self.shared_packet(setup)?;
        self.progress.compact += 2; // SPLOOPD and NOP 3
        for cycle in 0_u32..23 {
            let active = stages
                .iter()
                .filter(|&&(offset, _)| {
                    (offset..offset + 16).contains(&cycle) && (cycle - offset).is_multiple_of(2)
                })
                .flat_map(|&(_, ops)| ops);
            // SPKERNEL 2,0 delays the next instructions by two stages
            // from the start of the epilog at cycle 16 (§7.5.2.1).
            let once = match cycle {
                0 => Some(&status),
                5 => Some(&error),
                6 => Some(&valid),
                20 => Some(&nop),
                21 => Some(&restore),
                22 => Some(&result),
                _ => None,
            };
            self.shared_packet(active.chain(once).copied())?;
        }
        self.regs.ilc = 0;
        self.pc = result.next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Cpu, START};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::Result;

    const STATUS: u32 = 0x8000_0119;
    const EXPECTED: u32 = 0x1183_d508;
    const VERSION: u32 = 0xc2a0_0010;

    fn cpu(mismatches: u8) -> Result<Cpu> {
        let mut cpu = Cpu::start(&vec![0; 0x4_0120], &Trace::default())?;
        cpu.pc = START;
        cpu.regs.write(false, 3, 2)?;
        cpu.regs.write(false, 4, STATUS)?;
        cpu.regs.write(true, 0, 1)?;
        cpu.regs.write(true, 4, 6)?;
        cpu.regs.write(true, 5, VERSION)?;
        cpu.regs.write(true, 8, EXPECTED)?;
        cpu.regs.ilc = u32::MAX;

        // Three synthetic fetch packets with only the loop and its
        // overlapping instructions populated. The first crosses a header.
        let words: [u32; 16] = [
            0xd2c6_0ce7,
            0xe800_3000,
            0x2ce6_da6f,
            0x0f4c_9247,
            0x04a0_3696,
            0x2ce6_4c6e,
            0x7246_f1c7,
            0xc047_2ce6,
            0x0024_9a78,
            0xe760_0d86,
            0x4b6f_a247,
            0xd28c_0214,
            0x0403_4001,
            0xd394_02b6,
            0x9246_0c6e,
            0x0018_0fda,
        ];
        for (address, word) in (START..).step_by(4).zip(words) {
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        cpu.memory.store(START + 68, 4, 0xe220_0003)?;
        cpu.memory.store(STATUS - 1, 1, 0x80)?;
        let mut header = [0xff; 34];
        for (i, byte) in (0..8).zip(&mut header[16..24]) {
            *byte = u8::try_from(0x80 + i)?;
            let reference = *byte ^ ((mismatches >> i) & 1);
            cpu.memory.store(EXPECTED + i, 1, u64::from(reference))?;
        }
        cpu.voice = Some(header);
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn each_version_mismatch_stores_status_without_changing_ready()
    -> Result<(), Box<dyn std::error::Error>> {
        for mask in 0..=u8::MAX {
            let mut cpu = cpu(mask)?;
            cpu.issue()?;
            assert_eq!(
                (cpu.pc, cpu.clock, cpu.progress.packets),
                (0x1181_fe38, 24, 24)
            );
            assert_eq!(cpu.regs.ilc, 0);
            assert_eq!(cpu.regs.read(false, 6)?, VERSION + 8);
            assert_eq!(cpu.regs.read(true, 8)?, EXPECTED + 8);
            assert_eq!(cpu.regs.read(false, 4)?, STATUS);
            assert_eq!(cpu.regs.read(true, 0)?, u32::from(mask == 0));
            assert_eq!(cpu.memory.load(STATUS - 1, 1)?, 0x80);
            assert_eq!(
                cpu.memory.changes,
                vec![(STATUS, 2); mask.count_ones() as usize]
            );
            // The final two predicated status reads can outlive the loop.
            let due = cpu
                .loads
                .iter()
                .map(|l| l.due - cpu.clock)
                .collect::<Vec<_>>();
            let expected = [(0x40, 1), (0x80, 3)]
                .into_iter()
                .filter_map(|(bit, delay)| (mask & bit != 0).then_some(delay))
                .collect::<Vec<_>>();
            assert_eq!(due, expected);
        }
        Ok(())
    }

    #[test]
    fn invalid_entry_or_schedule_fails_before_the_first_status_write()
    -> Result<(), Box<dyn std::error::Error>> {
        for mutation in 0..5 {
            let mut cpu = cpu(0xff)?;
            match mutation {
                0 => cpu.regs.write(true, 4, 5)?,
                1 => cpu.voice = None,
                2 => cpu.progress.packets = ISSUE_LIMIT - 23,
                3 => cpu.memory.store(START + 52, 4, 0)?,
                _ => cpu.memory.store(START + 68, 4, 0xe220_0002)?,
            }
            cpu.memory.changes.clear();
            assert!(cpu.issue().is_err(), "accepted mutation {mutation}");
            assert!(cpu.memory.changes.is_empty(), "unexpected status write");
        }
        Ok(())
    }
}
