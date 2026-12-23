// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The default receive mode passes the eight decimated samples to
//! a six-tap FIR. The guest reuses the original Q15 input buffer.

use super::{Cpu, Op};
use anyhow::{Result, ensure};

impl Cpu {
    pub(in crate::dsp::reset::engine::interrupt) fn short_fir(
        &mut self,
        filter: u32,
        input: u32,
    ) -> Result<[i16; 8]> {
        ensure!(
            self.pc == 0x1180_6548
                && self.regs.read(false, 11)? == filter
                && self.memory.load(filter + 0xa50, 1)? == 0
                && self.regs.read(true, 11)? == 255,
            "unsupported DSP receive mode"
        );
        self.until(0x1182_7560)?;
        let desc = self.regs.read(false, 4)?;
        let out = self.regs.read(true, 4)?;
        let history = filter + 0x1160;
        ensure!(
            desc == filter + 0x54
                && self.bank::<3>(desc)? == [0x1183_d468, history, 0x0006_0008]
                && self.regs.read(true, 3)? == 0x1180_65fc
                && self.regs.read(false, 6)? == input
                && out.checked_add(96) == Some(input)
                && input.checked_add(16).is_some(),
            "unexpected DSP six-tap FIR call"
        );
        // Slide the last five samples down, then append two doublewords
        // at byte offset ten. The new samples straddle word boundaries.
        let carry = self.halfwords::<5>(history + 16)?;
        let samples = self.halfwords::<8>(input)?;
        self.until(0x1182_66c0)?;
        self.until(0x1182_66ec)?;
        self.pipeline(0x1182_66f8, 1, 5, &[])?;
        self.until(0x1182_6706)?;
        self.pipeline(
            0x1182_6718,
            2,
            2,
            &[(0x1182_670c, 0x2c67), (0x1182_670e, 0x72c6)],
        )?;
        self.until(0x1182_7572)?;
        self.until(0x1181_cf60)?;
        ensure!(
            self.regs.read(false, 4)? == history
                && self.regs.read(true, 4)? == 0x1183_d468
                && self.regs.read(false, 6)? == out
                && self.regs.read(true, 6)? == 6
                && self.regs.read(false, 8)? == 8
                && self.halfwords(history)? == carry
                && self.halfwords(history + 10)? == samples,
            "unexpected DSP six-tap FIR window"
        );
        let first = self.memory.changes.len();
        self.until(0x1181_cf84)?;
        let _reload = self.loop_schedule()(0x0774_03a2, false)?;
        self.until(0x1181_cfa8)?;
        self.short_fir_kernel(2)?;
        self.until(0x1182_7588)?;
        self.until(0x1180_65fc)?;
        ensure!(
            self.memory
                .changes
                .iter()
                .skip(first)
                .map(|&(a, _)| a)
                .eq(out..out + 16),
            "incomplete DSP six-tap FIR output"
        );
        self.check_loop_entry()?;
        self.halfwords(out)
    }

    // The guest accumulates sets of four taps and computes four
    // adjacent outputs with DDOTPL2/DDOTPH2.
    pub(in crate::dsp::reset::engine::interrupt) fn short_fir_kernel(
        &mut self,
        iterations: u32,
    ) -> Result<()> {
        self.pipeline(
            0x1181_d080,
            3,
            iterations,
            &[
                (0x1181_cfb2, 0x2ce6),
                (0x1181_cfb4, 0x0c1d_005a),
                (0x1181_cfc0, 0x000f_0000),
                (0x1181_cfc4, 0x099b_9058),
                (0x1181_cfc8, 0x0e1c_405a),
                (0x1181_cfd0, 0x6fe7),
                (0x1181_cfd2, 0x2026),
                (0x1181_cfd4, 0x01fb_11e0),
                (0x1181_cfd8, 0x0000_5a5a),
                (0x1181_cfe0, 0x0c80_002a),
                (0x1181_cfe8, 0xa856),
                (0x1181_cfea, 0x2d67),
                (0x1181_cfec, 0xcad6_1008),
                (0x1181_cff0, 0x8a66),
                (0x1181_cff2, 0x2d66),
                (0x1181_d000, 0xca00_0028),
                (0x1181_d01c, 0x0013_0000),
                (0x1181_d020, 0x0b80_0028),
                (0x1181_d028, 0x2ee7),
                (0x1181_d02a, 0x07a7),
                (0x1181_d02c, 0x0480_002a),
                (0x1181_d038, 0x2f46),
                (0x1181_d03a, 0x2ee6),
                (0x1181_d040, 0x0d00_a35a),
                (0x1181_d044, 0x0400_002a),
                (0x1181_d048, 0x2f66),
                (0x1181_d04a, 0x0313),
                (0x1181_d04c, 0x0b00_0028),
                (0x1181_d050, 0x000b_0000),
                (0x1181_d054, 0x0d80_a35a),
            ],
        )
    }

    // As in the first filter, replay the unmasked loop body after
    // the guest resets the accumulators and advances its pointers.
    pub(in crate::dsp::reset::engine) fn short_fir_groups(
        &mut self,
        once: &[(u32, Op)],
        body: &[(u32, Op)],
        last: Op,
    ) -> Result<()> {
        // The outer reload count is A1 + 1, independent of the inner
        // length. Mode 2 runs ILC 14 with A1=5 (six groups); APRS 9600
        // runs ILC 7 with A1=5 (six groups); APRS F+5 runs ILC 5 or 14
        // with A1=2 (three groups). FM uses ILC 2 with A1=1 (two groups).
        let count = self.regs.ilc;
        let reload = self.regs.read(false, 1)?;
        let groups = match (count, reload) {
            (2, 1) => 2,
            (5 | 14, 2) => 3,
            (7 | 14, 5) => 6,
            _ => anyhow::bail!("wrong DSP Q15 FIR schedule"),
        };
        ensure!(
            self.regs.read(true, 29)? == count
                && last.next == 0x1181_d080
                && body.last().is_some_and(|&(n, _)| n == 15),
            "wrong DSP Q15 FIR schedule"
        );
        for remaining in (0..groups).rev() {
            ensure!(
                self.regs.read(false, 1)? == remaining && self.regs.read(true, 29)? == count,
                "wrong DSP Q15 FIR reload"
            );
            self.filter_loop(
                3,
                count,
                if remaining == groups - 1 { once } else { &[] },
                body,
                last,
            )?;
            self.until(0x1181_d0b0)?;
            let mut take = self.loop_schedule();
            let _reload = take(0x0003_2000, true)?;
            let coeff = take(0x0968_0fd8, true)?;
            let base = take(0x0363_d07a, true)?;
            let store = take(0x02e4_0374, false)?;
            self.check_budget(1)?;
            self.shared_packet([coeff, base, store])?;
            self.pc = store.next;
            self.until(0x1181_d0e4)?;
            for _ in 0..5 {
                self.issue()?;
            }
            ensure!(
                self.pc
                    == if remaining == 0 {
                        0x1181_d108
                    } else {
                        last.next
                    },
                "wrong DSP Q15 FIR branch"
            );
            self.check_loop_entry()?;
        }
        Ok(())
    }
}
