// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Bounded schedules for the stock copy and zero-fill kernels.

use super::{Cpu, Op, fetch};
use anyhow::{Result, ensure};

mod aprs;
mod dstar;
mod dv_worker;
mod frame;
mod frame_continue;
mod frame_decode;
mod frame_next;
mod frame_tail;
mod playback;
mod recording;
mod shared_frame;

fn expect_nibble_op(
    op: Op,
    bits: u32,
    short: bool,
    parallel: bool,
    next: u32,
    what: &str,
) -> Result<()> {
    ensure!(
        op.bits == bits && op.short == short && op.parallel == parallel && op.next == next,
        "unexpected DSP nibble-count {what} at {:#010x}",
        op.pc
    );
    Ok(())
}

impl Cpu {
    // Two eight-byte stores per iteration. The SPMASK marks SUB
    // as setup, so it runs just once even if ILC is greater than one.
    pub(super) fn double_loop(&mut self) -> Result<()> {
        let marker = fetch(&self.memory.bytes, self.pc)?;
        let pair = fetch(&self.memory.bytes, marker.next)?;
        let sub = fetch(&self.memory.bytes, pair.next)?;
        let wide = fetch(&self.memory.bytes, sub.next)?;
        let end = fetch(&self.memory.bytes, wide.next)?;
        ensure!(
            marker.parallel
                && pair.parallel
                && sub.parallel
                && !wide.parallel
                && !end.parallel
                && marker.bits == 0x2ce6
                && pair.bits == 0x3d45
                && sub.bits == 0x03cc_f0fa
                && wide.bits == 0x020c_5744
                && end.bits == 0x1c67
                && self.regs.ilc <= 0x1000,
            "unrecognized dual store loop"
        );
        self.check_budget(self.regs.ilc)?;
        for i in 0..self.regs.ilc {
            self.retire()?;
            self.begin_writes();
            self.operation(pair)?;
            self.progress.paired += 1;
            if i == 0 {
                self.operation(sub)?;
            }
            self.operation(wide)?;
            self.commit()?;
            self.clock += 1;
            self.progress.packets += 1;
        }
        self.pc = end.next;
        Ok(())
    }

    pub(super) fn clear_loop(&mut self) -> Result<()> {
        let store = fetch(&self.memory.bytes, self.pc)?;
        let end = fetch(&self.memory.bytes, store.next)?;
        let stack = self.pc == 0x1182_6eb8;
        let expected = if stack || self.pc == 0x1182_838e {
            (0x0e34, 0x1c67)
        } else {
            (0x020c_3674, 0x0803_4000)
        };
        ensure!(
            (store.bits, end.bits) == expected
                && !store.parallel
                && !end.parallel
                && self.regs.ilc <= if stack { 0x8000 } else { 0x1000 },
            "unexpected DSP clearing loop"
        );
        self.check_budget(self.regs.ilc)?;
        for _ in 0..self.regs.ilc {
            self.retire()?;
            self.begin_writes();
            self.operation(store)?;
            self.commit()?;
            self.clock += 1;
            if stack {
                self.progress.task_bytes += 1;
            } else if self.pc == 0x1181_c6a8 {
                self.progress.cleared += 1;
            }
            self.progress.packets += 1;
        }
        self.pc = end.next;
        Ok(())
    }

