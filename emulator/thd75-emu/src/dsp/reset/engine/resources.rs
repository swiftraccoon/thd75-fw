// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Startup inspects two ARM resource copies outside `DATA_00E0`. Expose
//! only the bytes the two checks read, never the complete ARM address space.

use super::Cpu;
use crate::dsp::ambe::{FOOTER, IDENTITY, IMAGE_BASE, PAYLOAD_SIZE, VERSION};
use crate::dsp::reset::memory::{RESOURCE_DEST as DEST, RESOURCE_STATUS as STATUS};
use anyhow::{Context as _, Result, ensure};

// ARM shared-RAM address of the four-byte prompt entry count.
const COUNT: u32 = 0x1183_eb44;

#[cfg(test)]
mod copy;
#[cfg(test)]
pub(super) use copy::CopyTrace;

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
        // The ARM maps the absent 192 KiB NOR region as erased. An
        // identity mismatch sets bit 0; a version mismatch with a
        // matching identity sets bit 1. Both clear bit 7.
        let identity_addr = IMAGE_BASE + u32::try_from(IDENTITY)?;
        let version_addr = IMAGE_BASE + u32::try_from(VERSION)?;
        let identity_lo = self.memory.load(identity_addr, 8)?.to_le_bytes();
        let identity_hi = self.memory.load(identity_addr + 8, 8)?.to_le_bytes();
        let version_lo = self.memory.load(version_addr, 8)?.to_le_bytes();
        let version_hi = self.memory.load(version_addr + 8, 8)?.to_le_bytes();
        let (identity_matches, version_matches) = match &self.resource {
            Some(resource) => (
                resource.get(FOOTER + 16..FOOTER + 24) == Some(identity_lo.as_slice())
                    && resource.get(FOOTER + 24..FOOTER + 32) == Some(identity_hi.as_slice()),
                resource.get(FOOTER..FOOTER + 8) == Some(version_lo.as_slice())
                    && resource.get(FOOTER + 8..FOOTER + 16) == Some(version_hi.as_slice()),
            ),
            None => self.footer.as_ref().map_or((false, false), |footer| {
                (
                    footer.get(16..24) == Some(identity_lo.as_slice())
                        && footer.get(24..32) == Some(identity_hi.as_slice()),
                    footer.get(..8) == Some(version_lo.as_slice())
                        && footer.get(8..16) == Some(version_hi.as_slice()),
                )
            }),
        };
        if identity_matches && version_matches {
            ensure!(
                self.memory.changes.get(start..start + 2)
                    == Some(&[(STATUS, prior), (STATUS, prior | 0x80)][..]),
                "unexpected DSP AMBE ready result"
            );
            let resource = self.resource.as_ref().context("missing AMBE resource")?;
            let payload = resource.get(..PAYLOAD_SIZE).context("short AMBE payload")?;
            let copied = self
                .memory
                .changes
                .get(start + 2..start + 2 + PAYLOAD_SIZE)
                .context("missing DSP AMBE resource copy")?;
            ensure!(
                copied
                    .iter()
                    .copied()
                    .eq((DEST..).zip(payload.iter().copied())),
                "unexpected DSP AMBE resource copy"
            );
        } else {
            let status = if identity_matches { 2 } else { 1 };
            ensure!(
                self.memory.changes.get(start..)
                    == Some(&[(STATUS, prior), (STATUS, prior | status), (STATUS, status)][..]),
                "unexpected DSP AMBE footer result"
            );
        }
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
    use crate::dsp::ambe::RESOURCE_SIZE;
    use crate::dsp::reset::prefix::Trace;
    use std::{env, path::PathBuf};

    #[test]
    fn only_the_two_resource_windows_are_readable() -> Result<(), Box<dyn std::error::Error>> {
        let data = vec![0; 0x13_0000];
        let mut cpu = Cpu::start(&data, &Trace::default())?;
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
        let mut resource = crate::dsp::ambe::erased();
        *resource.first_mut().context("short AMBE resource")? = 0x12;
        cpu.resource = Some(resource.into());
        assert_eq!(cpu.read_data(0xc3b0_0000, 1)?, 0x12);
        assert_eq!(cpu.read_data(0xc3b2_ffff, 1)?, 0xff);
        for (addr, width) in [(0xc3b0_0000, 8), (0xc3b2_fff8, 8)] {
            assert!(
                cpu.read_data(addr, width).is_ok(),
                "resource read {addr:#x}/{width}"
            );
        }
        for (addr, width) in [
            (0xc3b3_0000, 1),
            (0xc3b2_ffff, 2),
            (0xc3b2_fff9, 8),
            (0xc3b0_0000, 9),
        ] {
            assert!(
                cpu.read_data(addr, width).is_err(),
                "resource read {addr:#x}/{width}"
            );
        }
        cpu.resource = Some(vec![0; 0x100].into());
        assert_eq!(cpu.read_data(0xc3b0_0000, 1)?, 0);
        assert!(cpu.read_data(0xc3b0_0100, 1).is_err());
        assert!(cpu.read_data(0xc3b0_00ff, 2).is_err());
        Ok(())
    }

    pub(super) fn images() -> Result<(Vec<u8>, [u8; 34])> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let voice = std::fs::read(path.join("DATA_0160_0x01600000.bin"))?;
        Ok((
            std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?,
            *voice.first_chunk().context("truncated DATA_0160")?,
        ))
    }

    pub(super) fn resource_with_footer(data: &[u8], payload: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            payload.len() == PAYLOAD_SIZE,
            "unexpected AMBE payload size {}",
            payload.len()
        );
        let mut resource = crate::dsp::ambe::erased();
        resource
            .get_mut(..PAYLOAD_SIZE)
            .context("short AMBE resource")?
            .copy_from_slice(payload);
        let version = data
            .get(VERSION..VERSION + 16)
            .context("short DSP AMBE version")?;
        let identity = data
            .get(IDENTITY..IDENTITY + 16)
            .context("short DSP AMBE identity")?;
        resource
            .get_mut(FOOTER..FOOTER + 16)
            .context("short AMBE footer")?
            .copy_from_slice(version);
        resource
            .get_mut(FOOTER + 16..)
            .context("short AMBE footer")?
            .copy_from_slice(identity);
        Ok(resource)
    }

    pub(super) fn synthetic_payload() -> Result<Vec<u8>> {
        (0..PAYLOAD_SIZE)
            .map(|index| Ok(CopyTrace::sample(u32::try_from(index)?)))
            .collect()
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn resource_size_and_footer_paths() -> Result<(), Box<dyn std::error::Error>> {
        let (data, voice) = images()?;
        let erased = crate::dsp::ambe::erased();
        let inspect =
            |resource: &[u8]| crate::dsp::reset::inspect(&data, 0x1180_0000, &voice, resource);
        let reset = inspect(&erased)?;
        assert_eq!(
            reset
                .progress
                .resources
                .context("missing resources")?
                .ambe_status,
            1
        );
        let matching = resource_with_footer(
            &data,
            erased.get(..PAYLOAD_SIZE).context("short AMBE payload")?,
        )?;
        for (range, status) in [(FOOTER..FOOTER + 16, 2), (FOOTER + 16..RESOURCE_SIZE, 1)] {
            let mut malformed = matching.clone();
            let byte = malformed
                .get_mut(range)
                .context("short AMBE footer")?
                .first_mut()
                .context("short AMBE footer")?;
            *byte ^= 1;
            let reset = inspect(&malformed)?;
            assert_eq!(
                reset
                    .progress
                    .resources
                    .context("missing resources")?
                    .ambe_status,
                status
            );
        }
        for len in [0, 1, RESOURCE_SIZE - 1, RESOURCE_SIZE + 1] {
            let resource = vec![0xff; len];
            assert!(
                inspect(&resource).is_err(),
                "accepted AMBE resource length {len}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn voice_database_uses_the_low_halfword_and_reports_the_failed_check()
    -> Result<(), Box<dyn std::error::Error>> {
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
}
