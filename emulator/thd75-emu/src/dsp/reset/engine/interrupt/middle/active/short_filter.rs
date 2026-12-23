// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The sideband path runs two four-section all-pass filters. Each keeps its own
//! previous input and four previous section outputs across blocks.

use super::Cpu;
use anyhow::{Result, ensure};

// Entry PC, the two caller links, and the base filter descriptor address.
const START: u32 = 0x1182_3040;
const FIRST: u32 = 0x1181_3674;
const SECOND: u32 = 0x1181_36a4;
const BASE: u32 = 0x1183_17a8;

impl Cpu {
    pub(super) fn short_filter(&mut self) -> Result<()> {
        self.retire()?;
        self.check_loop_entry()?;
        let link = self.regs.read(true, 3)?;
        let sp = self.regs.read(true, 15)?;
        ensure!(
            sp.checked_add(392).is_some() && sp.is_multiple_of(8),
            "invalid DSP all-pass workspace"
        );
        let input = sp + 200;
        let (descriptor, output, coefficients, history) = match link {
            FIRST => (BASE + 104, sp + 296, 0x1183_d248, 0x1182_a770),
            SECOND => (BASE + 116, sp + 104, 0x1183_d258, 0x1182_a788),
            _ => anyhow::bail!("unexpected DSP all-pass filter link {link:#010x}"),
        };
        ensure!(
            self.pc == START
                && self.regs.read(false, 4)? == descriptor
                && self.regs.read(true, 4)? == output
                && self.regs.read(false, 6)? == input
                && self.bank::<3>(descriptor)? == [coefficients, history, 0x0004_0018],
            "wrong DSP short filter arguments"
        );
        let mut start = self.memory.changes.len();
        for i in 0..24 {
            self.until(0x1182_3080)?;
            ensure!(
                self.regs.read(false, 5)? == coefficients
                    && self.regs.read(false, 4)? == history
                    && self.regs.read(false, 6)? == input + 4 * i
                    && self.regs.read(false, 7)? == output + 4 * i
                    && self.regs.read(true, 0)? == 24 - i
                    && self.regs.read(true, 4)? == 3,
                "wrong DSP all-pass filter setup at sample {i}"
            );
            // SPLOOPD 12 adds one iteration to B4. SPMASK sets B5
            // to the delay line and B4 to the input only once.
            self.pipeline(
                0x1182_30c8,
                12,
                4,
                &[
                    (0x1182_3086, 0x2ce6),
                    (0x1182_3088, 0xb247),
                    (0x1182_3092, 0x2ce6),
                    (0x1182_30a0, 0x020c_1fda),
                ],
            )?;
            // The kernel stores the input of each section. Before the
            // branch the guest saves the final result to both buffers.
            self.until(0x1182_30e8)?;
            let at = output + 4 * i;
            ensure!(
                self.memory
                    .changes
                    .iter()
                    .skip(start)
                    .map(|&(addr, _)| addr)
                    .eq((history..history + 20).chain(at..at + 4))
                    && self.memory.load(history, 4)? == self.memory.load(input + 4 * i, 4)?
                    && self.memory.load(history + 16, 4)? == self.memory.load(at, 4)?,
                "wrong DSP all-pass filter stores at sample {i}"
            );
            start = self.memory.changes.len();
        }
        self.until(link)?;
        self.check_loop_entry()?;
        ensure!(
            self.memory.changes.len() == start
                && self.regs.read(true, 15)? == sp
                && self.regs.read(false, 7)? == output + 96,
            "wrong DSP short filter return"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::Context as _;
    use std::{env, path::PathBuf};

    const SP: u32 = 0x1183_e2b8;
    const INPUT: u32 = SP + 200;

    fn load() -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        Cpu::start(
            &data,
            &Trace {
                stack: SP,
                ..Trace::default()
            },
        )
    }

    fn put(cpu: &mut Cpu, base: u32, words: &[u32]) -> Result<()> {
        for (address, &bits) in (base..).step_by(4).zip(words) {
            cpu.memory.store(address, 4, u64::from(bits))?;
        }
        Ok(())
    }

    fn arguments(cpu: &mut Cpu, link: u32, descriptor: u32, output: u32) -> Result<()> {
        cpu.pc = START;
        cpu.regs.write(true, 3, link)?;
        cpu.regs.write(false, 4, descriptor)?;
        cpu.regs.write(true, 4, output)?;
        cpu.regs.write(false, 6, INPUT)
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn both_delay_lines_match_four_sections_across_blocks() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cpu = load()?;
        for (link, descriptor, output, taps, history, sign) in [
            (
                FIRST,
                BASE + 104,
                SP + 296,
                0x1183_d248,
                0x1182_a770,
                1.0_f32,
            ),
            (
                SECOND,
                BASE + 116,
                SP + 104,
                0x1183_d258,
                0x1182_a788,
                -1.0_f32,
            ),
        ] {
            let gain = [0.731, 0.25, -0.421, -0.25].map(|v| sign * v);
            let mut delay = [1.0_f32, 2.0, 3.0, 4.0, 5.0];
            put(&mut cpu, descriptor, &[taps, history, 0x0004_0018])?;
            put(&mut cpu, taps, &gain.map(f32::to_bits))?;
            put(&mut cpu, history, &delay.map(f32::to_bits))?;
            for block in 0..2 {
                arguments(&mut cpu, link, descriptor, output)?;
                for i in 0..24_u16 {
                    let input = f32::from(i + 24 * block) - 13.0;
                    put(&mut cpu, INPUT + u32::from(i) * 4, &[input.to_bits()])?;
                }
                cpu.short_filter()?;
                assert_eq!(cpu.pc, link);
                for i in 0..24_u16 {
                    let mut x = f32::from(i + 24 * block) - 13.0;
                    // Match the two separate MPYSP and ADDSP roundings.
                    let previous = delay;
                    for ((state, c), &[past_in, past_out]) in delay
                        .iter_mut()
                        .zip(gain)
                        .zip(previous.array_windows::<2>())
                    {
                        *state = x;
                        let feed = x * c;
                        let feedback = past_out * c;
                        x = (feed - past_in) + feedback;
                    }
                    delay[4] = x;
                    assert_eq!(cpu.bank::<1>(output + u32::from(i) * 4)?, [x.to_bits()]);
                }
                assert_eq!(cpu.bank::<5>(history)?, delay.map(f32::to_bits));
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn rejects_wrong_history_or_altered_loop_and_tail_stores()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut base = load()?;
        arguments(&mut base, FIRST, BASE + 104, SP + 296)?;
        put(
            &mut base,
            BASE + 104,
            &[0x1183_d248, 0x1182_a770, 0x0004_0018],
        )?;
        for (addr, width, bits) in [
            (BASE + 108, 4, 0x1182_a788),
            (0x1182_3080, 2, 0x4de6),
            (0x1182_3088, 2, 0x0c6e),
            (0x1182_30ac, 4, 0),
            (0x1182_30da, 2, 0x0c6e),
        ] {
            let mut cpu = base.clone();
            cpu.memory.store(addr, width, bits)?;
            assert!(cpu.short_filter().is_err(), "accepted change at {addr:#x}");
        }
        Ok(())
    }
}
