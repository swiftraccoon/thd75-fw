// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03's one-byte message wrapper. The two-cycle SPLOOPW overlaps
//! the payload load and store with clearing the outgoing stack buffer.

use super::Cpu;
use anyhow::{Result, ensure};

const START: u32 = 0x8000_4148;

impl Cpu {
    pub(super) fn wrapper_loop(&mut self) -> Result<()> {
        ensure!(
            matches!(self.pc, START | 0x8000_4248) && self.regs.read(false, 1)? == 1,
            "unexpected DSP wrapper entry"
        );
        self.check_loop_entry()?;
        self.check_budget(9)?;
        let mut take = self.loop_schedule();
        let _start = take(0x8083_e000, true)?; // [A1] SPLOOPW 2
        let setup = [
            take(0x06a7, true)?,
            take(0x0213, true)?,
            take(0x4737, false)?,
        ];
        let _mask = take(0xad67, true)?; // L1, S1, D2
        let high = [
            take(0x0726, true)?,
            take(0x0392, true)?,
            take(0x1955, false)?,
        ];
        let _mask = take(0xace7, true)?; // L1, L2, D2
        let low = [
            take(0x0526, true)?,
            take(0xd247, true)?,
            take(0x0398_03f4, false)?,
        ];
        let load = take(0x8218_3696, true)?;
        let increment = take(0x252e, false)?;
        let _mask = take(0x2c67, true)?; // L1
        let stop = take(0xa080_0040, true)?;
        let enable = take(0x00c6, false)?;
        let first_nop = take(0x0c6e, false)?;
        let _mask = take(0x2ce6, true)?; // L2
        let save = take(0x60c6, true)?;
        let pointer = take(0x02bd_005a, false)?;
        let second_nop = take(0x0c6e, false)?;
        let _kernel = take(0x1c66, true)?; // SPKERNEL 0,0
        let store = take(0xc214_36b6, true)?;
        let restore = take(0x000c_06a0, false)?;

        // SPRUFE8B §§7.10.2, 7.11. The entry packet runs once and the
        // masks keep both clears, the A0 enable and the B5 setup out
        // of the replay buffer. All other operations recur every two
        // cycles, including the predicated loads and A2 increments.
        self.progress.wide += 1; // SPLOOPW
        self.shared_packet(setup)?;
        self.shared_packet(high)?;
        self.shared_packet(low)?;
        self.shared_packet([load, increment])?;
        self.shared_packet([stop, enable])?;

        // The stage boundary at cycle 8 sees A1 as it was at cycle 5.
        // The first LDBU also retires at cycle 8, before STB reads B4.
        ensure!(!self.regs.live(8)?, "wrapper loop still active");
        self.shared_packet([load, increment, first_nop])?;
        self.shared_packet([stop, save, pointer])?;
        self.shared_packet([load, increment, second_nop])?;
        self.shared_packet([stop, save, store, restore])?;
        self.pc = restore.next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Cpu, START};
    use crate::dsp::reset::{engine::ISSUE_LIMIT, prefix::Trace};
    use anyhow::Result;

    const SP: u32 = 0x1180_2200;
    const LINK: u32 = 0x8000_23b8;

