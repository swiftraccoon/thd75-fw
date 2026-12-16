// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Startup inspects two ARM resource copies outside `DATA_00E0`. Expose
//! only the bytes the two checks read, never the complete ARM address space.

use super::Cpu;
use anyhow::{Context as _, Result, ensure};

const STATUS: u32 = 0x8000_0118;
const COUNT: u32 = 0x1183_eb44;

#[derive(Clone, Debug)]
pub(in crate::dsp) struct Resources {
    pub(in crate::dsp) voice_status: u8,
    pub(in crate::dsp) prompts: u16,
    pub(in crate::dsp) ambe_status: u8,
}

impl Cpu {
    // Predict the voice check independently, using the guest's own
    // identity and version bytes after .cinit. The firmware reads a
    // halfword from the low end of the four-byte entry count.
    fn voice_expected(&self) -> Result<(u8, u16)> {
        let header = self.voice.context("missing DATA_0160 header")?;
        let count = u16::from_le_bytes(*header.last_chunk().context("missing voice count")?);
        let matches = |start: u32, bytes: &[u8]| -> Result<bool> {
            for (addr, &byte) in (start..).zip(bytes) {
                if self.memory.load(addr, 1)? != u64::from(byte) {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        Ok(if !matches(0x1183_d438, &header[..16])? {
            (1, u16::MAX)
        } else if !matches(0x1183_d508, &header[16..24])? {
            (2, u16::MAX)
        } else if count >= 0x7f0 {
            (1, u16::MAX)
        } else {
            (0, count)
        })
    }

    pub(super) fn resources(&mut self) -> Result<Resources> {
        let (voice_status, prompts) = self.voice_expected()?;
        let sp = self.regs.read(true, 15)?;
        self.until(0x1181_fd60)?;
        let start = self.memory.changes.len();
        self.until(0xc203_5af0)?;
        let count = (COUNT..).zip(prompts.to_le_bytes());
        ensure!(
            self.memory.load(STATUS + 1, 1)? == u64::from(voice_status)
                && self.memory.load(COUNT, 2)? == u64::from(prompts)
                && self
                    .memory
                    .changes
                    .iter()
                    .skip(start)
                    .filter(|&&(addr, _)| addr == COUNT || addr == COUNT + 1)
                    .copied()
                    .eq(count)
                && self.memory.changes.get(start) == Some(&(STATUS + 1, 0)),
            "DSP voice database check disagrees with DATA_0160"
        );
        self.until(0x1181_c860)?;
        let start = self.memory.changes.len();
        let prior = u8::try_from(self.memory.load(STATUS, 1)?)? & 0x80;
        self.until(0x1181_e5c0)?;
        // The ARM maps the absent 192 KiB NOR region as erased.
        // A mismatched identity sets low bit 0, then clears bit 7.
        ensure!(
            self.memory.changes.get(start..)
                == Some(&[(STATUS, prior), (STATUS, prior | 1), (STATUS, 1)][..]),
            "unexpected DSP AMBE footer result"
        );
        let ambe_status = u8::try_from(self.memory.load(STATUS, 1)?)?;
        self.until(0xc203_5af4)?;
        ensure!(
            self.regs.read(true, 15)? == sp
                && self.loads.is_empty()
                && self.branches.is_empty()
                && self.memory.load(STATUS, 2)?
                    == u64::from(u16::from_le_bytes([ambe_status, voice_status])),
            "incomplete DSP resource return"
        );
        Ok(Resources {
            voice_status,
            prompts,
            ambe_status,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;
    use std::{env, path::PathBuf};

    #[test]
    fn only_the_two_resource_windows_are_readable() -> Result<()> {
        let mut cpu = Cpu::start(&[], &Trace::default())?;
        for addr in [0xc2a0_0000, 0xc3b2_fff0] {
            assert!(cpu.read_data(addr, 1).is_err());
        }
        cpu.voice = Some([3; 34]);
        cpu.footer = Some([4; 32]);
        assert_eq!(cpu.read_data(0xc2a0_0020, 2)?, 0x303);
        assert_eq!(cpu.read_data(0xc3b2_ffff, 1)?, 4);
        for (addr, width) in [
            (0xc2a0_0021, 2),
            (0xc2a0_0022, 1),
            (0xc3b2_ffdf, 1),
            (0xc3b3_0000, 1),
            (0xc3b2_ffe0, 4),
        ] {
            assert!(cpu.read_data(addr, width).is_err());
            assert!(cpu.write_data(addr, width, 0).is_err());
        }
        Ok(())
    }

    fn images() -> Result<(Vec<u8>, [u8; 34])> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
        Ok((
            std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?,
            *voice.first_chunk().context("truncated DATA_0160")?,
        ))
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn voice_database_uses_the_low_halfword_and_reports_the_failed_check() -> Result<()> {
        let (data, stock) = images()?;
        for (offset, expected, count) in [
            (0, 1, u16::MAX),
            (15, 1, u16::MAX),
            (16, 2, u16::MAX),
            (23, 2, u16::MAX),
            (24, 0, 749),
            (32, 0, 0x7ef),
            (33, 1, u16::MAX),
        ] {
            let mut header = stock;
            match offset {
                32 => header[32..34].copy_from_slice(&0x7ef_u16.to_le_bytes()),
                33 => header[32..34].copy_from_slice(&0x7f0_u16.to_le_bytes()),
                _ => *header.get_mut(offset).context("voice header")? ^= 1,
            }
            let mut cpu = Cpu::start(
                &data,
                &Trace {
                    target: 0xc203_5aec,
                    stack: 0x1183_6650,
                    dp: 0x1183_eb20,
                    ..Trace::default()
                },
            )?;
            cpu.voice = Some(header);
            cpu.footer = Some([0xff; 32]);
            let result = cpu
                .resources()
                .with_context(|| format!("voice change {offset}"))?;
            assert_eq!((result.voice_status, result.prompts), (expected, count));
            assert_eq!(result.ambe_status, 1);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn matching_only_the_ambe_footer_sets_bit_seven_before_the_copy() -> Result<()> {
        let (data, _) = images()?;
        // Use only the comparison constants in DATA_00E0 as a synthetic
        // footer. Stop before executing the bulk copy. No AMBE payload.
        let mut cpu = Cpu::start(
            &data,
            &Trace {
                target: 0x1181_c860,
                ..Trace::default()
            },
        )?;
        let mut footer = [0; 32];
        footer[16..].copy_from_slice(data.get(0x3d418..0x3d428).context("identity")?);
        footer[..16].copy_from_slice(data.get(0x3d428..0x3d438).context("version")?);
        cpu.footer = Some(footer);
        cpu.until(0x1182_8340)?;
        assert_eq!(cpu.memory.changes, [(STATUS, 0), (STATUS, 0x80)]);
        assert_eq!(cpu.regs.read(false, 4)?, 0xc200_0000);
        assert_eq!(cpu.regs.read(true, 4)?, 0xc3b0_0000);
        assert_eq!(cpu.regs.read(false, 6)?, 0x28000);
        Ok(())
    }
}