    // Issue the actual LDNDW and STNDW instructions every two cycles.
    // Five cycles of separation let each store consume its own load.
    pub(super) fn copy_loop(&mut self) -> Result<()> {
        if self.pc == 0x8000_70b0 {
            return self.shared_frame_loop();
        }
        if matches!(self.pc, 0x1180_04f0 | 0x1180_1b4c | 0x1180_1b7a) {
            return self.dstar_frame_decode_loop();
        }
        if matches!(self.pc, 0x1181_1f60 | 0x1181_1faa | 0x1182_03ae) {
            return self.dv_loop();
        }
        if self.pc == 0x1180_d6a6 {
            return self.dstar_scatter_loop();
        }
        if self.pc == 0x1182_524e {
            return self.playback_loop();
        }
        if self.pc == 0x1182_52c6 {
            return self.recording_loop();
        }
        if matches!(self.pc, 0x1181_87c0 | 0x1181_8900) {
            return self.dstar_header_copy_loop();
        }
        if matches!(self.pc, 0x8000_3d4e | 0x8000_3dce) {
            return self.valid_header_copy_loop();
        }
        if self.pc == 0x1180_0274 {
            return self.dstar_frame_loop();
        }
        if self.pc == 0x1180_02c8 {
            return self.dstar_frame_next_loop();
        }
        if self.pc == 0x1180_0314 {
            return self.dstar_frame_tail_loop();
        }
        if self.pc == 0x1180_0476 {
            return self.dstar_frame_continue_loop();
        }
        if self.pc == 0x1180_8fea {
            return self.dv_bit_count_loop();
        }
        if self.pc == 0x1180_900c {
            return self.dv_nibble_count_loop();
        }
        if self.pc == 0x1181_4796 {
            return self.aprs_9600_loop();
        }
        if self.pc == 0x1181_48cc {
            return self.aprs_9600_copy_loop();
        }
        if self.pc == 0xc203_7a56 {
            return self.worker_frame_loop();
        }
        let count = self.regs.ilc;
        ensure!(
            (1..=0x8000).contains(&count),
            "invalid DSP loop count {count}"
        );
        let base = self.pc;
        let load = fetch(&self.memory.bytes, base)?;
        let store = fetch(&self.memory.bytes, base + 16)?;
        ensure!(
            load.bits == 0x0390_37a4
                && !load.parallel
                && !load.short
                && self.memory.load(base + 4, 4)? == 0x4000
                && self.memory.load(base + 8, 4)? == 0
                && self.memory.load(base + 12, 4)? == 0x34001
                && store.bits == 0x0394_3774
                && !store.parallel
                && !store.short,
            "unsupported DSP copy loop at {base:#010x}"
        );
        self.check_budget(2 * count)?;
        self.progress.loops += 1;
        self.progress.iterations += count;
        for cycle in 0..2 * count + 4 {
            self.retire()?;
            let put = cycle >= 5 && cycle % 2 == 1;
            if put || (cycle % 2 == 0 && cycle < 2 * count) {
                self.begin_writes();
                self.operation(if put { store } else { load })?;
                self.commit()?;
                self.progress.packets += 1;
            }
            self.clock += 1;
        }
        self.pc = store.next;
        Ok(())
    }

    // The DV receive path counts the set bits of A3 ^ A4. The SPLOOP has
    // two stages: stage 0 shifts A5 and extracts its low bit into A3;
    // stage 1 adds A3 to A4. SPMASK L1 runs the zeroing move once.
    fn dv_bit_count_loop(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let marker = fetch(&self.memory.bytes, 0x1180_8fe8)?;
        let mask = fetch(&self.memory.bytes, 0x1180_8fea)?;
        let zero = fetch(&self.memory.bytes, 0x1180_8fec)?;
        let shift = fetch(&self.memory.bytes, 0x1180_8fee)?;
        let bit = fetch(&self.memory.bytes, 0x1180_8ff0)?;
        let kernel = fetch(&self.memory.bytes, 0x1180_8ff4)?;
        let add = fetch(&self.memory.bytes, 0x1180_8ff6)?;
        ensure!(
            self.memory.load(0x1180_8ffc, 4)? == u64::from(0xed80_04e0_u32)
                && marker.bits == 0x0c66
                && marker.short
                && !marker.parallel
                && marker.next == 0x1180_8fea
                && mask.bits == 0x2c67
                && mask.short
                && mask.parallel
                && mask.next == 0x1180_8fec
                && zero.bits == 0x0626
                && zero.short
                && zero.parallel
                && zero.next == 0x1180_8fee
                && shift.bits == 0x26c2
                && shift.short
                && shift.parallel
                && shift.next == 0x1180_8ff0
                && bit.bits == 0x0194_29f0
                && !bit.short
                && !bit.parallel
                && bit.next == 0x1180_8ff4
                && kernel.bits == 0x1c67
                && kernel.short
                && kernel.parallel
                && kernel.next == 0x1180_8ff6
                && add.bits == 0x6240
                && add.short
                && !add.parallel
                && add.next == 0x1180_8ff8,
            "unexpected DSP bit-count loop at {:#010x}",
            self.pc
        );
        ensure!(
            self.regs.ilc == 32,
            "unexpected DSP bit-count loop count {}",
            self.regs.ilc
        );
        self.check_budget(33)?;
        self.progress.loops += 1;
        self.progress.iterations += 32;
        self.shared_packet([zero, shift, bit])?;
        for _ in 1..32 {
            self.shared_packet([shift, bit, add])?;
        }
        self.shared_packet([add])?;
        self.regs.ilc = 0;
        self.pc = add.next;
        self.check_loop_entry()
    }

