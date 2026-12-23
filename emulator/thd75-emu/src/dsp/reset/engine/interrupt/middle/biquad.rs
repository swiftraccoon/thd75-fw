// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! The receive handler and FM mixer use cascades of second-order sections.
//! Each section has five coefficients and two persistent state words.

use super::Cpu;
use anyhow::{Result, ensure};

impl Cpu {
    // The firmware selects a different cascade for each menu setting.
    // Check the section count independently of the loop counter and
    // descriptor so a bad pointer cannot extend a history clear.
    pub(super) fn channel_sections(&self, filter: u32, am: bool) -> Result<(u32, u32)> {
        let [table] = self.bank::<1>(filter + 0x1220)?;
        let count = match (am, table) {
            // AM high cut (122)
            (true, 0x1183_b9b0) => 10,
            (true, 0x1183_b8d0 | 0x1183_b710 | 0x1183_b7f0) => 11,
            // SSB high cut (120) and CW width (121) share the
            // same call site. Both can select six sections.
            (false, 0x1183_c1d0 | 0x1183_c428 | 0x1183_c4a0 | 0x1183_c0e0 | 0x1183_c158) => 6,
            (
                false,
                0x1183_bc70 | 0x1183_bd00 | 0x1183_bd90 | 0x1183_be20 | 0x1183_beb0 | 0x1183_bf40
                | 0x1183_bfd0,
            ) => 7,
            (false, 0x1183_ce00) => 3,
            (false, 0x1183_cbb8) => 4,
            (false, 0x1183_c7a8) => 5,
            _ => anyhow::bail!("unknown DSP channel coefficients {table:#x}"),
        };
        Ok((table, count))
    }

    pub(super) fn audio_sections(&self, filter: u32, am: bool) -> Result<(u32, u32)> {
        let [table] = self.bank::<1>(filter + 0x1290)?;
        let count = match table {
            // 3 kHz AM shares the four-section SSB/CW cascade.
            0x1183_cb18 => 4,
            0x1183_c670 | 0x1183_c6d8 | 0x1183_c740 if am => 5,
            _ => anyhow::bail!("unknown DSP audio coefficients {table:#x}"),
        };
        Ok((table, count))
    }

    fn biquad_sections(&mut self, stages: u32) -> Result<()> {
        // SPMASK initializes the two extra coefficient pointers and
        // the state destination once per sample. The A9 writeback
        // from each section becomes the next section's input.
        self.pipeline(
            0x1182_2268,
            8,
            stages,
            &[
                (0x1182_2202, 0x2ce7),
                (0x1182_2208, 0x0195_8058),
                (0x1182_220c, 0x96c1),
                (0x1182_2210, 0x2c67),
                (0x1182_2212, 0x0746),
            ],
        )
    }

