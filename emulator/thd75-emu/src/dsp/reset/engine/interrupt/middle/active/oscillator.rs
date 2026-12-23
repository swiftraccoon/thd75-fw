// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Modes 4 through 7 evaluate sine at two independent phases. The guest combines
//! coarse and fine Q15 tables, then writes 24 single-precision samples.

use super::{CHANNELS, Cpu};
use anyhow::{Result, ensure};

// SPLOOPD marker PC, caller links, and the four 512-halfword tables.
const MARKER: u32 = 0x1182_1914;
const FIRST: u32 = 0x1181_7fc4;
const SECOND: u32 = 0x1181_7fe4;
const SIN: u32 = 0x1182_bb70;
const COS: u32 = 0x1182_b370;
const FINE_SIN: u32 = 0x1182_bf70;
const FINE_COS: u32 = 0x1182_b770;

impl Cpu {
    pub(super) fn channel_oscillator(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let sp = self.regs.read(true, 15)?;
        let output = self.regs.read(true, 4)?;
        let filter = self.regs.read(false, 10)?;
        let state = self.regs.read(false, 21)?;
        let link = self.regs.read(true, 3)?;
        // The sideband first stage uses the descriptor at +0x1200.
        // Its two calls share SP+8. The common second stage uses SP+392.
        let (channel_offset, offset, destination) = match link {
            FIRST => (0x12a8, 80, 392),
            SECOND => (0x12a8, 92, 392),
            0x1181_364c => (0x1200, 80, 8),
            0x1181_3680 => (0x1200, 92, 8),
            _ => anyhow::bail!("unknown DSP receiver oscillator caller"),
        };
        ensure!(
            self.pc == MARKER
                && CHANNELS.iter().any(|&base| base + channel_offset == filter)
                && state == filter + offset
                && sp.checked_add(destination) == Some(output)
                && output.checked_add(100).is_some()
                && self.memory.load(state + 8, 2)? == 24,
            "wrong DSP receiver oscillator arguments"
        );
        let [step, phase] = self.bank::<2>(state)?;
        ensure!(
            self.regs.read(false, 5)? == 11
                && self.regs.read(false, 6)? == step.wrapping_mul(2)
                && self.regs.read(false, 7)? == step
                && self.regs.read(false, 8)? == phase
                && self.regs.read(false, 4)? == FINE_COS
                && self.regs.read(false, 9)? == FINE_SIN
                && self.regs.read(true, 9)? == COS
                && self.regs.read(true, 16)? == SIN
                && self.regs.read(true, 8)? == 0x3000_0000,
            "wrong DSP receiver oscillator setup"
        );
        // SPLOOPD 5 consumes twelve pairs. SPMASK initializes A5 and B4
        // to the even and odd destinations once. Both advance by eight.
        let first = self.memory.changes.len();
        self.pipeline(
            0x1182_19b0,
            5,
            12,
            &[
                (0x1182_197c, 0x000b_0000),
                (0x1182_1980, 0x0213_005a),
                (0x1182_1988, 0x0043_0000),
                (0x1182_198c, 0x0291_1af0),
                (0x1182_1996, 0x2ce6),
                (0x1182_1998, 0x0211_805a),
            ],
        )?;
        self.until(link)?;
        self.check_loop_entry()?;
        let next = phase.wrapping_add(step.wrapping_mul(24));
        ensure!(
            self.regs.read(true, 15)? == sp
                && self.regs.read(false, 5)? == output + 96
                && self.regs.read(true, 4)? == output + 100
                && self.regs.read(false, 8)? == next
                && self.bank::<2>(state)? == [step, next]
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(first)
                    .map(|&(addr, _)| addr)
                    .eq((output..output + 96).chain(state + 4..state + 8)),
            "wrong DSP receiver oscillator stores or phase advance"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::{packet::BASE, prefix::Trace};
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    const SP: u32 = 0x1183_e260;
    const OUTPUT: u32 = SP + 392;

    // Independent of the firmware image. SMPY doubles the low signed
    // halfword product with one delay slot. SADD must also saturate.
    #[test]
    fn channel_oscillator_saturates_product_and_sum_separately()
    -> Result<(), Box<dyn std::error::Error>> {
        for (x, y, add, expected) in [
            (0x8000, 0x8000, -10_i32, i32::MAX - 10),
            (0x7fff, 0x7fff, 200_000, i32::MAX),
            (0x8000, 0x7fff, -100_000, i32::MIN),
            (0x2a00_ffff, 0x1f00_0123, 42, 42 - 2 * 0x123),
        ] {
            let mut cpu = Cpu::start(
                &[0; 32],
                &Trace {
                    target: BASE,
                    ..Trace::default()
                },
            )?;
            cpu.memory.store(BASE, 4, 0x0814_7d00)?;
            cpu.memory.store(BASE + 8, 4, 0x01c2_4278)?;
            cpu.regs.write(false, 3, x)?;
            cpu.regs.write(true, 5, y)?;
            cpu.regs.write(false, 18, add.cast_unsigned())?;
            cpu.issue()?;
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 16)?, 0);
            cpu.issue()?;
            assert_eq!(cpu.regs.read(false, 3)?.cast_signed(), expected);
        }
        Ok(())
    }