    // The DV receive path also counts the set bits of B4 in a five-stage
    // SPLOOPD 2 loop. Four accumulators collect bits 0..3 of each nibble
    // while SPMASK runs the zeroing moves once.
    fn dv_nibble_count_loop(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        ensure!(
            self.regs.ilc == 6,
            "unexpected DSP nibble-count loop count {}",
            self.regs.ilc
        );
        ensure!(
            self.memory.load(0x1180_901c, 4)? == u64::from(0xed80_38d0_u32)
                && self.memory.load(0x1180_903c, 4)? == u64::from(0xeac0_2238_u32)
                && self.memory.load(0x1180_905c, 4)? == u64::from(0xee20_0000_u32),
            "unexpected DSP nibble-count headers"
        );
        let marker = fetch(&self.memory.bytes, 0x1180_9008)?;
        let setup = fetch(&self.memory.bytes, 0x1180_900a)?;
        let mask0 = fetch(&self.memory.bytes, 0x1180_900c)?;
        let clear_b6 = fetch(&self.memory.bytes, 0x1180_900e)?;
        let bit1 = fetch(&self.memory.bytes, 0x1180_9010)?;
        let reset_b7 = fetch(&self.memory.bytes, 0x1180_9014)?;
        let mask1 = fetch(&self.memory.bytes, 0x1180_9016)?;
        let copy_b4 = fetch(&self.memory.bytes, 0x1180_9018)?;
        let sum_b7 = fetch(&self.memory.bytes, 0x1180_901a)?;
        let bit0 = fetch(&self.memory.bytes, 0x1180_9020)?;
        let shift_b4 = fetch(&self.memory.bytes, 0x1180_9024)?;
        let mask2 = fetch(&self.memory.bytes, 0x1180_9026)?;
        let init_a6 = fetch(&self.memory.bytes, 0x1180_9028)?;
        let wipe_a5 = fetch(&self.memory.bytes, 0x1180_902a)?;
        let bit2 = fetch(&self.memory.bytes, 0x1180_902c)?;
        let total_b6 = fetch(&self.memory.bytes, 0x1180_9030)?;
        let accumulate_a5 = fetch(&self.memory.bytes, 0x1180_9032)?;
        let bit3 = fetch(&self.memory.bytes, 0x1180_9034)?;
        let copy_b4_2 = fetch(&self.memory.bytes, 0x1180_9038)?;
        let kernel = fetch(&self.memory.bytes, 0x1180_903a)?;
        let result_a6 = fetch(&self.memory.bytes, 0x1180_9040)?;
        expect_nibble_op(marker, 0x0ce7, true, true, 0x1180_900a, "marker")?;
        expect_nibble_op(setup, 0xdb6f, true, false, 0x1180_900c, "setup")?;
        expect_nibble_op(mask0, 0xace6, true, true, 0x1180_900e, "mask")?;
        expect_nibble_op(clear_b6, 0x0727, true, true, 0x1180_9010, "zero")?;
        expect_nibble_op(bit1, 0x0293_df0a, false, true, 0x1180_9014, "bit")?;
        expect_nibble_op(reset_b7, 0x1bf7, true, false, 0x1180_9016, "zero")?;
        expect_nibble_op(mask1, 0x2c67, true, true, 0x1180_9018, "mask")?;
        expect_nibble_op(copy_b4, 0x7246, true, true, 0x1180_901a, "copy")?;
        expect_nibble_op(sum_b7, 0xa3f1, true, true, 0x1180_9020, "add")?;
        expect_nibble_op(bit0, 0x0290_29f2, false, true, 0x1180_9024, "bit")?;
        expect_nibble_op(shift_b4, 0x8643, true, false, 0x1180_9026, "shift")?;
        expect_nibble_op(mask2, 0x6c67, true, true, 0x1180_9028, "mask")?;
        expect_nibble_op(init_a6, 0x0726, true, true, 0x1180_902a, "zero")?;
        expect_nibble_op(wipe_a5, 0x1af6, true, true, 0x1180_902c, "zero")?;
        expect_nibble_op(bit2, 0x020f_bf08, false, true, 0x1180_9030, "bit")?;
        expect_nibble_op(total_b6, 0xa361, true, false, 0x1180_9032, "add")?;
        expect_nibble_op(accumulate_a5, 0x82d0, true, true, 0x1180_9034, "add")?;
        expect_nibble_op(bit3, 0x020f_9f08, false, true, 0x1180_9038, "bit")?;
        expect_nibble_op(copy_b4_2, 0x7256, true, false, 0x1180_903a, "copy")?;
        expect_nibble_op(kernel, 0x1c66, true, true, 0x1180_9040, "kernel")?;
        expect_nibble_op(result_a6, 0x8360, true, false, 0x1180_9042, "add")?;
        let count = 8_u32;
        let cycles = (count - 1) * 2 + 4 + 1;
        self.check_budget(cycles)?;
        self.progress.loops += 1;
        self.progress.iterations += count;
        let mut ops = Vec::with_capacity(8);
        for cycle in 0..cycles {
            ops.clear();
            match cycle {
                0 => ops.extend([clear_b6, reset_b7]),
                1 => ops.push(copy_b4),
                2 => ops.extend([init_a6, wipe_a5]),
                _ => {}
            }
            let active = |offset: u32| {
                (offset..offset + 2 * count).contains(&cycle) && (cycle - offset).is_multiple_of(2)
            };
            if active(0) {
                ops.push(bit1);
            }
            if active(1) {
                ops.extend([sum_b7, bit0, shift_b4]);
            }
            if active(2) {
                ops.extend([bit2, total_b6]);
            }
            if active(3) {
                ops.extend([accumulate_a5, bit3, copy_b4_2]);
            }
            if active(4) {
                ops.push(result_a6);
            }
            self.shared_packet(ops.iter().copied())?;
        }
        self.regs.ilc = 0;
        self.pc = result_a6.next;
        self.check_loop_entry()
    }
}

