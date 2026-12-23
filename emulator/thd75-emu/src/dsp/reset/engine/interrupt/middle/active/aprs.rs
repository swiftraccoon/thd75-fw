// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Native APRS receive loop after the shared filter tail.

mod control;
mod schedule;
mod shift_loop;

use super::Cpu;
use crate::dsp::reset::packet::fetch;
use anyhow::{Context as _, Result, ensure};

// One expected instruction in the APRS copy setup schedule.
struct CopyOp {
    pc: u32,
    bits: u32,
    short: bool,
    parallel: bool,
    next: u32,
}

impl Cpu {
    // 0x1181c3a0: SPLOOPD II=4, Table 7-4 bias one. B30 = 11 gives
    // twelve iterations. The listed SPMASK setup and body opcodes are
    // checked before replay.
    pub(super) fn aprs_loop(&mut self) -> Result<()> {
        ensure!(self.pc == 0x1181_c3a0, "unexpected DSP APRS loop entry");
        ensure!(
            self.regs.read(true, 30)? == 11,
            "unexpected DSP APRS loop count"
        );
        self.pipeline(
            0x1181_c438,
            4,
            12,
            &[
                (0x1181_c3ac, 0x0023_0000),
                (0x1181_c3b0, 0x0feb_852a),
                (0x1181_c3b8, 0x0033_0000),
                (0x1181_c3c0, 0x029c_2b2a),
                (0x1181_c3c4, 0x031c_2b28),
                (0x1181_c3c8, 0x0033_0000),
                (0x1181_c3cc, 0x029e_c0ea),
                (0x1181_c3d0, 0x035e_c0e8),
                (0x1181_c3d4, 0x0023_0000),
                (0x1181_c3d8, 0x0f9e_11ea),
                (0x1181_c3dc, 0x002b_0000),
                (0x1181_c3e0, 0x007c_8ea2),
                (0x1181_c3e4, 0x9347),
                (0x1181_c3e6, 0x2d67),
                (0x1181_c3e8, 0x0980_a358),
                (0x1181_c3f0, 0xf2ce),
                (0x1181_c3f2, 0x2d66),
                (0x1181_c3f4, 0x2980_00a8),
                (0x1181_c404, 0x0043_0000),
                (0x1181_c408, 0x043d_1af0),
            ],
        )
    }