    fn wrapper(source: u32, byte: u8) -> Result<Cpu> {
        let mut cpu = Cpu::start(&vec![0; 0x4_41a0], &Trace::default())?;
        cpu.pc = START;
        cpu.regs.write(false, 1, 1)?;
        cpu.regs.write(false, 4, source)?;
        cpu.regs.write(true, 15, SP)?;
        cpu.regs.ilc = u32::MAX; // SPLOOPW ignores the counted-loop register.
        for reg in 0..8 {
            if !matches!(reg, 1 | 4) {
                cpu.regs.write(false, reg, u32::MAX)?;
            }
            cpu.regs.write(true, reg, u32::MAX)?;
        }

        // Three synthetic fetch packets. Only the loop slots are occupied.
        // Leave both the caller's link and the output buffer nonzero.
        let words: [u32; 18] = [
            0x8083_e001,
            0x0213_06a7,
            0xad67_4737,
            0x0392_0726,
            0xace7_1955,
            0xef04_2ec0,
            0xd247_0526,
            0x0398_03f4,
            0x8218_3697,
            0x2c67_252e,
            0xa080_0041,
            0x0c6e_00c6,
            0x60c6_2ce6,
            0xed20_3083,
            0x02bd_005a,
            0x1c66_0c6e,
            0xc214_36b7,
            0x000c_06a0,
        ];
        for (address, word) in (START..).step_by(4).zip(words) {
            cpu.memory.store(address, 4, u64::from(word))?;
        }
        cpu.memory.store(START + 84, 4, 0xe040_0008)?;
        cpu.memory.store(SP + 8, 8, u64::MAX)?;
        cpu.memory.store(SP + 16, 8, u64::MAX)?;
        cpu.memory.store(SP + 24, 4, u64::from(LINK))?;
        cpu.memory.store(source, 1, u64::from(byte))?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn wrapper_clears_both_halves_and_copies_one_guest_byte() -> Result<()> {
        for (source, byte) in [(SP + 28, 0), (SP + 28, 0xe1), (0x1183_ffff, 0x75)] {
            let mut cpu = wrapper(source, byte)?;
            cpu.issue()?;
            assert_eq!(
                (cpu.pc, cpu.clock, cpu.progress.packets),
                (START + 72, 9, 9)
            );
            assert_eq!(cpu.regs.read(true, 15)?, SP);
            assert_eq!(cpu.regs.read(true, 6)?, source + 1);
            assert_eq!(cpu.regs.read(true, 5)?, SP + 9);
            assert_eq!(cpu.regs.read(true, 4)?, u32::from(byte));
            assert_eq!(cpu.regs.read(false, 2)?, 3);
            for reg in [0, 1, 3] {
                assert_eq!(cpu.regs.read(false, reg)?, 0);
            }
            assert!(cpu.loads.is_empty(), "load survived the kernel");
            let clear = (SP + 16..SP + 24).chain(SP + 8..SP + 16).map(|a| (a, 0));
            assert!(
                cpu.memory
                    .changes
                    .iter()
                    .copied()
                    .eq(clear.chain([(SP + 8, byte)])),
                "unexpected wrapper store addresses, order or data"
            );
            assert_eq!(cpu.memory.load(SP + 24, 4)?, u64::from(LINK));
        }
        Ok(())
    }

    #[test]
    fn wrapper_rejects_unknown_schedules_and_incomplete_entry_before_stores() -> Result<()> {
        // Compact expansion, SPMASK, parallel bit, load and kernel body.
        for (delta, mask) in [
            (20, 1 << 18),
            (10, 1),
            (52, 1 << 12),
            (32, 2),
            (62, 1),
            (68, 1),
        ] {
            let mut cpu = wrapper(SP + 28, 1)?;
            let word = cpu.memory.load(START + delta, 4)?;
            cpu.memory.store(START + delta, 4, word ^ mask)?;
            cpu.memory.changes.clear();
            assert!(cpu.issue().is_err(), "accepted wrapper edit at +{delta}");
            assert!(cpu.memory.changes.is_empty(), "partial stack clear");
        }
        let mut cpu = wrapper(SP + 28, 1)?;
        cpu.progress.packets = ISSUE_LIMIT - 8;
        assert!(cpu.issue().is_err(), "wrapper exceeded issue limit");
        cpu.progress.packets = 0;
        cpu.regs.write(false, 1, 0)?;
        assert!(cpu.issue().is_err(), "missing wrapper predicate");
        cpu.regs.write(false, 1, 1)?;
        cpu.branch(LINK)?;
        assert!(cpu.issue().is_err(), "pending branch at wrapper");
        assert!(cpu.memory.changes.is_empty(), "partial stack clear");
        Ok(())
    }
}