#[cfg(test)]
mod tests {
    use super::Cpu;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::{Context as _, Result};

    #[test]
    fn copy_loop_checks_the_markers_in_the_executing_region()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = 0x8000_2000;
        let mut dsp = Cpu::start(&vec![0; 0x4_2020], &Trace::default())?;
        // Put the loop in shared memory and the source and destination
        // at unaligned L2 addresses. The same offset in L2 has no markers.
        for (delta, value) in [
            (0, 0x0390_37a4),
            (4, 0x4000),
            (12, 0x34001),
            (16, 0x0394_3774),
        ] {
            dsp.memory.store(base + delta, 4, value)?;
        }
        let source = 0x1180_0001;
        let target = 0x1180_0043;
        let payload = 0x0123_4567_89ab_cdef;
        dsp.memory.store(source, 8, payload)?;
        dsp.regs.write(true, 4, source)?;
        dsp.regs.write(false, 5, target)?;
        dsp.regs.ilc = 1;
        dsp.pc = base;
        dsp.copy_loop()?;
        assert_eq!(dsp.memory.load(target, 8)?, payload);
        assert_eq!(dsp.pc, base + 20);

        dsp.pc = base;
        dsp.memory.store(base + 8, 4, 1)?;
        assert!(dsp.copy_loop().is_err(), "accepted a changed marker");
        assert_eq!(dsp.progress.loops, 1);
        Ok(())
    }

    fn bit_count_cpu() -> Result<Cpu> {
        let mut dsp = Cpu::start(&vec![0; 0x9000], &Trace::default())?;
        for (address, value) in [
            (0x1180_8fe0, 0x0290_6df9),
            (0x1180_8fe4, 0x020c_9dfa),
            (0x1180_8fe8, 0x2c67_0c66),
            (0x1180_8fec, 0x26c2_0626),
            (0x1180_8ff0, 0x0194_29f0),
            (0x1180_8ff4, 0x6240_1c67),
            (0x1180_8ff8, 0xd247_0c6e),
            (0x1180_8ffc, 0xed80_04e0),
        ] {
            dsp.memory.store(address, 4, value)?;
        }
        dsp.pc = 0x1180_8fea;
        dsp.regs.ilc = 32;
        Ok(dsp)
    }

    #[test]
    fn dv_bit_count_loop_counts_set_bits_and_clears_ilc() -> Result<(), Box<dyn std::error::Error>>
    {
        for (input, expected) in [
            (0x5555_7650_u32, 15_u32),
            (0xffff_ffff, 32),
            (0, 0),
            (0x8000_0001, 2),
        ] {
            let mut dsp = bit_count_cpu()?;
            dsp.regs.write(false, 3, 0xdead_beef)?;
            dsp.regs.write(false, 4, 0x1234_5678)?;
            dsp.regs.write(false, 5, input)?;
            dsp.copy_loop()?;
            assert_eq!(
                dsp.regs.read(false, 3)?,
                input >> 31,
                "wrong final bit in A3 for {input:#010x}"
            );
            assert_eq!(
                dsp.regs.read(false, 4)?,
                expected,
                "wrong popcount for {input:#010x}"
            );
            assert_eq!(
                dsp.regs.read(false, 5)?,
                0,
                "A5 not shifted out for {input:#010x}"
            );
            assert_eq!(dsp.regs.ilc, 0, "ILC not cleared");
            assert_eq!(dsp.pc, 0x1180_8ff8, "wrong return PC");
        }
        Ok(())
    }

    fn nibble_count_cpu() -> Result<Cpu> {
        let mut dsp = Cpu::start(&vec![0; 0x9060], &Trace::default())?;
        for (address, value) in [
            (0x1180_9000, 0x069b_180b),
            (0x1180_9004, 0x0318_a35a),
            (0x1180_9008, 0xdb6f_0ce7),
            (0x1180_900c, 0x0727_ace6),
            (0x1180_9010, 0x0293_df0b),
            (0x1180_9014, 0x2c67_1bf7),
            (0x1180_9018, 0xa3f1_7246),
            (0x1180_901c, 0xed80_38d0),
            (0x1180_9020, 0x0290_29f3),
            (0x1180_9024, 0x6c67_8643),
            (0x1180_9028, 0x1af6_0726),
            (0x1180_902c, 0x020f_bf09),
            (0x1180_9030, 0x82d0_a361),
            (0x1180_9034, 0x020f_9f09),
            (0x1180_9038, 0x1c66_7256),
            (0x1180_903c, 0xeac0_2238),
            (0x1180_9040, 0x0c6e_8360),
            (0x1180_9044, 0x0021_a9fa),
            (0x1180_9048, 0x2600_a35b),
            (0x1180_904c, 0x2000_1713),
            (0x1180_9050, 0xf330_f3ce),
            (0x1180_9054, 0xc1b0_a1b0),
            (0x1180_9058, 0xecb5_71e2),
            (0x1180_905c, 0xee20_0000),
        ] {
            dsp.memory.store(address, 4, value)?;
        }
        dsp.pc = 0x1180_900c;
        dsp.regs.ilc = 6;
        Ok(dsp)
    }

    #[test]
    fn dv_nibble_count_loop_counts_each_nibble_and_clears_ilc()
    -> Result<(), Box<dyn std::error::Error>> {
        for (input, a5, a6, b6, b7) in [
            (0xaaaa_aaaa_u32, 0_u32, 8_u32, 0_u32, 8_u32),
            (0xffff_ffff, 8, 8, 8, 8),
            (0, 0, 0, 0, 0),
            (0x1234_5678, 4, 1, 4, 4),
            (0x8000_0001, 0, 1, 1, 0),
        ] {
            let mut dsp = nibble_count_cpu()?;
            dsp.regs.write(false, 3, 0xdead_beef)?;
            dsp.regs.write(false, 4, 0x0f)?;
            dsp.regs.write(false, 5, 0x1234)?;
            dsp.regs.write(false, 6, 0x5678)?;
            dsp.regs.write(true, 4, input)?;
            dsp.regs.write(true, 5, 0x9abc)?;
            dsp.regs.write(true, 6, 6)?;
            dsp.regs.write(true, 7, 0xdef0)?;
            dsp.copy_loop()?;
            assert_eq!(
                dsp.regs.read(false, 3)?,
                0,
                "A3 not cleared for {input:#010x}"
            );
            assert_eq!(dsp.regs.read(false, 5)?, a5, "wrong A5 for {input:#010x}");
            assert_eq!(dsp.regs.read(false, 6)?, a6, "wrong A6 for {input:#010x}");
            assert_eq!(
                dsp.regs.read(true, 4)?,
                0,
                "B4 not shifted out for {input:#010x}"
            );
            assert_eq!(
                dsp.regs.read(true, 5)?,
                (input >> 28) & 1,
                "wrong final bit in B5 for {input:#010x}"
            );
            assert_eq!(dsp.regs.read(true, 6)?, b6, "wrong B6 for {input:#010x}");
            assert_eq!(dsp.regs.read(true, 7)?, b7, "wrong B7 for {input:#010x}");
            assert_eq!(
                a5 + a6 + b6 + b7,
                input.count_ones(),
                "wrong total popcount for {input:#010x}"
            );
            assert_eq!(dsp.regs.ilc, 0, "ILC not cleared");
            assert_eq!(dsp.pc, 0x1180_9042, "wrong return PC");
        }
        Ok(())
    }

    #[test]
    fn dv_nibble_count_loop_rejects_changed_markers_and_count()
    -> Result<(), Box<dyn std::error::Error>> {
        for (address, value) in [
            (0x1180_9008, 0xdb6f_0ce6),
            (0x1180_9008, 0xdb6e_0ce7),
            (0x1180_900c, 0x0727_ace7),
            (0x1180_900c, 0x0726_ace6),
            (0x1180_9010, 0x0293_df08),
            (0x1180_9014, 0x2c67_1bf6),
            (0x1180_9014, 0x2c66_1bf7),
            (0x1180_9018, 0xa3f1_7247),
            (0x1180_9018, 0xa3f0_7246),
            (0x1180_901c, 0xed80_38d1),
            (0x1180_9020, 0x0290_29f1),
            (0x1180_9024, 0x6c67_8642),
            (0x1180_9024, 0x6c66_8643),
            (0x1180_9028, 0x1af6_0727),
            (0x1180_9028, 0x1af7_0726),
            (0x1180_902c, 0x020f_bf0b),
            (0x1180_9030, 0x82d0_a360),
            (0x1180_9030, 0x82d1_a361),
            (0x1180_9034, 0x020f_9f0b),
            (0x1180_9038, 0x1c66_7257),
            (0x1180_9038, 0x1c67_7256),
            (0x1180_903c, 0xeac0_2239),
            (0x1180_9040, 0x0c6e_8361),
            (0x1180_905c, 0xee20_0001),
        ] {
            let mut dsp = nibble_count_cpu()?;
            dsp.memory.store(address, 4, value)?;
            dsp.regs.write(true, 4, 0xaaaa_aaaa)?;
            let error = dsp.copy_loop().err().context("accepted changed loop")?;
            assert!(
                error.to_string().contains("nibble-count"),
                "unexpected error at {address:#010x}: {error}"
            );
        }
        for count in [0, 5, 7, 8] {
            let mut dsp = nibble_count_cpu()?;
            dsp.regs.ilc = count;
            dsp.regs.write(true, 4, 0xaaaa_aaaa)?;
            assert!(dsp.copy_loop().is_err(), "accepted count {count}");
        }
        Ok(())
    }

    #[test]
    fn dv_bit_count_loop_rejects_changed_markers_and_count()
    -> Result<(), Box<dyn std::error::Error>> {
        for (address, value) in [
            (0x1180_8fe8, 0x2c67_0c67),
            (0x1180_8fe8, 0x2c66_0c66),
            (0x1180_8fec, 0x26c2_0627),
            (0x1180_8fec, 0x26c3_0626),
            (0x1180_8ff0, 0x0194_29f2),
            (0x1180_8ff4, 0x6240_1c66),
            (0x1180_8ff4, 0x6242_1c67),
            (0x1180_8ffc, 0xed80_04c0),
        ] {
            let mut dsp = bit_count_cpu()?;
            dsp.memory.store(address, 4, value)?;
            dsp.regs.write(false, 5, 0x5555_7650)?;
            let error = dsp.copy_loop().err().context("accepted changed loop")?;
            assert!(
                error.to_string().contains("bit-count loop"),
                "unexpected error: {error}"
            );
        }
        for count in [0, 31, 33, 64] {
            let mut dsp = bit_count_cpu()?;
            dsp.regs.ilc = count;
            dsp.regs.write(false, 5, 0x5555_7650)?;
            assert!(dsp.copy_loop().is_err(), "accepted count {count}");
        }
        Ok(())
    }
}