    pub(in crate::dsp::reset::engine::interrupt) fn receive_biquad(
        &mut self,
        filter: u32,
    ) -> Result<()> {
        self.check_loop_entry()?;
        let link = self.regs.read(true, 3)?;
        let sp = self.regs.read(true, 15)?;
        let (desc, taps, state, count, stages, from, to) = match link {
            0x1180_666e => (filter + 0x64, 0x1183_c810, filter + 0x1188, 4, 5, 8, 104),
            0x1180_dc78 => (filter + 0x818, 0x1183_d078, filter + 0x920, 4, 2, 8, 24),
            0x1181_b4f6 => (filter + 0x80, 0x1183_d050, filter + 0xc0, 4, 2, 64, 8),
            0x1181_b508 => (filter + 0x8c, filter + 0xd8, filter + 0xf8, 4, 1, 8, 24),
            0x1181_b5b2 => (filter + 0x98, filter + 0x108, filter + 0x128, 4, 1, 8, 24),
            0x1180_68cc => (filter + 0x38, 0x1183_cc08, filter + 0xfd0, 8, 4, 104, 8),
            0x1181_3260 | 0x1181_35c0 if filter == 0x1183_05a8 => {
                let (table, n) = self.channel_sections(filter, link == 0x1181_3260)?;
                (filter + 0x1220, table, 0x1182_a440, 24, n, 8, 104)
            }
            0x1181_3408 | 0x1181_380a if filter == 0x1183_05a8 => {
                let (table, n) = self.audio_sections(filter, link == 0x1181_3408)?;
                (filter + 0x1290, table, 0x1182_a7b0, 24, n, 104, 200)
            }
            0x1181_3480 | 0x1181_38c0 if filter == 0x1183_05a8 => {
                (filter + 0x129c, 0x1183_d0c8, 0x1182_a7d8, 8, 2, 8, 0)
            }
            0x1181_7f3c if filter == 0x1183_05a8 => {
                (filter + 0x12c8, 0x1183_d028, 0x1182_a498, 24, 2, 8, 104)
            }
            0x1180_8580 if filter == 0x1183_35a8 => {
                (0x1183_372c, 0x1183_d358, 0x1183_4190, 24, 1, 104, 200)
            }
            _ => anyhow::bail!("unexpected DSP receive biquad link"),
        };
        // The final section of the first filter writes directly to band B.
        let output = if matches!(link, 0x1181_3480 | 0x1181_38c0) {
            0x1182_d3a8
        } else {
            sp.wrapping_add(to)
        };
        ensure!(
            self.pc == 0x1182_21c0
                && sp.checked_add(from.max(to) + 4 * count).is_some()
                && self.regs.read(false, 4)? == desc
                && self.bank::<3>(desc)? == [taps, state, count | (stages << 16)]
                && self.regs.read(false, 6)? == sp + from
                && self.regs.read(true, 4)? == output,
            "wrong DSP receive biquad arguments"
        );
        let first = self.memory.changes.len();
        for i in 0..count {
            self.until(0x1182_21fa)?;
            ensure!(
                self.regs.read(true, 0)? == count - i
                    && self.regs.read(true, 1)? == stages
                    && self.regs.read(false, 5)? == taps
                    && self.regs.read(false, 6)? == state
                    && self.regs.read(false, 22)? == sp + from + 4 * i
                    && self.regs.read(false, 23)? == output + 4 * i,
                "wrong DSP biquad section pointers at sample {i}"
            );
            self.biquad_sections(stages)?;
            // Store the output, test B0 and issue the branch delay slots.
            for _ in 0..3 {
                self.issue()?;
            }
            let next = if i + 1 == count {
                0x1182_228c
            } else {
                0x1182_21f8
            };
            ensure!(self.pc == next, "wrong DSP receive biquad continuation");
        }
        self.issue()?;
        self.check_loop_entry()?;
        let stores = (0..count).flat_map(|i| {
            let output = output + 4 * i;
            (state..state + 8 * stages).chain(output..output + 4)
        });
        ensure!(
            self.pc == link
                && self.regs.read(true, 15)? == sp
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(first)
                    .map(|&(addr, _)| addr)
                    .eq(stores),
            "incomplete DSP receive biquad stores or return"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Cpu;
    use crate::dsp::reset::prefix::Trace;
    use anyhow::{Context as _, Result};
    use std::{env, path::PathBuf};

    // Link, descriptor, taps, state, samples, sections, input and output.
    const CALLS: [[u32; 8]; 13] = [
        [
            0x1180_666e,
            0x1182_d644,
            0x1183_c810,
            0x1182_e768,
            4,
            5,
            SP + 8,
            SP + 104,
        ],
        // Fixed CTCSS and DCS sections. The two additional CTCSS
        // filters use runtime coefficients derived from the tone code.
        [
            0x1181_b4f6,
            0x1182_d660,
            0x1183_d050,
            0x1182_d6a0,
            4,
            2,
            SP + 64,
            SP + 8,
        ],
        [
            0x1180_dc78,
            0x1182_ddf8,
            0x1183_d078,
            0x1182_df00,
            4,
            2,
            SP + 8,
            SP + 24,
        ],
        [
            0x1180_68cc,
            0x1182_d618,
            0x1183_cc08,
            0x1182_e5b0,
            8,
            4,
            SP + 104,
            SP + 8,
        ],
        [
            0x1181_3260,
            0x1183_17c8,
            0x1183_b710,
            0x1182_a440,
            24,
            11,
            SP + 8,
            SP + 104,
        ],
        [
            0x1181_35c0,
            0x1183_17c8,
            0x1183_c7a8,
            0x1182_a440,
            24,
            5,
            SP + 8,
            SP + 104,
        ],
        [
            0x1181_35c0,
            0x1183_17c8,
            0x1183_c4a0,
            0x1182_a440,
            24,
            6,
            SP + 8,
            SP + 104,
        ],
        [
            0x1181_35c0,
            0x1183_17c8,
            0x1183_bc70,
            0x1182_a440,
            24,
            7,
            SP + 8,
            SP + 104,
        ],
        [
            0x1181_3408,
            0x1183_1838,
            0x1183_c6d8,
            0x1182_a7b0,
            24,
            5,
            SP + 104,
            SP + 200,
        ],
        [
            0x1181_380a,
            0x1183_1838,
            0x1183_cb18,
            0x1182_a7b0,
            24,
            4,
            SP + 104,
            SP + 200,
        ],
        [
            0x1181_3480,
            0x1183_1844,
            0x1183_d0c8,
            0x1182_a7d8,
            8,
            2,
            SP + 8,
            0x1182_d3a8,
        ],
        [
            0x1181_38c0,
            0x1183_1844,
            0x1183_d0c8,
            0x1182_a7d8,
            8,
            2,
            SP + 8,
            0x1182_d3a8,
        ],
        [
            0x1181_7f3c,
            0x1183_1870,
            0x1183_d028,
            0x1182_a498,
            24,
            2,
            SP + 8,
            SP + 104,
        ],
    ];

    const SP: u32 = 0x1183_e2b0;
    const ENTRY: u32 = 0x1182_21c0;

    fn at_call() -> Result<Cpu> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let data = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        Cpu::start(
            &data,
            &Trace {
                target: ENTRY,
                stack: SP,
                ..Trace::default()
            },
        )
    }

    // Transposed direct form II. Every section feeds the next.
    #[expect(
        clippy::suboptimal_flops,
        reason = "each DSP multiply, add and subtract rounds separately"
    )]
    fn reference(mut x: f32, sections: &mut [([f32; 5], [f32; 2])]) -> u32 {
        for (coeffs, z) in sections {
            let [b0, b1, b2, a1, a2] = *coeffs;
            let y = x * b0 + z[0];
            *z = [(z[1] + x * b1) - y * a1, x * b2 - y * a2];
            x = y;
        }
        x.to_bits()
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn cascades_preserve_section_state_between_blocks() -> Result<(), Box<dyn std::error::Error>> {
        for [link, desc, taps, state, count, stages, src, dst] in CALLS {
            let mut cpu = at_call()?;
            for (offset, value) in [(0, taps), (4, state), (8, count | (stages << 16))] {
                cpu.memory.store(desc + offset, 4, u64::from(value))?;
            }
            let mut sections = Vec::new();
            for i in 0..stages {
                let coeffs = cpu.bank::<5>(taps + 20 * i)?.map(f32::from_bits);
                cpu.memory.store(state + 8 * i, 8, 0)?;
                sections.push((coeffs, [0.0; 2]));
            }
            for gain in [1.0, -0.625] {
                cpu.pc = ENTRY;
                cpu.regs.write(false, 4, desc)?;
                cpu.regs.write(false, 6, src)?;
                cpu.regs.write(true, 3, link)?;
                cpu.regs.write(true, 4, dst)?;
                let mut expected = Vec::new();
                for (i, x) in (0..count).zip(
                    [1.0_f32, -0.5, 0.25, 0.0, 2.0, -1.0, 3.0, 0.5]
                        .into_iter()
                        .cycle(),
                ) {
                    let input = x * gain;
                    cpu.memory
                        .store(src + 4 * i, 4, u64::from(input.to_bits()))?;
                    expected.push(reference(input, &mut sections));
                }
                cpu.receive_biquad(if desc < 0x1183_0000 {
                    0x1182_d5e0
                } else {
                    0x1183_05a8
                })
                .with_context(|| format!("biquad at {link:#x}"))?;
                assert_eq!(cpu.pc, link);
                for (i, y) in (0..).zip(expected) {
                    assert_eq!(cpu.bank::<1>(dst + 4 * i)?, [y], "sample {i}");
                }
                for (i, (_, z)) in (0..).zip(&sections) {
                    assert_eq!(
                        cpu.bank::<2>(state + 8 * i)?,
                        z.map(f32::to_bits),
                        "stage {i}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn reject_changed_descriptor_mask_and_missing_stores() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut start = at_call()?;
        let desc = 0x1182_d644;
        for (offset, value) in [(0, 0x1183_c810_u32), (4, 0x1182_e768), (8, 0x0005_0004)] {
            start.memory.store(desc + offset, 4, u64::from(value))?;
        }
        start.regs.write(false, 4, desc)?;
        start.regs.write(false, 6, SP + 8)?;
        start.regs.write(true, 3, 0x1180_666e)?;
        start.regs.write(true, 4, SP + 104)?;
        for (addr, width) in [
            (desc + 8, 4),
            (0x1182_2202, 2), // SPMASK
            (0x1182_2260, 4), // SPKERNEL
            (0x1182_2264, 4), // section state store
            (0x1182_226c, 4), // output sample store
        ] {
            let mut damaged = start.clone();
            damaged.memory.store(addr, width, 0)?;
            assert!(
                damaged.receive_biquad(0x1182_d5e0).is_err(),
                "accepted damage at {addr:#x}"
            );
        }
        start.receive_biquad(0x1182_d5e0)?;
        Ok(())
    }
}
