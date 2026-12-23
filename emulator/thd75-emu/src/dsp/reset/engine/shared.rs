// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Software loops in shared-memory initialization and its L2 copy helper.

use super::{Cpu, Op, fetch};
use anyhow::{Result, bail, ensure};

impl Cpu {
    // Validate the complete schedule before the first write. The L2
    // helper uses BR. DSZ selects the setup halfword store and the
    // message wrapper's doubleword initialization.
    pub(super) fn loop_schedule(&self) -> impl FnMut(u32, bool) -> Result<Op> + Copy + '_ {
        let mut pc = self.pc;
        move |bits, parallel| {
            let op = fetch(&self.memory.bytes, pc)?;
            let expansion = match pc & !31 {
                0x1181_1c60 => 0x10_0000,
                0x1181_d0c0 => 0x8_0000,
                0x1181_f120 | 0x1182_8340 => 0x8000,
                0x1181_1ce0 | 0x8000_2360 | 0xc203_7ec0 => 0x2_0000,
                0x1181_e2e0 | 0x1181_e360 | 0x1181_e3e0 | 0x1181_e400 | 0x8000_3f40
                | 0x8000_4140 | 0x8000_4240 | 0x8000_43c0 | 0x8000_4440 | 0x8000_44c0
                | 0x8000_4540 | 0x8000_47c0 | 0x8000_48c0 | 0x8000_49c0 | 0xc203_6480 => 0x4_0000,
                _ => 0,
            };
            ensure!(
                op.bits == bits
                    && op.parallel == parallel
                    && op.short
                        == (!matches!(bits, 0 | 0x2000 | 0x4000 | 0x6000 | 0x8000)
                            && u16::try_from(bits).is_ok())
                    && op.header & 0x001f_c000 == expansion,
                "unexpected DSP loop instruction at {pc:#010x}"
            );
            pc = op.next;
            Ok(op)
        }
    }

    // Instructions from different iterations can issue together. Retire
    // pending loads first, then read a single snapshot for the whole cycle.
    #[inline]
    pub(super) fn shared_packet(&mut self, ops: impl IntoIterator<Item = Op>) -> Result<()> {
        self.retire()?;
        self.begin_writes();
        self.wait = 0;
        for op in ops {
            self.operation(op)?;
        }
        ensure!(self.wait == 0, "unexpected DSP loop stall");
        self.commit()?;
        self.clock += 1;
        self.progress.packets += 1;
        Ok(())
    }

    pub(super) fn check_loop_entry(&self) -> Result<()> {
        ensure!(
            self.loads.is_empty()
                && self.branches.is_empty()
                && self.link.is_none()
                && self.loop_start.is_none(),
            "pending DSP operation at shared loop"
        );
        Ok(())
    }

    // TI SPRUFE8B Table 7-4. SPLOOPD adds four iterations for II=1,
    // two for II=3 and one for II=5. Two setups write ILC in parallel
    // with the marker, so check the source register before any store.
    pub(super) fn shared_loop(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let ilc = match self.pc {
            0x8000_22e2 => self.regs.read(true, 4)?,
            0x8000_2368 => self.regs.read(true, 9)?,
            _ => self.regs.ilc,
        };
        let valid = if self.pc == 0x1182_834c {
            ilc <= 0x28000
        } else {
            ilc <= 0x1000
        };
        #[cfg(test)]
        let valid = self
            .resource_copy
            .as_ref()
            .map_or(valid, |copy| copy.accepts(self.pc, ilc));
        ensure!(valid, "invalid shared DSP loop count");
        match self.pc {
            0x8000_2010 => self.shared_clear(1, ilc + 4)?,
            0x8000_30d6 => self.shared_clear(3, ilc + 2)?,
            0x8000_22e2 => self.shared_copy(ilc + 4)?,
            0x8000_2368 => self.clear_blocks(ilc + 1)?,
            0x1182_834c => self.l2_copy(ilc)?,
            _ => bail!("unknown shared DSP loop at {:#010x}", self.pc),
        }
        self.progress.compact += 1; // SPLOOP or SPLOOPD
        self.regs.ilc = 0;
        Ok(())
    }

    fn shared_clear(&mut self, ii: u32, count: u32) -> Result<()> {
        self.check_budget(1 + ii * count)?;
        let mut take = self.loop_schedule();
        if ii == 1 {
            let _marker = take(0x0c67, true)?;
            let setup = [
                take(0x06a6, true)?,
                take(0x0212, true)?,
                take(0x2577, true)?,
                take(0x6596, false)?,
            ];
            let _marker = take(0x2ce7, true)?; // SPMASK L1,L2
            let store = take(0x028c_3774, true)?;
            let reserve = take(0x07bf_005a, true)?;
            let save_link = take(0xb5c6, false)?;
            let end = take(0x1c66, false)?;
            self.shared_packet(setup)?;
            self.shared_packet([store, reserve, save_link])?;
            for _ in 1..count {
                self.shared_packet([store])?;
            }
            self.pc = end.next;
        } else {
            let _marker = take(0x0d67, true)?;
            let setup = [take(0x06a6, true)?, take(0x962f, false)?];
            let _marker = take(0x6d67, true)?; // SPMASK L1,D1,S1
            let zero = take(0x0626, true)?;
            let copy = take(0x6356, true)?;
            let advance = take(0x1f2e, true)?;
            let pointer = take(0x0290_b6f6, false)?;
            let _marker = take(0x0013_0000, true)?; // SPMASK S1
            let offset = take(0x0180_1050, true)?;
            let first = take(0x021a_9774, false)?;
            let second = take(0x020e_9774, false)?;
            let end = take(0x1c66, false)?;
            // Each 20-byte record has a pointer and two unaligned
            // doublewords. A3 receives A6 before the parallel ADDK.
            self.shared_packet(setup)?;
            self.shared_packet([zero, copy, advance, pointer])?;
            self.shared_packet([offset, first])?;
            self.shared_packet([second])?;
            for _ in 1..count {
                self.shared_packet([pointer])?;
                self.shared_packet([first])?;
                self.shared_packet([second])?;
            }
            self.pc = end.next;
        }
        Ok(())
    }

    // The helper executes SPLOOP 1. NOP 4 separates LDBU from MV.
    // SPKERNEL delays the return until the complete pipeline drains.
    fn l2_copy(&mut self, count: u32) -> Result<()> {
        ensure!(count != 0, "zero-length DSP copy should bypass SPLOOP");
        self.check_budget(1 + count + 6)?;
        let mut take = self.loop_schedule();
        let _marker = take(0x0c66, false)?;
        let load = take(0x0e3c, false)?;
        let _nop = take(0x6c6e, false)?;
        let copy = take(0x91c7, false)?;
        let _kernel = take(0xdc66, true)?;
        let store = take(0x1ec5, false)?;
        self.shared_packet([])?;
        self.progress.compact += 1; // NOP 4 occupies cycles 1..5
        self.copy_cycles(count, [load, copy, store], &[], &[])?;
        self.pc = store.next;
        Ok(())
    }

    // SPKERNEL 0,0 overlaps six following execute packets with the
    // drain. A3 and A4 are reused by that code after their last reads.
    fn shared_copy(&mut self, count: u32) -> Result<()> {
        self.check_budget(1 + count.max(7) + 6)?;
        let mut take = self.loop_schedule();
        let _marker = take(0x0c67, true)?;
        let setup = [take(0x0240_00e8, true)?, take(0xda6f, false)?];
        let load = take(0x0e3c, false)?;
        let nop = take(0x0c6e, false)?;
        let _mask = take(0x2e66, true)?; // SPMASK S2
        let displacement = take(0x0400_1e2a, false)?;
        let _mask = take(0x000b_0000, true)?; // SPMASK L2
        let destination = take(0x02a1_92fa, false)?;
        let _mask = take(0x000b_0000, true)?;
        let saved = take(0x0421_92fa, false)?;
        let copy = take(0x91c7, false)?;
        let _kernel = take(0x1c66, true)?;
        let store = take(0x0214_36b6, false)?;
        let constants = [
            take(0x0f80_a358, true)?,
            take(0x024b_e928, true)?,
            take(0x0f00_192a, false)?,
        ];
        let clear_args = [
            take(0xcf86, true)?,
            take(0xef96, true)?,
            take(0x0240_0068, true)?,
            take(0x04fb_e1a2, false)?,
        ];
        let header_low = [take(0x034b_e82a, false)?];
        let header_high = [take(0x0340_006a, false)?];
        let source_low = [take(0x01eb_0028, true)?, take(0x0380_002a, false)?];
        let source_high = [take(0x0250_002a, true)?, take(0x0188_c1e8, false)?];
        self.shared_packet(setup)?;
        self.copy_cycles(
            count,
            [load, copy, store],
            &[nop, displacement, destination, saved],
            &[
                &constants,
                &clear_args,
                &header_low,
                &header_high,
                &source_low,
                &source_high,
            ],
        )?;
        self.pc = source_high[1].next;
        Ok(())
    }

    // Both byte loops have II=1. Loads mature at +5, moves cross
    // from A3 to B4, and stores read the previous B4 at +6.
    fn copy_cycles(
        &mut self,
        count: u32,
        ops: [Op; 3],
        once: &[Op],
        drain: &[&[Op]],
    ) -> Result<()> {
        // An early exit can start draining before the fetch of
        // SPKERNEL at cycle 6. New code still starts after that fetch.
        let start = count.max(7);
        let cycles = if drain.is_empty() {
            count + 6
        } else {
            start + 6
        };
        for cycle in 0..cycles {
            let active = [0, 5, 6]
                .into_iter()
                .zip(&ops)
                .filter_map(|(offset, op)| (offset..offset + count).contains(&cycle).then_some(op));
            let extra = match cycle {
                1..=4 => once
                    .get((cycle - 1) as usize)
                    .map_or(&[][..], std::slice::from_ref),
                _ if cycle >= start => drain
                    .get((cycle - start) as usize)
                    .copied()
                    .unwrap_or_default(),
                _ => &[],
            };
            self.shared_packet(active.chain(extra).copied())?;
        }
        Ok(())
    }

    // Five postincrementing pointers cover each 40-byte record. The
    // masked offsets execute alongside stores only on the first pass.
    fn clear_blocks(&mut self, count: u32) -> Result<()> {
        self.check_budget(1 + 5 * count)?;
        let mut take = self.loop_schedule();
        let _marker = take(0x0e67, true)?;
        let setup = [
            take(0x1375, true)?,
            take(0x06a4_03a2, true)?,
            take(0x028d_01a0, true)?,
            take(0x0410_9ec0, true)?,
            take(0x3646, false)?,
        ];
        let _mask = take(0x2c67, true)?;
        let first = take(0x03a4_b774, true)?;
        let copy = take(0x81c6, false)?;
        let _mask = take(0x2d66, true)?;
        let second = take(0x0394_b774, true)?;
        let advance = take(0x162e, false)?;
        let _mask = take(0x2d66, true)?;
        let third = take(0x0390_b774, true)?;
        let offset = take(0x0180_0c50, false)?;
        let fourth = take(0x038c_b774, false)?;
        let fifth = take(0x03a0_b774, false)?;
        let end = take(0x1c66, false)?;
        self.shared_packet(setup)?;
        self.shared_packet([first, copy])?;
        self.shared_packet([second, advance])?;
        self.shared_packet([third, offset])?;
        self.shared_packet([fourth])?;
        self.shared_packet([fifth])?;
        for _ in 1..count {
            for store in [first, second, third, fourth, fifth] {
                self.shared_packet([store])?;
            }
        }
        self.pc = end.next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Cpu;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Result;

    const DATA: u32 = 0x8000_9604;
    const SP: u32 = 0x1180_0200;
    const LINK: u32 = 0x8000_2100;

    // Synthetic fetch packets leave the unrelated instructions out.
    // Initialize A4:A5 and the target bytes with nonzero sentinels.
    fn cpu(pc: u32, ilc: u32, words: &[(u32, u32)]) -> Result<Cpu> {
        let mut cpu = Cpu::start(&vec![0; 0x6_0000], &Trace::default())?;
        cpu.pc = pc;
        cpu.regs.ilc = ilc;
        cpu.regs.write(false, 4, 1)?;
        cpu.regs.write(false, 5, 2)?;
        for &(offset, value) in words {
            cpu.memory.store((pc & !3) + offset, 4, u64::from(value))?;
        }
        for i in 0..24 {
            cpu.memory.store(DATA + i * 8, 8, u64::MAX)?;
        }
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    fn clear(ilc: u32) -> Result<Cpu> {
        let mut cpu = cpu(
            0x8000_2010,
            ilc,
            &[
                (0, 0x06a6_0c67),
                (4, 0x2577_0212),
                (8, 0x2ce7_6596),
                (12, 0xee00_2f00),
                (16, 0x028c_3775),
                (20, 0x07bf_005b),
                (24, 0x1c66_b5c6),
                (44, 0xe080_0000),
            ],
        )?;
        cpu.regs.write(true, 3, LINK)?;
        cpu.regs.write(true, 15, SP)?;
        cpu.regs.write(false, 10, 0x1234_5678)?;
        cpu.regs.write(false, 11, DATA)?;
        Ok(cpu)
    }

    #[test]
    fn clear_runs_with_zero_ilc_and_saves_the_callers_frame_once()
    -> Result<(), Box<dyn std::error::Error>> {
        for ilc in [0, 3] {
            let mut cpu = clear(ilc)?;
            cpu.issue()?;
            let end = DATA + 8 * (ilc + 4);
            assert_eq!(cpu.pc, 0x8000_202c);
            assert_eq!(cpu.clock, 5 + ilc);
            assert_eq!(cpu.progress.packets, cpu.clock);
            assert_eq!(cpu.progress.compact, 6);
            assert_eq!(cpu.progress.wide, 5 + ilc);
            assert_eq!(cpu.regs.read(false, 13)?, LINK);
            assert_eq!(cpu.regs.read(true, 15)?, SP - 16);
            assert_eq!(cpu.regs.read(false, 3)?, end);
            let stack = (SP..).zip(0x1234_5678_u32.to_le_bytes());
            let zeros = (DATA..end).map(|a| (a, 0));
            assert!(
                cpu.memory.changes.iter().copied().eq(stack.chain(zeros)),
                "unexpected stack push or clear extent for ILC {ilc}"
            );
            assert_eq!(cpu.memory.load(end, 8)?, u64::MAX);
        }
        Ok(())
    }

    fn records() -> Result<Cpu> {
        let mut cpu = cpu(
            0x8000_30d6,
            6,
            &[
                (0, 0x0d67_0000),
                (4, 0x962f_06a6),
                (8, 0xec00_1800),
                (12, 0x0626_6d67),
                (16, 0x1f2e_6356),
                (20, 0x0290_b6f6),
                (24, 0x0013_0001),
                (28, 0x0180_1051),
                (32, 0x021a_9774),
                (36, 0x020e_9774),
                (40, 0xe060_000f),
                (44, 0x1c66),
                (72, 0xe020_0000),
            ],
        )?;
        cpu.regs.write(false, 6, DATA - 20)?;
        cpu.regs.write(true, 4, DATA - 20)?;
        cpu.regs.write(true, 5, LINK)?;
        Ok(cpu)
    }

    #[test]
    fn record_loop_advances_three_pointers_at_twenty_byte_intervals()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = records()?;
        cpu.issue()?;
        assert_eq!(cpu.pc, 0x8000_3102);
        assert_eq!(cpu.clock, 25);
        assert_eq!(cpu.progress.packets, cpu.clock);
        assert_eq!(cpu.progress.compact, 6);
        assert_eq!(cpu.progress.wide, 25);
        let end = DATA + 160;
        assert_eq!(cpu.regs.read(true, 4)?, end);
        assert_eq!(cpu.regs.read(false, 6)?, end + 4);
        assert_eq!(cpu.regs.read(false, 3)?, end + 12);
        let bytes = (0..8).flat_map(|_| LINK.to_le_bytes().into_iter().chain([0; 16]));
        assert!(
            cpu.memory
                .changes
                .iter()
                .copied()
                .eq((DATA..end).zip(bytes)),
            "unexpected record layout or store order"
        );
        assert_eq!(cpu.memory.load(end, 8)?, u64::MAX);
        Ok(())
    }

    fn l2(ilc: u32) -> Result<Cpu> {
        let mut cpu = cpu(
            0x1182_834c,
            ilc,
            &[
                (0, 0x0e3c_0c66),
                (4, 0x91c7_6c6e),
                (8, 0x1ec5_dc66),
                (16, 0xe700_8400),
            ],
        )?;
        cpu.regs.write(false, 4, SP)?;
        cpu.regs.write(true, 5, DATA)?;
        cpu.memory.store(SP, 8, 0x87fe_5100_00ab_9012)?;
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn l2_copy_drains_the_last_byte_before_return() -> Result<(), Box<dyn std::error::Error>> {
        for count in [1, 3, 7, 8] {
            let mut cpu = l2(count)?;
            cpu.issue()?;
            assert_eq!(cpu.pc, 0x1182_8358);
            assert_eq!(cpu.clock, 7 + count);
            assert_eq!(cpu.regs.ilc, 0);
            assert_eq!(cpu.regs.read(false, 4)?, SP + count);
            assert_eq!(cpu.regs.read(true, 5)?, DATA + count);
            assert_eq!(
                cpu.memory.load(DATA, count as usize)?,
                cpu.memory.load(SP, count as usize)?
            );
            assert_eq!(cpu.memory.load(DATA + count, 1)?, 0xff);
            assert!(cpu.loads.is_empty(), "pending copy result");
        }
        Ok(())
    }

    fn byte_loop(ilc: u32) -> Result<Cpu> {
        let mut cpu = cpu(
            0x8000_22e2,
            u32::MAX,
            &[
                (0, 0x0c67_0000),
                (4, 0x0240_00e9),
                (8, 0x0e3c_da6f),
                (12, 0x2e66_0c6e),
                (16, 0x0400_1e2a),
                (20, 0x000b_0001),
                (24, 0x02a1_92fa),
                (28, 0xe1a0_0082),
                (32, 0x000b_0001),
                (36, 0x0421_92fa),
                (40, 0x1c66_91c7),
                (44, 0x0214_36b6),
                (48, 0x0f80_a359),
                (52, 0x024b_e929),
                (56, 0x0f00_192a),
                (60, 0xe080_0020),
                (64, 0xef96_cf86),
                (68, 0x0240_0069),
                (72, 0x04fb_e1a2),
                (76, 0x034b_e82a),
                (80, 0x0340_006a),
                (84, 0x01eb_0029),
                (88, 0x0380_002a),
                (92, 0xe020_0003),
                (96, 0x0250_002b),
                (100, 0x0188_c1e8),
            ],
        )?;
        // A4's upper half is replaced in parallel with MVC B4,ILC.
        cpu.regs.write(false, 4, 0xfffe_00ab)?;
        cpu.regs.write(false, 12, DATA + 60)?;
        cpu.regs.write(true, 4, ilc)?;
        for i in 0..16 {
            cpu.memory.store(0x8001_00ab + i, 1, u64::from(i + 0x80))?;
        }
        cpu.memory.changes.clear();
        Ok(cpu)
    }

    #[test]
    fn shared_copy_overlaps_the_drain_without_clobbering_live_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        for ilc in [0, 3, 8] {
            let mut cpu = byte_loop(ilc)?;
            cpu.issue()?;
            let count = ilc + 4;
            assert_eq!(cpu.pc, 0x8000_2348);
            assert_eq!(cpu.clock, 7 + count.max(7));
            assert_eq!(cpu.regs.ilc, 0);
            assert_eq!(cpu.regs.read(true, 8)?, DATA);
            assert_eq!(cpu.regs.read(true, 5)?, DATA + count);
            assert_eq!(cpu.regs.read(true, 9)?, 49);
            assert_eq!(cpu.regs.read(true, 4)?, 0xffff_a000);
            assert_eq!(cpu.regs.read(false, 4)?, 0x8000_97d2);
            assert_eq!(cpu.regs.read(false, 3)?, 0x1183_d600);
            assert!(cpu.loads.is_empty(), "load past the final store");
            assert!(
                cpu.memory
                    .changes
                    .iter()
                    .copied()
                    .eq((DATA..DATA + count).zip(0x80..)),
                "copy order or extent for ILC {ilc}"
            );
        }
        Ok(())
    }

    fn blocks(ilc: u32) -> Result<Cpu> {
        let mut cpu = cpu(
            0x8000_2368,
            u32::MAX,
            &[
                (0, 0x1375_0e67),
                (4, 0x06a4_03a3),
                (8, 0x028d_01a1),
                (12, 0x0410_9ec1),
                (16, 0x2c67_3646),
                (20, 0xe882_2030),
                (24, 0x03a4_b775),
                (28, 0x2d66_81c6),
                (32, 0x0394_b775),
                (36, 0x2d66_162e),
                (40, 0x0390_b775),
                (44, 0x0180_0c50),
                (48, 0x038c_b774),
                (52, 0xe140_0088),
                (56, 0x03a0_b774),
                (60, 0x1c66),
                (84, 0xe040_0000),
            ],
        )?;
        cpu.regs.write(true, 4, DATA)?;
        cpu.regs.write(false, 3, DATA)?;
        cpu.regs.write(false, 4, DATA)?;
        cpu.regs.write(false, 6, 0x4433_2211)?;
        cpu.regs.write(false, 7, 0x8877_6655)?;
        cpu.regs.write(true, 6, SP)?;
        cpu.regs.write(true, 7, 0x1234_abcd)?;
        cpu.regs.write(true, 9, ilc)?;
        Ok(cpu)
    }

    #[test]
    fn five_doublewords_per_block_use_the_supplied_registers()
    -> Result<(), Box<dyn std::error::Error>> {
        for ilc in [0, 2, 49] {
            let mut cpu = blocks(ilc)?;
            cpu.issue()?;
            let count = ilc + 1;
            let end = DATA + 40 * count;
            assert_eq!(cpu.pc, 0x8000_23a6);
            assert_eq!(cpu.clock, 1 + 5 * count);
            assert_eq!(cpu.regs.ilc, 0);
            for (index, reg) in (0..).zip([9, 5, 4, 3, 8]) {
                assert_eq!(cpu.regs.read(false, reg)?, end + 8 * index);
            }
            let header = (SP..).zip(0xabcd_u16.to_le_bytes());
            let payload =
                (DATA..end).zip(0x8877_6655_4433_2211_u64.to_le_bytes().into_iter().cycle());
            assert!(
                cpu.memory.changes.iter().copied().eq(header.chain(payload)),
                "incorrect record order for ILC {ilc}"
            );
        }
        Ok(())
    }

    fn wrapper_cpu(entry: u32) -> Result<Cpu> {
        cpu(
            entry,
            0,
            &[
                (0, 0x8083_e001),
                (4, 0x0213_06a7),
                (8, 0xad67_4737),
                (12, 0x0392_0726),
                (16, 0xace7_1955),
                (20, 0xef04_2ec0),
                (24, 0xd247_0526),
                (28, 0x0398_03f4),
                (32, 0x8218_3697),
                (36, 0x2c67_252e),
                (40, 0xa080_0041),
                (44, 0x0c6e_00c6),
                (48, 0x60c6_2ce6),
                (52, 0xed20_3083),
                (56, 0x02bd_005a),
                (60, 0x1c66_0c6e),
                (64, 0xc214_36b7),
                (68, 0x000c_06a0),
                (84, 0xe040_0008),
            ],
        )
    }

    #[test]
    fn wrapper_packets_check_their_shared_expansion_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        // The message wrappers at 0x80004448, 0x800044c8 and 0x80004548
        // use the same SPLOOPW 2 schedule. Only the first fetch packet of
        // each carries the 0x40000 expansion field; the two following
        // packets must reject that field.
        let schedule = [
            (0x8083_e000, true),
            (0x06a7, true),
            (0x0213, true),
            (0x4737, false),
            (0xad67, true),
            (0x0726, true),
            (0x0392, true),
            (0x1955, false),
            (0xace7, true),
            (0x0526, true),
            (0xd247, true),
            (0x0398_03f4, false),
            (0x8218_3696, true),
            (0x252e, false),
            (0x2c67, true),
            (0xa080_0040, true),
            (0x00c6, false),
            (0x0c6e, false),
            (0x2ce6, true),
            (0x60c6, true),
            (0x02bd_005a, false),
            (0x0c6e, false),
            (0x1c66, true),
            (0xc214_36b6, true),
            (0x000c_06a0, false),
        ];
        for entry in [0x8000_4448, 0x8000_44c8, 0x8000_4548] {
            let cpu = wrapper_cpu(entry)?;
            let mut take = cpu.loop_schedule();
            for &(bits, parallel) in &schedule {
                let _op = take(bits, parallel)?;
            }
            // First, second and third packet headers sit at +20, +52 and
            // +84; their first instructions are schedule entries 0, 9 and 20.
            for (delta, fail_at) in [(20, 0), (52, 9), (84, 20)] {
                let mut wrong = cpu.clone();
                let header = wrong.memory.load(entry + delta, 4)?;
                wrong.memory.store(entry + delta, 4, header ^ 0x0004_0000)?;
                let mut take = wrong.loop_schedule();
                for (index, &(bits, parallel)) in schedule.iter().enumerate() {
                    let result = take(bits, parallel);
                    if index == fail_at {
                        assert!(
                            result.is_err(),
                            "accepted changed wrapper expansion at +{delta} from {entry:#010x}"
                        );
                        break;
                    }
                    let _op = result?;
                }
            }
        }
        Ok(())
    }

    #[test]
    fn changed_schedules_or_excessive_counts_stop_before_any_loop_store()
    -> Result<(), Box<dyn std::error::Error>> {
        // Construct one CPU per edit, including its private memory.
        type Case = (fn() -> Result<Cpu>, u32);
        let cases: [Case; 10] = [
            (|| clear(0), 0x8000_2010),
            (|| clear(0), 0x8000_2016),
            (|| clear(0), 0x8000_202a),
            (records, 0x8000_30ec),
            (records, 0x8000_30fc),
            (records, 0x8000_3100),
            (|| l2(3), 0x1182_8354),
            (|| byte_loop(8), 0x8000_2344),
            (|| blocks(49), 0x8000_237e), // DSZ
            (|| blocks(49), 0x8000_23a4),
        ];
        for (build, address) in cases {
            let mut cpu = build()?;
            let original = cpu.memory.load(address, 2)?;
            cpu.memory.store(address, 2, original ^ 1)?;
            cpu.memory.changes.clear();
            assert!(cpu.issue().is_err(), "accepted change at {address:#x}");
            assert!(cpu.memory.changes.is_empty(), "unexpected partial loop");
        }
        let mut cpu = clear(u32::MAX)?;
        assert!(cpu.issue().is_err(), "ILC overflow");
        for mut cpu in [l2(0)?, byte_loop(u32::MAX)?, blocks(u32::MAX)?] {
            assert!(cpu.issue().is_err(), "invalid count at {:#x}", cpu.pc);
            assert!(cpu.memory.changes.is_empty(), "store before count check");
        }
        let mut cpu = clear(0)?;
        cpu.branch(LINK)?;
        assert!(cpu.issue().is_err(), "pending branch");
        assert!(cpu.memory.changes.is_empty(), "unexpected partial loop");
        let mut cpu = records()?;
        cpu.progress.packets = super::super::ISSUE_LIMIT - 24;
        assert!(cpu.issue().is_err(), "packet budget exceeded");
        assert!(cpu.memory.changes.is_empty(), "partial record table");
        Ok(())
    }
}