    // 0x1181c448: SPLOOPD II=2, Table 7-4 bias two. ILC = 10 gives
    // twelve iterations. The listed SPMASK setup and body opcodes are
    // checked before replay.
    pub(super) fn aprs_tail_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1181_c448,
            "unexpected DSP APRS tail loop entry"
        );
        ensure!(self.regs.ilc == 10, "unexpected DSP APRS tail loop count");
        self.pipeline(
            0x1181_c480,
            2,
            12,
            &[
                (0x1181_c452, 0x2d66),
                (0x1181_c454, 0x0464_f0a8),
                (0x1181_c458, 0x2d66),
                (0x1181_c460, 0x0420_3f68),
                (0x1181_c46e, 0x6c66),
                (0x1181_c470, 0x1480_1afc),
            ],
        )
    }

    // 0x11824224: plain SPLOOP II=2. ILC = 12 selects twelve iterations;
    // the listed SPMASK setup and body opcodes are checked before replay.
    pub(super) fn aprs_detect_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1182_4224,
            "unexpected DSP APRS detect loop entry"
        );
        ensure!(self.regs.ilc == 12, "unexpected DSP APRS detect loop count");
        self.pipeline(
            0x1182_4288,
            2,
            12,
            &[
                (0x1182_4236, 0x2c67),
                (0x1182_4238, 0x0480_a358),
                (0x1182_4240, 0x0013_0000),
                (0x1182_4244, 0x04a3_8068),
                (0x1182_4262, 0x2e66),
                (0x1182_4264, 0x924f),
                (0x1182_4266, 0x6c66),
                (0x1182_4268, 0x0210_4940),
            ],
        )
    }

    // 0x11824188: SPLOOPD II=4, Table 7-4 bias one. B5 = 3 or 7 gives
    // four or eight iterations. The listed SPMASK setup and body opcodes
    // are checked before replay.
    pub(super) fn aprs_pre_loop(&mut self) -> Result<()> {
        ensure!(self.pc == 0x1182_4188, "unexpected DSP APRS pre loop entry");
        let groups = self.regs.read(true, 5)?;
        ensure!(
            matches!(groups, 3 | 7),
            "unexpected DSP APRS pre loop count"
        );
        let count = groups
            .checked_add(1)
            .context("DSP APRS pre loop count overflow")?;
        self.pipeline(
            0x1182_41b4,
            4,
            count,
            &[
                (0x1182_418e, 0x2ce7),
                (0x1182_4190, 0xa346),
                (0x1182_4192, 0xb1c7),
                (0x1182_4198, 0x2c67),
                (0x1182_419a, 0x1a46),
                (0x1182_41a0, 0x2de7),
                (0x1182_41a2, 0x31c6),
                (0x1182_41a4, 0x01a5_01a0),
                (0x1182_41a8, 0x9487),
            ],
        )
    }

    // 0x118241c4: plain SPLOOP II=2. ILC = 3 or 6 selects three or six
    // iterations; the listed SPMASK setup and body opcodes are checked
    // before replay.
    pub(super) fn aprs_post_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1182_41c4,
            "unexpected DSP APRS post loop entry"
        );
        ensure!(
            matches!(self.regs.ilc, 3 | 6),
            "unexpected DSP APRS post loop count"
        );
        self.pipeline(
            0x1182_41d8,
            2,
            self.regs.ilc,
            &[(0x1182_41ce, 0x2c67), (0x1182_41d0, 0xd246)],
        )
    }

    // 0x1181bf04: SPLOOPD II=7, Table 7-4 bias one. B5 = 3 or 7 gives
    // four or eight coefficient groups; B31 must agree. The listed
    // SPMASK setup and body opcodes are checked before replay.
    pub(super) fn aprs_fir_loop(&mut self) -> Result<()> {
        ensure!(self.pc == 0x1181_bf04, "unexpected DSP APRS FIR loop entry");
        let groups = self.regs.read(true, 31)?;
        let expected = self
            .regs
            .read(true, 5)?
            .checked_add(1)
            .context("DSP APRS FIR group count overflow")?;
        ensure!(
            matches!(groups, 4 | 8) && groups == expected,
            "unexpected DSP APRS FIR group count"
        );
        self.pipeline(
            0x1181_c030,
            7,
            groups,
            &[
                (0x1181_bf0c, 0x000f_0000),
                (0x1181_bf10, 0x0878_0fda),
                (0x1181_bf14, 0x08eb_d078),
                (0x1181_bf20, 0x2ce7),
                (0x1181_bf22, 0x0ca0),
                (0x1181_bf24, 0x02fb_907a),
                (0x1181_bf32, 0x2c67),
                (0x1181_bf34, 0x0384_a358),
                (0x1181_bf40, 0x000b_0000),
                (0x1181_bf44, 0x0223_e05a),
                (0x1181_bf48, 0x0023_0000),
                (0x1181_bf4c, 0x0d9c_9ce2),
                (0x1181_bf50, 0xec66),
                (0x1181_bf52, 0xaf56),
                (0x1181_bf54, 0x0378_da42),
                (0x1181_bf64, 0xac66),
                (0x1181_bf66, 0x111d),
                (0x1181_bf78, 0x6c66),
                (0x1181_bf84, 0x0480_0040),
                (0x1181_bf9c, 0x0017_0000),
                (0x1181_bfa0, 0x0800_a358),
                (0x1181_bfa4, 0x0e20_16a0),
                (0x1181_bfb4, 0x000f_0000),
                (0x1181_bfb8, 0x0380_a358),
                (0x1181_bfd0, 0x036c_0fda),
                (0x1181_bfd4, 0x00b3_0000),
                (0x1181_bfd8, 0x0400_0028),
                (0x1181_bfdc, 0x046c_06a2),
                (0x1181_bfe0, 0x03ec_08f2),
                (0x1181_bff4, 0x00a3_0000),
                (0x1181_bff8, 0x08ec_08f2),
                (0x1181_bffc, 0x0ec6_2ff2),
            ],
        )
    }

    // 0x1180e308: plain SPLOOP II=2. ILC = 3 copies three doublewords to
    // the stack destination at A3; the destination must not overflow.
    pub(super) fn aprs_loop_two(&mut self) -> Result<()> {
        ensure!(self.pc == 0x1180_e308, "unexpected DSP APRS loop two entry");
        ensure!(self.regs.ilc == 3, "unexpected DSP APRS loop two count");
        let dst = self.regs.read(false, 3)?;
        ensure!(
            dst.checked_add(24).is_some(),
            "unexpected DSP APRS loop two destination"
        );
        self.pipeline(
            0x1180_e324,
            2,
            3,
            &[(0x1180_e314, 0x6c66), (0x1180_e316, 0x5db6)],
        )
    }

    // The wide control opcode at 0x1181cf84 only validates B29 before the
    // next instruction loads ILC from it. B29 selects 2, 5, 7 or 14 for
    // the following Q15 FIR. The generic decoder admits only the other
    // callers' counts, so validate and retire this packet here.
    pub(super) fn aprs_q15_reload(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1181_cf84,
            "unexpected DSP APRS Q15 reload entry"
        );
        let b29 = self.regs.read(true, 29)?;
        ensure!(
            matches!(b29, 2 | 5 | 7 | 14),
            "wrong DSP APRS Q15 FIR reload {b29}"
        );
        let reload = self.loop_schedule()(0x0774_03a2, false)?;
        ensure!(
            reload.next == 0x1181_cf88,
            "unexpected DSP APRS Q15 reload extent"
        );
        self.check_budget(1)?;
        self.retire()?;
        self.begin_writes();
        self.wait = 0;
        self.pc = reload.next;
        self.clock += 1;
        self.commit()?;
        self.progress.wide += 1;
        self.progress.packets += 1;
        Ok(())
    }

    // 0x1181cfa8: Q15 FIR loop with II=3. B29 and ILC must agree on 5, 7
    // or 14 iterations; the listed SPMASK setup and body opcodes are
    // checked before replay.
    pub(super) fn aprs_q15_fir_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1181_cfa8,
            "unexpected DSP APRS Q15 FIR loop entry"
        );
        let b29 = self.regs.read(true, 29)?;
        let ilc = self.regs.ilc;
        ensure!(
            matches!(b29, 5 | 7 | 14) && ilc == b29,
            "unexpected DSP APRS Q15 FIR length b29={b29} ilc={ilc}"
        );
        let a1 = self.regs.read(false, 1)?;
        self.pipeline(
            0x1181_d080,
            3,
            b29,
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
        .with_context(|| format!("DSP APRS Q15 FIR b29={b29} ilc={ilc} a1={a1}"))
    }

    // 0x11826706: plain SPLOOP II=2. ILC = 3 or 6 selects three or six
    // doubleword copies; the source must not overflow.
    pub(super) fn aprs_fir_window_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1182_6706,
            "unexpected DSP APRS FIR window loop entry"
        );
        let count = self.regs.ilc;
        ensure!(
            matches!(count, 3 | 6),
            "unexpected DSP APRS FIR window count {count}"
        );
        let src = self.regs.read(false, 6)?;
        let bytes = count
            .checked_mul(8)
            .context("DSP APRS FIR window size overflow")?;
        ensure!(
            src.checked_add(bytes).is_some(),
            "unexpected DSP APRS FIR window source"
        );
        self.pipeline(
            0x1182_6718,
            2,
            count,
            &[(0x1182_670c, 0x2c67), (0x1182_670e, 0x72c6)],
        )
    }

    // 0x118266ec: plain SPLOOP II=1. ILC selects 16, 27 or 54 halfword
    // copies; the six setup instructions are checked before the pipeline
    // runs.
    pub(super) fn aprs_copy_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1182_66ec,
            "unexpected DSP APRS copy loop entry"
        );
        let count = self.regs.ilc;
        ensure!(
            matches!(count, 16 | 27 | 54),
            "unexpected DSP APRS copy loop count {count}"
        );
        let src = self.regs.read(true, 4)?;
        let dst = self.regs.read(true, 5)?;
        let bytes = count
            .checked_mul(2)
            .context("DSP APRS copy size overflow")?;
        ensure!(
            src.is_multiple_of(2)
                && dst.is_multiple_of(2)
                && src.checked_add(bytes).is_some()
                && dst.checked_add(bytes).is_some(),
            "unexpected DSP APRS copy loop pointers"
        );
        self.aprs_copy_schedule()?;
        self.pipeline(0x1182_66f8, 1, count, &[])
    }

    // The 0x118266ee setup copies B4 to A4 before the repeated halfword
    // load. The 9600 descriptor selects 28 taps and 24 samples per block,
    // so the caller sets ILC = 27 and B4 = B5 + 48 bytes for 54 bytes.
    fn aprs_copy_schedule(&self) -> Result<()> {
        for entry in [
            CopyOp {
                pc: 0x1182_66ec,
                bits: 0x0c66,
                short: true,
                parallel: true,
                next: 0x1182_66ee,
            },
            CopyOp {
                pc: 0x1182_66ee,
                bits: 0x9246,
                short: true,
                parallel: false,
                next: 0x1182_66f0,
            },
            CopyOp {
                pc: 0x1182_66f0,
                bits: 0x0e3c,
                short: true,
                parallel: false,
                next: 0x1182_66f2,
            },
            CopyOp {
                pc: 0x1182_66f2,
                bits: 0x91c7,
                short: true,
                parallel: false,
                next: 0x1182_66f4,
            },
            CopyOp {
                pc: 0x1182_66f4,
                bits: 0xdc66,
                short: true,
                parallel: true,
                next: 0x1182_66f6,
            },
            CopyOp {
                pc: 0x1182_66f6,
                bits: 0x1ec5,
                short: true,
                parallel: false,
                next: 0x1182_66f8,
            },
        ] {
            let op = fetch(&self.memory.bytes, entry.pc)?;
            ensure!(
                op.pc == entry.pc
                    && op.bits == entry.bits
                    && op.short == entry.short
                    && op.parallel == entry.parallel
                    && op.next == entry.next,
                "unexpected DSP APRS copy op at {:#010x}",
                entry.pc
            );
        }
        Ok(())
    }

    // 0x1180e290: plain SPLOOP II=1. Six iterations copy one halfword per
    // source stride; the pointers must be aligned and in range.
    pub(super) fn aprs_demod_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e290,
            "unexpected DSP APRS demod loop entry"
        );
        let src = self.regs.read(false, 4)?;
        let fill = self.regs.read(false, 5)?;
        let dst = self.regs.read(true, 6)?;
        ensure!(
            src.is_multiple_of(2)
                && fill.is_multiple_of(2)
                && dst.is_multiple_of(2)
                && src.checked_add(48).is_some()
                && fill.checked_add(2).is_some()
                && dst.checked_add(12).is_some(),
            "unexpected DSP APRS demod pointers"
        );
        // SPMASK S2 at 0x1180e2a2 masks only the S2 move at 0x1180e2a4.
        // The L2 move at 0x1180e2a6 repeats so every store sees the
        // newly loaded sample.
        self.pipeline(
            0x1180_e2ac,
            1,
            6,
            &[(0x1180_e2a2, 0x2e66), (0x1180_e2a4, 0xa34f)],
        )
    }

    // 0x1180e74c: SPLOOPD II=1, Table 7-4 bias four. B6 = 2 gives six
    // iterations; no SPMASK setup is listed.
    pub(super) fn aprs_voice_loop(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e74c,
            "unexpected DSP APRS voice loop entry"
        );
        ensure!(
            self.regs.read(true, 6)? == 2,
            "unexpected DSP APRS voice loop count"
        );
        self.pipeline(0x1180_e764, 1, 6, &[])
    }

    // 0x1180e776: SPLOOPD II=3, Table 7-4 bias two. ILC = 4 gives six
    // iterations; the listed SPMASK setup and body opcodes are checked
    // before replay.
    pub(super) fn aprs_voice_loop_two(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e776,
            "unexpected DSP APRS voice loop two entry"
        );
        ensure!(
            self.regs.ilc == 4,
            "unexpected DSP APRS voice loop two count"
        );
        self.pipeline(
            0x1180_e7ac,
            3,
            6,
            &[
                (0x1180_e786, 0x2c67),
                (0x1180_e788, 0xd6c0),
                (0x1180_e78a, 0xac67),
                (0x1180_e78c, 0x96d0),
                (0x1180_e794, 0x0314_4942),
            ],
        )
    }

    // 0x1180e7c4: SPLOOPD II=3, Table 7-4 bias two. ILC = 4 gives six
    // iterations; the listed SPMASK setup and body opcodes are checked
    // before replay.
    pub(super) fn aprs_voice_loop_three(&mut self) -> Result<()> {
        ensure!(
            self.pc == 0x1180_e7c4,
            "unexpected DSP APRS voice loop three entry"
        );
        ensure!(
            self.regs.ilc == 4,
            "unexpected DSP APRS voice loop three count"
        );
        self.pipeline(
            0x1180_e7f4,
            3,
            6,
            &[
                (0x1180_e7ca, 0x2ce6),
                (0x1180_e7cc, 0x56e1),
                (0x1180_e7ce, 0x2ce7),
                (0x1180_e7d0, 0xb2c7),
                (0x1180_e7d2, 0xc6c0),
                (0x1180_e7d4, 0x2c67),
                (0x1180_e7d6, 0x86d0),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Result;

    fn fresh() -> Result<Cpu> {
        Cpu::start(&[0; 32], &Trace::default())
    }

    fn sections(target: u32) -> Result<Cpu> {
        use anyhow::Context as _;
        use std::{env, path::PathBuf};
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        Cpu::start(
            &data,
            &Trace {
                target,
                ..Trace::default()
            },
        )
    }

    #[test]
    fn aprs_loops_reject_wrong_entry_and_count() -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = fresh()?;
        cpu.pc = 0x1181_c3a0;
        cpu.regs.write(true, 30, 12)?;
        assert!(cpu.aprs_loop().is_err(), "accepted wrong APRS loop count");
        cpu.pc = 0x1181_c3a1;
        assert!(cpu.aprs_loop().is_err(), "accepted wrong APRS loop entry");

        let mut cpu = fresh()?;
        cpu.pc = 0x1181_c448;
        cpu.regs.ilc = 11;
        assert!(
            cpu.aprs_tail_loop().is_err(),
            "accepted wrong APRS tail count"
        );
        cpu.pc = 0x1181_c449;
        assert!(
            cpu.aprs_tail_loop().is_err(),
            "accepted wrong APRS tail entry"
        );

        let mut cpu = fresh()?;
        cpu.pc = 0x1182_4224;
        cpu.regs.ilc = 11;
        assert!(
            cpu.aprs_detect_loop().is_err(),
            "accepted wrong APRS detect count"
        );
        cpu.pc = 0x1182_4225;
        assert!(
            cpu.aprs_detect_loop().is_err(),
            "accepted wrong APRS detect entry"
        );

        for bad in [2_u32, 5] {
            let mut cpu = fresh()?;
            cpu.pc = 0x1182_4188;
            cpu.regs.write(true, 5, bad)?;
            assert!(
                cpu.aprs_pre_loop().is_err(),
                "accepted wrong APRS pre count {bad}"
            );
        }
        let mut cpu = fresh()?;
        cpu.pc = 0x1182_4189;
        cpu.regs.write(true, 5, 3)?;
        assert!(
            cpu.aprs_pre_loop().is_err(),
            "accepted wrong APRS pre entry"
        );

        for bad in [4_u32, 5] {
            let mut cpu = fresh()?;
            cpu.pc = 0x1182_41c4;
            cpu.regs.ilc = bad;
            assert!(
                cpu.aprs_post_loop().is_err(),
                "accepted wrong APRS post count {bad}"
            );
        }
        let mut cpu = fresh()?;
        cpu.pc = 0x1182_41c5;
        cpu.regs.ilc = 6;
        assert!(
            cpu.aprs_post_loop().is_err(),
            "accepted wrong APRS post entry"
        );
        Ok(())
    }

    #[test]
    fn aprs_fir_and_voice_loops_reject_wrong_entry_and_count()
    -> Result<(), Box<dyn std::error::Error>> {
        for (groups, b5) in [(3_u32, 3_u32), (4, 2), (4, 4), (8, 6)] {
            let mut cpu = fresh()?;
            cpu.pc = 0x1181_bf04;
            cpu.regs.write(true, 31, groups)?;
            cpu.regs.write(true, 5, b5)?;
            assert!(
                cpu.aprs_fir_loop().is_err(),
                "accepted wrong APRS FIR groups {groups} with B5 {b5}"
            );
        }
        let mut cpu = fresh()?;
        cpu.pc = 0x1181_bf05;
        cpu.regs.write(true, 31, 4)?;
        cpu.regs.write(true, 5, 3)?;
        assert!(
            cpu.aprs_fir_loop().is_err(),
            "accepted wrong APRS FIR entry"
        );

        let mut cpu = fresh()?;
        cpu.pc = 0x1180_e74c;
        cpu.regs.write(true, 6, 1)?;
        assert!(
            cpu.aprs_voice_loop().is_err(),
            "accepted wrong APRS voice count"
        );
        cpu.pc = 0x1180_e74d;
        assert!(
            cpu.aprs_voice_loop().is_err(),
            "accepted wrong APRS voice entry"
        );

        let mut cpu = fresh()?;
        cpu.pc = 0x1180_e776;
        cpu.regs.ilc = 3;
        assert!(
            cpu.aprs_voice_loop_two().is_err(),
            "accepted wrong APRS voice two count"
        );
        cpu.pc = 0x1180_e777;
        assert!(
            cpu.aprs_voice_loop_two().is_err(),
            "accepted wrong APRS voice two entry"
        );

        let mut cpu = fresh()?;
        cpu.pc = 0x1180_e7c4;
        cpu.regs.ilc = 3;
        assert!(
            cpu.aprs_voice_loop_three().is_err(),
            "accepted wrong APRS voice three count"
        );
        cpu.pc = 0x1180_e7c5;
        assert!(
            cpu.aprs_voice_loop_three().is_err(),
            "accepted wrong APRS voice three entry"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_new_loops_reject_wrong_entry_and_count() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1180_e290)?;

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e291;
        assert!(
            cpu.aprs_demod_loop().is_err(),
            "accepted wrong APRS demod entry"
        );
        let mut cpu = base.clone();
        cpu.pc = 0x1180_e290;
        cpu.regs.write(false, 4, 0x1183_1000)?;
        cpu.regs.write(false, 5, 0x1183_0000)?;
        cpu.regs.write(false, 6, 3)?;
        cpu.regs.write(true, 6, 0x1183_2000)?;
        cpu.regs.write(true, 8, 0)?;
        assert!(
            cpu.aprs_demod_loop().is_err(),
            "accepted wrong APRS demod count"
        );
        let mut cpu = base.clone();
        cpu.pc = 0x1180_e290;
        cpu.regs.write(false, 4, 0x1183_1001)?;
        cpu.regs.write(false, 5, 0x1183_0000)?;
        cpu.regs.write(false, 6, 2)?;
        cpu.regs.write(true, 6, 0x1183_2000)?;
        cpu.regs.write(true, 8, 0)?;
        assert!(
            cpu.aprs_demod_loop().is_err(),
            "accepted misaligned APRS demod source"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e308;
        cpu.regs.ilc = 2;
        cpu.regs.write(false, 3, 0x1183_2000)?;
        assert!(
            cpu.aprs_loop_two().is_err(),
            "accepted wrong APRS loop two count"
        );
        cpu.pc = 0x1180_e309;
        cpu.regs.ilc = 3;
        assert!(
            cpu.aprs_loop_two().is_err(),
            "accepted wrong APRS loop two entry"
        );

        for bad in [0_u32, 15, 17, 26, 28, 53, 55] {
            let mut cpu = base.clone();
            cpu.pc = 0x1182_66ec;
            cpu.regs.ilc = bad;
            cpu.regs.write(true, 4, 0x1183_1000)?;
            cpu.regs.write(true, 5, 0x1183_2000)?;
            assert!(
                cpu.aprs_copy_loop().is_err(),
                "accepted wrong APRS copy count {bad}"
            );
        }
        let mut cpu = base.clone();
        cpu.pc = 0x1182_66ec;
        cpu.regs.ilc = 16;
        cpu.regs.write(true, 4, 0x1183_1001)?;
        cpu.regs.write(true, 5, 0x1183_2000)?;
        assert!(
            cpu.aprs_copy_loop().is_err(),
            "accepted misaligned APRS copy source"
        );
        cpu.pc = 0x1182_66ed;
        cpu.regs.write(true, 4, 0x1183_1000)?;
        assert!(
            cpu.aprs_copy_loop().is_err(),
            "accepted wrong APRS copy entry"
        );

        for bad in [2_u32, 4, 5, 7] {
            let mut cpu = base.clone();
            cpu.pc = 0x1182_6706;
            cpu.regs.ilc = bad;
            cpu.regs.write(false, 6, 0x1183_1000)?;
            assert!(
                cpu.aprs_fir_window_loop().is_err(),
                "accepted wrong APRS FIR window count {bad}"
            );
        }
        let mut cpu = base;
        cpu.pc = 0x1182_6707;
        cpu.regs.ilc = 3;
        assert!(
            cpu.aprs_fir_window_loop().is_err(),
            "accepted wrong APRS FIR window entry"
        );
        Ok(())
    }

    fn aprs_9600_fir_cpu(
        taps: Option<&[i16; 28]>,
        window: Option<&[i16; 51]>,
        history: u32,
    ) -> Result<(Cpu, u32)> {
        const SP: u32 = 0x1183_e2b0;
        const INPUT: u32 = SP + 296;
        const FILTER: u32 = 0x1182_d5e0;
        const TAPS: u32 = 0x1183_d468;
        const HISTORY: u32 = 0x1182_e740;
        const DESC: u32 = 0x1182_d634;
        let mut cpu = sections(0x1180_6548)?;
        cpu.regs.write(true, 15, SP)?;
        cpu.pc = 0x1180_6548;
        cpu.regs.write(false, 11, FILTER)?;
        cpu.regs.write(false, 12, DESC)?;
        cpu.regs.write(true, 11, 255)?;
        cpu.memory.store(0x1182_e030, 1, 0)?;
        for (offset, value) in [(0, TAPS), (4, history), (8, 0x001c_0018)] {
            cpu.memory.store(DESC + offset, 4, u64::from(value))?;
        }
        if let Some(taps) = taps {
            for (i, &tap) in (0_u32..).zip(taps) {
                cpu.memory
                    .store(TAPS + 2 * i, 2, u64::from(tap.cast_unsigned()))?;
            }
        }
        if let Some(window) = window {
            for (i, &sample) in (0_u32..).zip(window) {
                let ptr = if i < 27 {
                    HISTORY + 48 + 2 * i
                } else {
                    INPUT + 96 + 2 * (i - 27)
                };
                cpu.memory
                    .store(ptr, 2, u64::from(sample.cast_unsigned()))?;
            }
        }
        cpu.until(0x1182_7560)?;
        let out = cpu.regs.read(true, 4)?;
        cpu.until(0x1182_66c0)?;
        cpu.until(0x1182_66ec)?;
        cpu.pipeline(0x1182_66f8, 1, 27, &[])?;
        cpu.until(0x1182_6706)?;
        cpu.pipeline(
            0x1182_6718,
            2,
            6,
            &[(0x1182_670c, 0x2c67), (0x1182_670e, 0x72c6)],
        )?;
        cpu.until(0x1182_7572)?;
        cpu.until(0x1181_cf60)?;
        cpu.until(0x1181_cf84)?;
        cpu.aprs_q15_reload()?;
        cpu.until(0x1181_cfa8)?;
        Ok((cpu, out))
    }

    // Independent scalar model of the 28-tap Q15 kernel: each DDOTP
    // pair saturates to signed 32 bits, then the accumulators wrap.
    fn q15_scalar(window: &[i16; 51], taps: &[i16; 28]) -> Result<[i16; 24]> {
        let mut output = [0; 24];
        for (i, y) in output.iter_mut().enumerate() {
            let mut total = 0_i32;
            let mut samples = window.iter().skip(i);
            for (h0, h1) in taps.iter().step_by(2).zip(taps.iter().skip(1).step_by(2)) {
                let x0 = samples.next().context("short Q15 window")?;
                let x1 = samples.next().context("short Q15 window")?;
                let dot = i64::from(*x0) * i64::from(*h0) + i64::from(*x1) * i64::from(*h1);
                let dot = i32::try_from(dot.clamp(i64::from(i32::MIN), i64::from(i32::MAX)))?;
                total = total.wrapping_add(dot);
            }
            *y = u16::try_from((total >> 15) & 0xffff)?.cast_signed();
        }
        Ok(output)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_9600_fir_matches_signed_scalar_vectors() -> Result<(), Box<dyn std::error::Error>> {
        const HISTORY: u32 = 0x1182_e740;
        let stock_taps = sections(0x1183_d468)?.halfwords::<28>(0x1183_d468)?;
        let mut ramp = [0_i16; 51];
        for (i, sample) in (0..).zip(&mut ramp) {
            *sample = i16::try_from(i * 37 - 400)?;
        }
        let mut clipping = [0_i16; 51];
        clipping.fill(8000);
        let mut extreme = [0_i16; 51];
        extreme.fill(i16::MIN);
        let mut max = [0_i16; 51];
        max.fill(i16::MAX);
        let mut mixed = [0_i16; 51];
        mixed.fill(i16::MAX);
        let mut alternating = [0_i16; 51];
        for (i, sample) in (0_i16..).zip(&mut alternating) {
            *sample = if i % 3 == 0 {
                i16::MIN
            } else if i % 3 == 1 {
                i16::MAX
            } else {
                i
            };
        }
        let cases: [(&str, [i16; 28], [i16; 51]); 6] = [
            ("ramp", stock_taps, ramp),
            ("clipping", [8000; 28], clipping),
            ("extreme", [i16::MIN; 28], extreme),
            ("max", [i16::MAX; 28], max),
            ("mixed", [i16::MIN; 28], mixed),
            ("alternating", [i16::MIN; 28], alternating),
        ];
        for (name, taps, window) in cases {
            let (mut cpu, out) = aprs_9600_fir_cpu(Some(&taps), Some(&window), HISTORY)?;
            cpu.aprs_q15_fir_loop()?;
            assert_eq!(cpu.pc, 0x1181_d108, "{name} return");
            let expected = q15_scalar(&window, &taps)?;
            assert_eq!(cpu.halfwords::<24>(out)?, expected, "{name} output");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_9600_fir_preserves_schedules_and_rejects_corrupt_counts()
    -> Result<(), Box<dyn std::error::Error>> {
        const HISTORY: u32 = 0x1182_e740;
        let (base, _) = aprs_9600_fir_cpu(None, None, HISTORY)?;
        for (count, reload) in [(5_u32, 2_u32), (14, 2), (7, 5), (14, 5)] {
            let mut cpu = base.clone();
            cpu.regs.write(false, 1, reload)?;
            cpu.regs.write(true, 29, count)?;
            cpu.regs.ilc = count;
            cpu.aprs_q15_fir_loop()?;
            assert_eq!(
                cpu.pc, 0x1181_d108,
                "wrong Q15 FIR end for count {count} reload {reload}"
            );
        }
        for (count, reload) in [
            (5, 1),
            (5, 5),
            (7, 2),
            (7, 4),
            (7, 6),
            (14, 3),
            (14, 4),
            (14, 6),
        ] {
            let mut cpu = base.clone();
            cpu.regs.write(false, 1, reload)?;
            cpu.regs.write(true, 29, count)?;
            cpu.regs.ilc = count;
            let error = cpu
                .aprs_q15_fir_loop()
                .err()
                .context("accepted corrupt Q15 FIR schedule")?;
            assert!(
                format!("{error:#}").contains("wrong DSP Q15 FIR schedule"),
                "unexpected Q15 FIR error for count {count} reload {reload}: {error:#}"
            );
        }
        for (b29, ilc) in [(7, 6), (7, 8), (5, 7), (14, 5)] {
            let mut cpu = base.clone();
            cpu.regs.write(true, 29, b29)?;
            cpu.regs.ilc = ilc;
            assert!(
                cpu.aprs_q15_fir_loop().is_err(),
                "accepted Q15 FIR length b29={b29} ilc={ilc}"
            );
        }
        Ok(())
    }

    struct Bell202Fir {
        desc: u32,
        taps: u32,
        history: u32,
        input: u32,
        output: u32,
        tap_count: usize,
        padded_taps: usize,
        ilc: u32,
    }

    const BELL202_17: Bell202Fir = Bell202Fir {
        desc: 0x1183_5d78,
        taps: 0x1183_d200,
        history: 0x1183_6150,
        input: 0x1183_e178,
        output: 0x1183_e190,
        tap_count: 17,
        padded_taps: 20,
        ilc: 5,
    };

    const BELL202_55: Bell202Fir = Bell202Fir {
        desc: 0x1183_5d88,
        taps: 0x1183_c600,
        history: 0x1183_6190,
        input: 0x1183_e178,
        output: 0x1183_6220,
        tap_count: 55,
        padded_taps: 56,
        ilc: 14,
    };

    fn read_halfwords(cpu: &Cpu, start: u32, count: usize) -> Result<Vec<i16>> {
        let mut samples = Vec::with_capacity(count);
        for i in 0..count {
            let address = start + 2 * u32::try_from(i)?;
            samples.push(u16::try_from(cpu.memory.load(address, 2)?)?.cast_signed());
        }
        Ok(samples)
    }

    // Independent scalar model of the 12-output Q15 kernel. Each DDOTP
    // pair saturates to signed 32 bits, then the accumulators wrap.
    fn q15_scalar_12(window: &[i16], taps: &[i16]) -> Result<[i16; 12]> {
        let mut output = [0; 12];
        for (i, y) in output.iter_mut().enumerate() {
            let mut total = 0_i32;
            let mut samples = window.iter().skip(i);
            for (h0, h1) in taps.iter().step_by(2).zip(taps.iter().skip(1).step_by(2)) {
                let x0 = samples.next().context("short Q15 window")?;
                let x1 = samples.next().context("short Q15 window")?;
                let dot = i64::from(*x0) * i64::from(*h0) + i64::from(*x1) * i64::from(*h1);
                let dot = i32::try_from(dot.clamp(i64::from(i32::MIN), i64::from(i32::MAX)))?;
                total = total.wrapping_add(dot);
            }
            *y = u16::try_from((total >> 15) & 0xffff)?.cast_signed();
        }
        Ok(output)
    }

    fn bell202_taps(layout: &Bell202Fir, edge: i16) -> Result<Vec<i16>> {
        let mut taps = Vec::with_capacity(layout.padded_taps);
        for i in 0..layout.padded_taps {
            let tap = if i == layout.tap_count - 1 {
                edge
            } else if i >= layout.tap_count {
                i16::try_from(0x0400 + 0x0200 * (i - layout.tap_count))?
            } else {
                (i16::try_from(i % 7)? - 3) * 0x0800
            };
            taps.push(tap);
        }
        Ok(taps)
    }

    fn bell202_old(layout: &Bell202Fir) -> Result<Vec<i16>> {
        let mut old = Vec::with_capacity(layout.tap_count - 1);
        for i in 0..layout.tap_count - 1 {
            old.push((i16::try_from(i % 5)? - 2) * 0x0800);
        }
        Ok(old)
    }

    fn bell202_new(edge: i16) -> Result<Vec<i16>> {
        let mut new = Vec::with_capacity(12);
        for i in 0..12 {
            let sample = if i == 11 {
                edge
            } else if i % 2 == 0 {
                i16::try_from(0x2000 >> (i / 2))?
            } else {
                -i16::try_from(0x2000 >> (i / 2))?
            };
            new.push(sample);
        }
        Ok(new)
    }

    fn bell202_padded(layout: &Bell202Fir, offset: i16) -> Result<Vec<i16>> {
        let mut padded = Vec::with_capacity(layout.padded_taps - layout.tap_count);
        for i in 0..layout.padded_taps - layout.tap_count {
            padded.push(i16::try_from(0x0100 + i)? + offset);
        }
        Ok(padded)
    }

    fn bell202_fir_cpu(
        layout: &Bell202Fir,
        taps: &[i16],
        old: &[i16],
        new: &[i16],
        padded: &[i16],
    ) -> Result<Cpu> {
        let mut cpu = sections(0x1182_7560)?;
        cpu.regs.write(false, 4, layout.desc)?;
        cpu.regs.write(false, 6, layout.input)?;
        cpu.regs.write(true, 4, layout.output)?;
        let shape = (u32::try_from(layout.tap_count)? << 16) | 0x000c;
        for (offset, value) in [(0, layout.taps), (4, layout.history), (8, shape)] {
            cpu.memory
                .store(layout.desc + offset, 4, u64::from(value))?;
        }
        for (i, &tap) in (0_u32..).zip(taps) {
            cpu.memory
                .store(layout.taps + 2 * i, 2, u64::from(tap.cast_unsigned()))?;
        }
        for (i, &sample) in (0_u32..).zip(old) {
            cpu.memory.store(
                layout.history + 24 + 2 * i,
                2,
                u64::from(sample.cast_unsigned()),
            )?;
        }
        for (i, &sample) in (0_u32..).zip(new) {
            cpu.memory
                .store(layout.input + 2 * i, 2, u64::from(sample.cast_unsigned()))?;
        }
        let window_len = u32::try_from(layout.tap_count + 12 - 1)?;
        for (i, &sample) in (0_u32..).zip(padded) {
            cpu.memory.store(
                layout.history + 2 * (window_len + i),
                2,
                u64::from(sample.cast_unsigned()),
            )?;
        }
        cpu.until(0x1182_66c0)?;
        cpu.until(0x1182_66ec)?;
        cpu.pipeline(0x1182_66f8, 1, u32::try_from(layout.tap_count - 1)?, &[])?;
        cpu.until(0x1182_6706)?;
        cpu.pipeline(
            0x1182_6718,
            2,
            3,
            &[(0x1182_670c, 0x2c67), (0x1182_670e, 0x72c6)],
        )?;
        cpu.until(0x1182_7572)?;
        cpu.until(0x1181_cf60)?;
        cpu.until(0x1181_cf84)?;
        cpu.aprs_q15_reload()?;
        cpu.until(0x1181_cfa8)?;
        assert_eq!(cpu.pc, 0x1181_cfa8, "wrong kernel entry");
        assert_eq!(cpu.regs.ilc, layout.ilc, "wrong kernel length");
        assert_eq!(cpu.regs.read(true, 29)?, layout.ilc, "wrong kernel b29");
        assert_eq!(
            cpu.regs.read(false, 4)?,
            layout.history,
            "wrong history pointer"
        );
        assert_eq!(
            cpu.regs.read(false, 6)?,
            layout.output,
            "wrong output pointer"
        );
        assert_eq!(
            cpu.regs.read(false, 7)?,
            layout.desc,
            "wrong descriptor pointer"
        );
        assert_eq!(cpu.regs.read(false, 8)?, 12, "wrong sample count");
        assert_eq!(cpu.regs.read(false, 26)?, layout.taps, "wrong taps pointer");
        assert_eq!(
            cpu.regs.read(true, 6)?,
            u32::try_from(layout.tap_count)?,
            "wrong tap count"
        );
        assert_eq!(
            cpu.regs.read(true, 7)?,
            layout.history,
            "wrong history register"
        );
        cpu.aprs_q15_fir_loop()?;
        assert_eq!(cpu.pc, 0x1181_d108, "wrong kernel return");
        Ok(cpu)
    }

    fn bell202_fir_output(
        layout: &Bell202Fir,
        taps: &[i16],
        old: &[i16],
        new: &[i16],
        padded: &[i16],
    ) -> Result<[i16; 12]> {
        let cpu = bell202_fir_cpu(layout, taps, old, new, padded)?;
        let output = read_halfwords(&cpu, layout.output, 12)?;
        let mut result = [0; 12];
        for (dst, &sample) in result.iter_mut().zip(&output) {
            *dst = sample;
        }
        Ok(result)
    }

    fn check_bell202_fir(layout: &Bell202Fir) -> Result<()> {
        let taps = bell202_taps(layout, 0x2000)?;
        let old = bell202_old(layout)?;
        let new = bell202_new(0x0100)?;
        let padded = bell202_padded(layout, 0)?;
        assert!(
            taps.iter().skip(layout.tap_count).all(|&tap| tap != 0),
            "padding taps must be nonzero"
        );
        assert!(
            padded.iter().all(|&sample| sample != 0),
            "padded data must be nonzero"
        );
        let cpu = bell202_fir_cpu(layout, &taps, &old, &new, &padded)?;
        let window_len = layout.tap_count + 12 - 1;
        let full_len = layout.padded_taps + 12 - 1;
        let window = read_halfwords(&cpu, layout.history, full_len)?;
        let expected_window: Vec<i16> = old.iter().chain(new.iter()).copied().collect();
        assert_eq!(
            window.get(..window_len),
            Some(expected_window.as_slice()),
            "history window mismatch"
        );
        assert_eq!(
            window.get(window_len..),
            Some(padded.as_slice()),
            "padded data overwritten"
        );
        let output = read_halfwords(&cpu, layout.output, 12)?;
        let mut actual_taps = vec![0_i16; layout.padded_taps];
        for (dst, &tap) in actual_taps
            .iter_mut()
            .zip(taps.iter().take(layout.tap_count))
        {
            *dst = tap;
        }
        let expected = q15_scalar_12(&window, &actual_taps)?;
        let full = q15_scalar_12(&window, &taps)?;
        assert!(
            output.iter().any(|&sample| sample != 0),
            "filter output is all zero"
        );
        assert_eq!(
            output.as_slice(),
            expected.as_slice(),
            "filter output mismatch"
        );
        assert_ne!(
            output.as_slice(),
            full.as_slice(),
            "padding taps were not masked"
        );

        let mut other_taps = taps.clone();
        for (i, tap) in other_taps.iter_mut().skip(layout.tap_count).enumerate() {
            *tap = i16::try_from(0x0800 + 0x0100 * i)?;
        }
        let other_output = bell202_fir_output(layout, &other_taps, &old, &new, &padded)?;
        assert_eq!(
            other_output.as_slice(),
            expected.as_slice(),
            "output depends on padding taps"
        );

        let other_padded = bell202_padded(layout, 0x0040)?;
        let other_output = bell202_fir_output(layout, &taps, &old, &new, &other_padded)?;
        assert_eq!(
            other_output.as_slice(),
            expected.as_slice(),
            "output depends on padded data"
        );

        let mut edge_taps = taps.clone();
        if let Some(last) = edge_taps.get_mut(layout.tap_count - 1) {
            *last = -0x2000;
        }
        let edge_output = bell202_fir_output(layout, &edge_taps, &old, &new, &padded)?;
        assert_ne!(
            edge_output.as_slice(),
            expected.as_slice(),
            "last actual tap was ignored"
        );

        let mut edge_new = new;
        if let Some(last) = edge_new.last_mut() {
            *last = -0x0100;
        }
        let edge_output = bell202_fir_output(layout, &taps, &old, &edge_new, &padded)?;
        assert_ne!(
            edge_output.as_slice(),
            expected.as_slice(),
            "last actual sample was ignored"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn bell202_17_tap_fir_masks_padding_and_matches_scalar()
    -> Result<(), Box<dyn std::error::Error>> {
        check_bell202_fir(&BELL202_17)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn bell202_55_tap_fir_masks_padding_and_matches_scalar()
    -> Result<(), Box<dyn std::error::Error>> {
        check_bell202_fir(&BELL202_55)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_9600_fir_rejects_misaligned_history() -> Result<(), Box<dyn std::error::Error>> {
        const HISTORY: u32 = 0x1182_e740;
        let error = aprs_9600_fir_cpu(None, None, HISTORY + 1)
            .err()
            .context("accepted misaligned Q15 FIR history")?;
        assert!(
            format!("{error:#}").contains("misaligned"),
            "unexpected misaligned Q15 FIR error: {error:#}"
        );
        Ok(())
    }

    const CONTROL_ENTRY: u32 = 0x1181_d34a;
    const CONTROL_END: u32 = 0x1181_d3d0;
    const CONTROL_A: u32 = 0x1183_dfe0;
    const CONTROL_B: u32 = 0x1183_e010;
    const CONTROL_OUT: u32 = 0x1183_e068;

    fn control_cpu() -> Result<Cpu> {
        let mut cpu = sections(CONTROL_ENTRY)?;
        cpu.pc = CONTROL_ENTRY;
        cpu.regs.ilc = 0;
        cpu.regs.write(false, 3, 5)?;
        cpu.regs.write(true, 1, CONTROL_OUT)?;
        cpu.regs.write(true, 4, CONTROL_A)?;
        cpu.regs.write(false, 7, CONTROL_A + 8)?;
        cpu.regs.write(true, 6, CONTROL_B)?;
        Ok(cpu)
    }

    fn control_fill(cpu: &mut Cpu, a: &[i16; 24], b: &[i16; 24]) -> Result<()> {
        for (i, &value) in a.iter().enumerate() {
            let offset = u32::try_from(2 * i)?;
            cpu.memory
                .store(CONTROL_A + offset, 2, u64::from(value.cast_unsigned()))?;
        }
        for (i, &value) in b.iter().enumerate() {
            let offset = u32::try_from(2 * i)?;
            cpu.memory
                .store(CONTROL_B + offset, 2, u64::from(value.cast_unsigned()))?;
        }
        Ok(())
    }

    fn control_expected(a: &[i16; 24], b: &[i16; 24]) -> Result<[i16; 48]> {
        let mut expected = [0_i16; 48];
        for k in 0..6_usize {
            let base = 4 * k;
            let out = 8 * k;
            let a0 = *a.get(base).context("short control A")?;
            let a1 = *a.get(base + 1).context("short control A")?;
            let a2 = *a.get(base + 2).context("short control A")?;
            let a3 = *a.get(base + 3).context("short control A")?;
            let b0 = *b.get(base).context("short control B")?;
            let b1 = *b.get(base + 1).context("short control B")?;
            let b2 = *b.get(base + 2).context("short control B")?;
            let b3 = *b.get(base + 3).context("short control B")?;
            for (offset, value) in [b0, a0, b1, a1, b2, a2, b3, a3].into_iter().enumerate() {
                *expected
                    .get_mut(out + offset)
                    .context("short control output")? = value;
            }
        }
        Ok(expected)
    }

    fn control_base() -> Result<Cpu> {
        let mut cpu = control_cpu()?;
        control_fill(&mut cpu, &[0x1000; 24], &[0x2000; 24])?;
        Ok(cpu)
    }

    fn control_snapshot(cpu: &Cpu) -> Result<([i16; 48], u32, u32, u32)> {
        Ok((
            cpu.halfwords::<48>(CONTROL_OUT)?,
            cpu.regs.ilc,
            cpu.regs.read(false, 7)?,
            cpu.regs.read(true, 1)?,
        ))
    }

    fn control_reject(cpu: &mut Cpu, what: &str) -> Result<()> {
        let before = control_snapshot(cpu)?;
        assert!(cpu.aprs_control_loop().is_err(), "accepted {what}");
        let after = control_snapshot(cpu)?;
        assert_eq!(after, before, "{what} wrote before rejecting");
        Ok(())
    }

    fn control_corrupt(base: &Cpu, pc: u32, width: usize, xor: u64, what: &str) -> Result<()> {
        let mut cpu = base.clone();
        let original = cpu.memory.load(pc, width)?;
        cpu.memory.store(pc, width, original ^ xor)?;
        control_reject(&mut cpu, what)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_9600_control_loop_matches_scalar_pattern() -> Result<(), Box<dyn std::error::Error>> {
        let base = control_cpu()?;
        let mut ramp_a = [0_i16; 24];
        let mut ramp_b = [0_i16; 24];
        for (i, (a, b)) in ramp_a.iter_mut().zip(ramp_b.iter_mut()).enumerate() {
            let i = i16::try_from(i)?;
            *a = i * 37 - 400;
            *b = 0x2000 + i;
        }
        let mut extreme_a = [0_i16; 24];
        let mut extreme_b = [0_i16; 24];
        for (i, (a, b)) in extreme_a.iter_mut().zip(extreme_b.iter_mut()).enumerate() {
            let index = i32::try_from(i)?;
            *a = match i % 8 {
                0 => i16::MIN,
                1 => i16::MAX,
                2 => -1,
                3 => 0,
                4 => 1,
                5 => i16::MIN + 1,
                6 => i16::MAX - 1,
                _ => i16::try_from((index * 1234 - 7000).rem_euclid(65536) - 32768)?,
            };
            *b = match i % 8 {
                0 => i16::MAX,
                1 => i16::MIN,
                2 => 1,
                3 => -1,
                4 => i16::MAX - 1,
                5 => i16::MIN + 1,
                6 => 0,
                _ => i16::try_from((7000 - index * 4321).rem_euclid(65536) - 32768)?,
            };
        }
        let mut random_a = [0_i16; 24];
        let mut random_b = [0_i16; 24];
        for (i, (a, b)) in random_a.iter_mut().zip(random_b.iter_mut()).enumerate() {
            let index = i32::try_from(i)?;
            *a = i16::try_from((index * 7919 + 13).rem_euclid(65536) - 32768)?;
            *b = i16::try_from((index * 104_729 + 7).rem_euclid(65536) - 32768)?;
        }
        let cases = [
            ("ramp", ramp_a, ramp_b),
            ("extremes", extreme_a, extreme_b),
            ("random", random_a, random_b),
        ];
        for (name, a, b) in cases {
            let mut cpu = base.clone();
            control_fill(&mut cpu, &a, &b)?;
            cpu.aprs_control_loop()?;
            assert_eq!(cpu.pc, CONTROL_END, "{name} return");
            assert_eq!(cpu.regs.ilc, 0, "{name} ILC");
            assert_eq!(cpu.regs.read(true, 1)?, CONTROL_OUT - 16, "{name} B1");
            assert_eq!(cpu.regs.read(false, 7)?, CONTROL_A + 48, "{name} A7");
            assert_eq!(cpu.regs.read(true, 6)?, CONTROL_B + 48, "{name} B6");
            let expected = control_expected(&a, &b)?;
            assert_eq!(cpu.halfwords::<48>(CONTROL_OUT)?, expected, "{name} output");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_9600_control_loop_rejects_corrupt_state() -> Result<(), Box<dyn std::error::Error>> {
        let base = control_base()?;
        for pc in [CONTROL_ENTRY + 1, 0x1181_d352] {
            let mut cpu = base.clone();
            cpu.pc = pc;
            control_reject(&mut cpu, &format!("entry {pc:#010x}"))?;
        }
        for a3 in [4_u32, 6] {
            let mut cpu = base.clone();
            cpu.regs.write(false, 3, a3)?;
            control_reject(&mut cpu, &format!("count A3={a3}"))?;
        }
        for entry in control::SCHEDULE {
            let width = if entry.short { 2 } else { 4 };
            control_corrupt(
                &base,
                entry.pc,
                width,
                2,
                &format!("instruction bits at {:#010x}", entry.pc),
            )?;
        }
        for (pc, width) in [(0x1181_d354, 4), (0x1181_d358, 4)] {
            control_corrupt(&base, pc, width, 1, &format!("parallel bit at {pc:#010x}"))?;
        }
        for (pc, half) in [(0x1181_d350, 8_u32), (0x1181_d352, 9)] {
            let header = (pc & !31) + 28;
            control_corrupt(
                &base,
                header,
                4,
                1 << half,
                &format!("compact p-bit at {pc:#010x}"),
            )?;
        }
        for (pc, xor, what) in [
            (0x1181_d352, 0x8000, "SPMASK D2"),
            (0x1181_d396, 0x0100, "SPMASK S2"),
            (0x1181_d38a, 0x0001, "SPMASK S2,S1,L2"),
        ] {
            control_corrupt(&base, pc, 2, xor, what)?;
        }
        for (pc, width, xor, what) in [
            (0x1181_d34a, 2, 0x0e67, "missing SPLOOPD"),
            (0x1181_d34c, 4, 0x068c_13a2, "missing MVC"),
            (0x1181_d350, 2, 0xf246, "missing MV"),
            (0x1181_d3c8, 4, 0x0003_4000, "missing SPKERNEL"),
            (0x1181_d3cc, 4, 0x02a5_16d6, "missing final store"),
        ] {
            control_corrupt(&base, pc, width, xor, what)?;
        }
        let header = 0x1181_d35c;
        control_corrupt(&base, header, 4, 1 << 20, "PROT bit")?;
        control_corrupt(&base, header, 4, 1 << 25, "compact layout")?;
        for (register, value, what) in [
            (4_u32, CONTROL_A + 2, "misaligned B4"),
            (6, CONTROL_B + 2, "misaligned B6"),
            (1, CONTROL_OUT + 1, "misaligned B1"),
            (1, 8, "underflowing B1"),
            (4, 0x1184_0000, "unmapped B4"),
            (6, 0x1184_0000, "unmapped B6"),
            (1, 0x1183_ffc0, "unmapped B1"),
            (4, 0xffff_fff8, "overflowing B4"),
            (1, 0xffff_fff0, "overflowing B1"),
        ] {
            let mut cpu = base.clone();
            cpu.regs.write(true, register, value)?;
            control_reject(&mut cpu, what)?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_q15_loops_reject_wrong_entry_and_count() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1181_cf84)?;

        for bad in [3_u32, 6, 8, 15] {
            let mut cpu = base.clone();
            cpu.pc = 0x1181_cf84;
            cpu.regs.write(true, 29, bad)?;
            assert!(
                cpu.aprs_q15_reload().is_err(),
                "accepted wrong APRS Q15 reload count {bad}"
            );
        }
        let mut cpu = base.clone();
        cpu.pc = 0x1181_cf85;
        cpu.regs.write(true, 29, 5)?;
        assert!(
            cpu.aprs_q15_reload().is_err(),
            "accepted wrong APRS Q15 reload entry"
        );

        for (b29, ilc) in [(4_u32, 4_u32), (6, 6), (7, 6), (7, 8), (8, 8), (15, 15)] {
            let mut cpu = base.clone();
            cpu.pc = 0x1181_cfa8;
            cpu.regs.ilc = ilc;
            cpu.regs.write(true, 29, b29)?;
            assert!(
                cpu.aprs_q15_fir_loop().is_err(),
                "accepted wrong APRS Q15 FIR length b29={b29} ilc={ilc}"
            );
        }
        let mut cpu = base;
        cpu.pc = 0x1181_cfa9;
        cpu.regs.ilc = 7;
        cpu.regs.write(true, 29, 7)?;
        assert!(
            cpu.aprs_q15_fir_loop().is_err(),
            "accepted wrong APRS Q15 FIR entry"
        );
        Ok(())
    }

    fn demod_copy_windows(base: &Cpu) -> Result<()> {
        let mut cpu = base.clone();
        cpu.pc = 0x1180_e290;
        let src = 0x1183_1000;
        let fill = 0x1183_0000;
        let dst = 0x1183_2000;
        cpu.regs.write(false, 4, src)?;
        cpu.regs.write(false, 5, fill)?;
        cpu.regs.write(false, 6, 2)?;
        cpu.regs.write(true, 6, dst)?;
        cpu.regs.write(true, 8, 0x1234)?;
        // TI SPRUFE8B Figure H-8: 0x2e66 selects only S2, so the masked
        // MV .S2 B6,B5 at 0x1180e2a4 runs once while the L2 move at
        // 0x1180e2a6 repeats for every loaded halfword.
        let mask = fetch(&cpu.memory.bytes, 0x1180_e2a2)?;
        assert_eq!(mask.bits, 0x2e66, "demod SPMASK");
        assert_eq!(mask.bits & 0xc381, 0x0200, "TI H8 SPMASK selects only S2");
        let setup_move = fetch(&cpu.memory.bytes, 0x1180_e2a4)?;
        assert_eq!(setup_move.bits, 0xa34f, "demod masked move");
        assert_eq!(setup_move.bits & 0x18, 0x08, "masked move uses S2");
        let copy = fetch(&cpu.memory.bytes, 0x1180_e2a6)?;
        assert_eq!(copy.bits, 0x91c7, "demod repeated move");
        assert_eq!(copy.bits & 0x18, 0, "repeated move uses L2");
        for i in 0..6_u32 {
            cpu.memory.store(src + 8 * i, 2, 0x1000 + u64::from(i))?;
            cpu.memory.store(dst + 2 * i, 2, 0xaaaa)?;
        }
        cpu.memory.store(fill + 2, 2, 0xbeef)?;
        cpu.memory.store(dst + 12, 2, 0xbeef)?;
        cpu.aprs_demod_loop()?;
        assert_eq!(cpu.pc, 0x1180_e2ac, "demod loop did not reach its end");
        assert_eq!(cpu.memory.load(fill, 2)?, 0x1234, "demod setup store");
        assert_eq!(
            cpu.memory.load(fill + 2, 2)?,
            0xbeef,
            "demod setup sentinel"
        );
        let expected = [0x1000_u64, 0x1001, 0x1002, 0x1003, 0x1004, 0x1005];
        for (i, &value) in expected.iter().enumerate() {
            let offset = u32::try_from(i)?;
            assert_eq!(
                cpu.memory.load(dst + 2 * offset, 2)?,
                value,
                "demod copy {i}"
            );
        }
        assert_eq!(cpu.memory.load(dst + 12, 2)?, 0xbeef, "demod copy sentinel");
        assert_eq!(
            cpu.regs.read(true, 5)?,
            dst + 12,
            "demod destination pointer"
        );
        assert_eq!(cpu.regs.read(true, 6)?, dst, "demod destination base");
        assert_eq!(cpu.regs.read(false, 4)?, src + 48, "demod source pointer");
        assert_eq!(cpu.regs.read(false, 3)?, 0x1005, "demod last sample");
        assert_eq!(cpu.regs.read(true, 4)?, 0x1005, "demod last copy");
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_new_loops_copy_windows() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1180_e290)?;
        demod_copy_windows(&base)?;

        for (count, stride) in [(16_u32, 12_u32), (27, 24), (54, 12)] {
            let mut cpu = base.clone();
            cpu.pc = 0x1182_66ec;
            let dst = 0x1183_2000;
            let src = dst + 2 * stride;
            let len = 2 * count;
            cpu.regs.ilc = count;
            cpu.regs.write(true, 4, src)?;
            cpu.regs.write(true, 5, dst)?;
            for i in 0..len {
                cpu.memory
                    .store(dst + i, 1, u64::from((i * 37 + 11) & 0xff))?;
            }
            for i in 0..len {
                cpu.memory
                    .store(src + i, 1, u64::from((i * 53 + 7) & 0xff))?;
            }
            cpu.aprs_copy_loop()?;
            assert_eq!(
                cpu.pc, 0x1182_66f8,
                "copy loop did not reach its end for {count}"
            );
            for i in 0..len {
                assert_eq!(
                    cpu.memory.load(dst + i, 1)?,
                    u64::from((i * 53 + 7) & 0xff),
                    "copy byte {i} for {count}"
                );
            }
        }

        let mut cpu = base.clone();
        cpu.pc = 0x1182_6706;
        let src = 0x1183_1000;
        let dst = 0x1183_2000;
        cpu.regs.ilc = 3;
        cpu.regs.write(false, 6, src)?;
        cpu.regs.write(true, 5, dst)?;
        for i in 0..3_u32 {
            let value = 0x1111_0000_0000_0000_u64 + u64::from(i);
            cpu.memory.store(src + 8 * i, 8, value)?;
        }
        cpu.aprs_fir_window_loop()?;
        assert_eq!(cpu.pc, 0x1182_6718, "FIR window loop did not reach its end");
        for i in 0..3_u32 {
            assert_eq!(
                cpu.memory.load(dst + 8 * i, 8)?,
                0x1111_0000_0000_0000_u64 + u64::from(i),
                "FIR window {i}"
            );
        }

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e308;
        let sp = 0x1183_e000;
        let src = 0x1183_1000;
        let dst = sp + 104;
        cpu.regs.ilc = 3;
        cpu.regs.write(true, 15, sp)?;
        cpu.regs.write(false, 4, 0)?;
        cpu.regs.write(false, 5, src)?;
        for i in 0..3_u32 {
            let value = 0x2222_0000_0000_0000_u64 + u64::from(i);
            cpu.memory.store(src + 8 * i, 8, value)?;
        }
        cpu.aprs_loop_two()?;
        assert_eq!(cpu.pc, 0x1180_e324, "loop two did not reach its end");
        for i in 0..3_u32 {
            assert_eq!(
                cpu.memory.load(dst + 8 * i, 8)?,
                0x2222_0000_0000_0000_u64 + u64::from(i),
                "loop two {i}"
            );
        }

        for b29 in [5_u32, 7] {
            let mut cpu = base.clone();
            cpu.pc = 0x1181_cf84;
            cpu.regs.write(true, 29, b29)?;
            cpu.aprs_q15_reload()?;
            assert_eq!(cpu.pc, 0x1181_cf88, "Q15 reload did not advance for {b29}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_copy_loop_rejects_bad_pointers_and_damaged_ops()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1182_66ec)?;

        for (src, dst) in [
            (0x1183_1001_u32, 0x1183_2000_u32),
            (0x1183_1000, 0x1183_2001),
            (u32::MAX - 1, 0x1183_2000),
            (0x1183_1000, u32::MAX - 1),
        ] {
            let mut cpu = base.clone();
            cpu.pc = 0x1182_66ec;
            cpu.regs.ilc = 27;
            cpu.regs.write(true, 4, src)?;
            cpu.regs.write(true, 5, dst)?;
            assert!(
                cpu.aprs_copy_loop().is_err(),
                "accepted bad APRS copy pointers {src:#x} -> {dst:#x}"
            );
        }

        for (address, value) in [
            (0x1182_66ec_u32, 0x0c67_u64),
            (0x1182_66ee, 0x9247),
            (0x1182_66f0, 0x0e3d),
            (0x1182_66f2, 0x91c6),
            (0x1182_66f4, 0xdc67),
            (0x1182_66f6, 0x1ec4),
        ] {
            let mut cpu = base.clone();
            cpu.pc = 0x1182_66ec;
            cpu.regs.ilc = 27;
            cpu.regs.write(true, 4, 0x1183_1000)?;
            cpu.regs.write(true, 5, 0x1183_2000)?;
            cpu.memory.store(address, 2, value)?;
            assert!(
                cpu.aprs_copy_loop().is_err(),
                "accepted damaged APRS copy op at {address:#010x}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_loops_reject_damaged_schedules() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1181_c3a0)?;

        let mut cpu = base.clone();
        cpu.pc = 0x1181_c3a0;
        cpu.regs.write(true, 30, 11)?;
        cpu.memory.store(0x1181_c3b0, 4, 0x0feb_852b ^ (1 << 18))?;
        assert!(cpu.aprs_loop().is_err(), "accepted damaged APRS loop setup");

        let mut cpu = base.clone();
        cpu.pc = 0x1181_c448;
        cpu.regs.ilc = 10;
        cpu.memory.store(0x1181_c454, 4, 0x0464_f0a9 ^ (1 << 18))?;
        assert!(
            cpu.aprs_tail_loop().is_err(),
            "accepted damaged APRS tail setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1182_4224;
        cpu.regs.ilc = 12;
        cpu.memory.store(0x1182_427a, 2, 0xdc67)?;
        assert!(
            cpu.aprs_detect_loop().is_err(),
            "accepted damaged APRS detect kernel"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1182_4188;
        cpu.regs.write(true, 5, 3)?;
        cpu.memory.store(0x1182_418e, 2, 0x2ce6)?;
        assert!(
            cpu.aprs_pre_loop().is_err(),
            "accepted damaged APRS pre setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1182_41c4;
        cpu.regs.ilc = 6;
        cpu.memory.store(0x1182_41ce, 2, 0x2c66)?;
        assert!(
            cpu.aprs_post_loop().is_err(),
            "accepted damaged APRS post setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1181_bf04;
        cpu.regs.write(true, 31, 4)?;
        cpu.regs.write(true, 5, 3)?;
        cpu.memory.store(0x1181_bf0c, 4, 0x000f_0001 ^ (1 << 18))?;
        assert!(
            cpu.aprs_fir_loop().is_err(),
            "accepted damaged APRS FIR setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e74c;
        cpu.regs.write(true, 6, 2)?;
        cpu.memory.store(0x1180_e760, 2, 0x1c67)?;
        assert!(
            cpu.aprs_voice_loop().is_err(),
            "accepted damaged APRS voice kernel"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e776;
        cpu.regs.ilc = 4;
        cpu.memory.store(0x1180_e786, 2, 0x2c66)?;
        assert!(
            cpu.aprs_voice_loop_two().is_err(),
            "accepted damaged APRS voice two setup"
        );

        let mut cpu = base;
        cpu.pc = 0x1180_e7c4;
        cpu.regs.ilc = 4;
        cpu.memory.store(0x1180_e7ca, 2, 0x2ce7)?;
        assert!(
            cpu.aprs_voice_loop_three().is_err(),
            "accepted damaged APRS voice three setup"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_new_loops_reject_damaged_schedules() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1180_e290)?;

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e290;
        cpu.regs.write(false, 4, 0x1183_1000)?;
        cpu.regs.write(false, 5, 0x1183_0000)?;
        cpu.regs.write(false, 6, 2)?;
        cpu.regs.write(true, 6, 0x1183_2000)?;
        cpu.regs.write(true, 8, 0)?;
        cpu.memory.store(0x1180_e2a8, 2, 0x9c66)?;
        assert!(
            cpu.aprs_demod_loop().is_err(),
            "accepted damaged APRS demod kernel"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e308;
        cpu.regs.ilc = 3;
        cpu.regs.write(false, 3, 0x1183_2000)?;
        cpu.memory.store(0x1180_e31a, 2, 0x1c67)?;
        assert!(
            cpu.aprs_loop_two().is_err(),
            "accepted damaged APRS loop two kernel"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1182_66ec;
        cpu.regs.ilc = 16;
        cpu.regs.write(true, 4, 0x1183_1000)?;
        cpu.regs.write(true, 5, 0x1183_2000)?;
        cpu.memory.store(0x1182_66f0, 2, 0x0e3d)?;
        assert!(
            cpu.aprs_copy_loop().is_err(),
            "accepted damaged APRS copy body"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1182_6706;
        cpu.regs.ilc = 3;
        cpu.regs.write(false, 6, 0x1183_1000)?;
        cpu.memory.store(0x1182_6712, 2, 0x1c67)?;
        assert!(
            cpu.aprs_fir_window_loop().is_err(),
            "accepted damaged APRS FIR window kernel"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1181_cf84;
        cpu.regs.write(true, 29, 5)?;
        cpu.memory.store(0x1181_cf84, 4, 0x0774_03a2 ^ (1 << 18))?;
        assert!(
            cpu.aprs_q15_reload().is_err(),
            "accepted damaged APRS Q15 reload"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1181_cfa8;
        cpu.regs.ilc = 5;
        cpu.memory.store(0x1181_d074, 4, 0x0203_4000 ^ (1 << 18))?;
        assert!(
            cpu.aprs_q15_fir_loop().is_err(),
            "accepted damaged APRS Q15 FIR kernel"
        );

        let mut cpu = base;
        cpu.pc = 0x1181_bf04;
        cpu.regs.write(true, 31, 8)?;
        cpu.regs.write(true, 5, 7)?;
        cpu.regs.write(false, 0, 5)?;
        assert!(
            cpu.aprs_fir_loop().is_err(),
            "accepted wrong APRS FIR reload count"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_late_loops_reject_wrong_count() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1180_e53c)?;

        let mut cpu = base.clone();
        cpu.pc = 0x1182_6646;
        cpu.regs.ilc = 2;
        cpu.regs.write(false, 6, 8)?;
        cpu.regs.write(true, 6, 2)?;
        assert!(
            cpu.aprs_pcm_loop().is_err(),
            "accepted wrong APRS loop three count"
        );
        let mut cpu = base.clone();
        cpu.pc = 0x1182_6646;
        cpu.regs.ilc = 3;
        cpu.regs.write(false, 6, 12)?;
        cpu.regs.write(true, 6, 2)?;
        assert!(
            cpu.aprs_pcm_loop().is_err(),
            "accepted wrong APRS loop three sample count"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1181_1ecc;
        cpu.regs.write(true, 5, 0x1000)?;
        assert!(
            cpu.aprs_offset_loop().is_err(),
            "accepted wrong APRS loop four count"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e53c;
        cpu.regs.ilc = 0;
        assert!(
            cpu.aprs_byte_scan_loop().is_err(),
            "accepted wrong APRS loop five count"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e674;
        cpu.regs.write(true, 4, 0x1000)?;
        assert!(
            cpu.aprs_load_loop().is_err(),
            "accepted wrong APRS loop six count"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e6ba;
        cpu.regs.ilc = 0x1000;
        assert!(
            cpu.aprs_interleave_loop().is_err(),
            "accepted wrong APRS loop seven count"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e700;
        cpu.regs.ilc = 0x1000;
        assert!(
            cpu.aprs_deinterleave_loop().is_err(),
            "accepted wrong APRS loop eight count"
        );

        let mut cpu = base;
        cpu.pc = 0x8000_8102;
        cpu.regs.write(true, 5, 0x1000)?;
        assert!(
            cpu.aprs_shift_loop().is_err(),
            "accepted wrong APRS shift loop count"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_late_loops_reject_wrong_entry() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1180_e53c)?;

        let mut cpu = base.clone();
        cpu.pc = 0x1182_6647;
        cpu.regs.ilc = 3;
        cpu.regs.write(false, 6, 12)?;
        cpu.regs.write(true, 6, 3)?;
        assert!(
            cpu.aprs_pcm_loop().is_err(),
            "accepted wrong APRS loop three entry"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1181_1ecd;
        cpu.regs.write(true, 5, 7)?;
        assert!(
            cpu.aprs_offset_loop().is_err(),
            "accepted wrong APRS loop four entry"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e53d;
        cpu.regs.ilc = 3;
        assert!(
            cpu.aprs_byte_scan_loop().is_err(),
            "accepted wrong APRS loop five entry"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e675;
        cpu.regs.write(true, 4, 1)?;
        assert!(
            cpu.aprs_load_loop().is_err(),
            "accepted wrong APRS loop six entry"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e6bb;
        cpu.regs.ilc = 3;
        assert!(
            cpu.aprs_interleave_loop().is_err(),
            "accepted wrong APRS loop seven entry"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e701;
        cpu.regs.ilc = 3;
        assert!(
            cpu.aprs_deinterleave_loop().is_err(),
            "accepted wrong APRS loop eight entry"
        );

        let mut cpu = base;
        cpu.pc = 0x8000_8103;
        cpu.regs.write(true, 5, 1)?;
        assert!(
            cpu.aprs_shift_loop().is_err(),
            "accepted wrong APRS shift loop entry"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn aprs_late_loops_reject_damaged_schedules() -> Result<(), Box<dyn std::error::Error>> {
        let base = sections(0x1180_e53c)?;

        let mut cpu = base.clone();
        cpu.pc = 0x1182_6646;
        cpu.regs.ilc = 3;
        cpu.regs.write(false, 6, 12)?;
        cpu.regs.write(true, 6, 3)?;
        cpu.memory.store(0x1182_6652, 2, 0x2ce7)?;
        assert!(
            cpu.aprs_pcm_loop().is_err(),
            "accepted damaged APRS loop three setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1181_1ecc;
        cpu.regs.write(true, 5, 7)?;
        cpu.memory.store(0x1181_1ed6, 2, 0x2c66)?;
        assert!(
            cpu.aprs_offset_loop().is_err(),
            "accepted damaged APRS loop four setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e53c;
        cpu.regs.ilc = 3;
        cpu.memory.store(0x1180_e546, 2, 0x2ce7)?;
        assert!(
            cpu.aprs_byte_scan_loop().is_err(),
            "accepted damaged APRS loop five setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e674;
        cpu.regs.write(true, 4, 1)?;
        cpu.memory.store(0x1180_e686, 2, 0x2d67)?;
        assert!(
            cpu.aprs_load_loop().is_err(),
            "accepted damaged APRS loop six setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e6ba;
        cpu.regs.ilc = 3;
        cpu.memory.store(0x1180_e6ca, 2, 0x2c66)?;
        assert!(
            cpu.aprs_interleave_loop().is_err(),
            "accepted damaged APRS loop seven setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x1180_e700;
        cpu.regs.ilc = 3;
        cpu.memory.store(0x1180_e706, 2, 0x2ce7)?;
        assert!(
            cpu.aprs_deinterleave_loop().is_err(),
            "accepted damaged APRS loop eight setup"
        );

        let mut cpu = base.clone();
        cpu.pc = 0x8000_8102;
        cpu.regs.write(true, 5, 1)?;
        cpu.memory.store(0x8000_810a, 2, 0x6c66)?;
        assert!(
            cpu.aprs_shift_loop().is_err(),
            "accepted damaged APRS shift loop setup"
        );

        let mut cpu = base;
        cpu.pc = 0x8000_8102;
        cpu.regs.write(true, 5, 1)?;
        cpu.memory.store(0x8000_8184, 4, 0x0003_4002)?;
        assert!(
            cpu.aprs_shift_loop().is_err(),
            "accepted damaged APRS shift loop kernel"
        );
        Ok(())
    }
}