    fn at_marker(link: u32, step: u32, phase: u32) -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let filter = 0x1183_1850;
        let state = filter + if link == FIRST { 80 } else { 92 };
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1182_18c0,
                stack: SP,
                link,
                table: state,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 10, filter)?;
        cpu.regs.write(true, 4, OUTPUT)?;
        cpu.memory.store(state, 4, u64::from(step))?;
        cpu.memory.store(state + 4, 4, u64::from(phase))?;
        cpu.memory.store(state + 8, 2, 24)?;
        cpu.until(MARKER)?;
        Ok(cpu)
    }

    // The two indices are the high nine and next nine phase bits.
    // Distinct signed test tables expose reversed lanes and table swaps.
    fn table(addr: u32, index: u32) -> Result<i16> {
        let seed = addr.rotate_right(10).wrapping_mul(71).wrapping_add(index);
        Ok(u16::try_from(seed.wrapping_mul(17_513) & 0xffff)?.cast_signed())
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "match guest INTSP rounding to binary32"
    )]
    fn reference(p: u32) -> Result<u32> {
        let coarse = p >> 23;
        let fine = (p >> 14) & 0x1ff;
        let product = |a, b| -> Result<i64> {
            let raw = 2 * i64::from(table(a, coarse)?) * i64::from(table(b, fine)?);
            Ok(raw.min(i64::from(i32::MAX)))
        };
        let sum = product(SIN, FINE_COS)? + product(COS, FINE_SIN)?;
        let saturated = sum.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
        Ok(((saturated as f32) / 2_147_483_648.0).to_bits())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_oscillator_matches_scalar_lookup_across_phase_wrap()
    -> Result<(), Box<dyn std::error::Error>> {
        for (link, step, phase) in [
            (FIRST, 0x0666_6668, 0x4000_0000),
            (SECOND, 0xfedc_ba98, 0x0000_3fff),
        ] {
            let mut cpu = at_marker(link, step, phase)?;
            for base in [SIN, COS, FINE_SIN, FINE_COS] {
                for index in 0..512 {
                    let value = table(base, index)?;
                    cpu.memory
                        .store(base + 2 * index, 2, u64::from(value.cast_unsigned()))?;
                }
            }
            cpu.channel_oscillator()?;
            assert_eq!(cpu.pc, link);
            for (i, sample) in (0_u32..).zip(cpu.bank::<24>(OUTPUT)?) {
                let p = phase.wrapping_add(i.wrapping_mul(step));
                assert_eq!(sample, reference(p)?, "sample {i}, link {link:#x}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn mode_five_oscillators_reuse_output_and_advance_independent_phases()
    -> Result<(), Box<dyn std::error::Error>> {
        const FILTER: u32 = 0x1183_17a8;
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1181_3640,
                stack: SP,
                ..Trace::default()
            },
        )?;
        cpu.regs.write(false, 10, FILTER)?;
        for base in [SIN, COS, FINE_SIN, FINE_COS] {
            for index in 0..512 {
                cpu.memory.store(
                    base + 2 * index,
                    2,
                    u64::from(table(base, index)?.cast_unsigned()),
                )?;
            }
        }
        // Run the argument setup and CALLP at each actual caller.
        for (target, link, offset, step, phase) in [
            (
                0x1181_3640,
                0x1181_364c,
                80,
                0x0765_4321_u32,
                0xc000_0157_u32,
            ),
            (0x1181_3674, 0x1181_3680, 92, 0xf554_3210, 0x2000_ff01),
        ] {
            cpu.pc = target;
            let state = FILTER + offset;
            cpu.memory.store(state, 4, u64::from(step))?;
            cpu.memory.store(state + 4, 4, u64::from(phase))?;
            cpu.memory.store(state + 8, 2, 24)?;
            cpu.until(MARKER)?;
            assert_eq!(cpu.regs.read(true, 3)?, link);
            cpu.channel_oscillator()?;
            assert_eq!(cpu.pc, link);
            for (i, sample) in (0_u32..).zip(cpu.bank::<24>(SP + 8)?) {
                let p = phase.wrapping_add(i.wrapping_mul(step));
                assert_eq!(sample, reference(p)?, "sample {i}, link {link:#x}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn channel_oscillator_rejects_wrong_caller_mask_and_phase_store()
    -> Result<(), Box<dyn std::error::Error>> {
        let start = at_marker(FIRST, 0x0666_6668, 0)?;
        let mut bad = start.clone();
        bad.regs.write(true, 3, SECOND)?;
        assert!(bad.channel_oscillator().is_err(), "wrong phase descriptor");
        for (address, width) in [(0x1182_197c, 4), (0x1182_1996, 2), (0x1182_19b8, 4)] {
            let mut cpu = start.clone();
            cpu.memory.store(address, width, 0)?;
            assert!(
                cpu.channel_oscillator().is_err(),
                "accepted damage at {address:#x}"
            );
        }
        Ok(())
    }
}
