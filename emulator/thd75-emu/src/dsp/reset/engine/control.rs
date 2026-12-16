// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! DSP-local interrupt selectors, cache controls and peripheral accesses.
//! The completion experiment supplies pending bits and a buffer link.
//! No transfer, cache eviction or live ARM write occurs here.

use super::{
    Cpu,
    interrupt::vector::{ICR, IPR, LINK},
};
use anyhow::{Context as _, Result, ensure};

// TI SPRUFK5A, Table 3-6. The functional model writes straight to
// RAM. Observe the L1D global write-back request without modeling latency.
const L1DWB: u32 = 0x0184_5040;
const INTMUX: u32 = 0x0180_0104;
const MAR: u32 = 0x0184_8000;
const CACHE: [u32; 3] = [0x0184_0000, 0x0184_0020, 0x0184_0040];

fn index(address: u32, width: usize, base: u32) -> Result<usize> {
    ensure!(
        width == 4 && address.is_multiple_of(4),
        "invalid control transfer at {address:#010x}"
    );
    Ok(((address - base) / 4) as usize)
}

impl Cpu {
    pub(super) fn read_data(&mut self, address: u32, width: usize) -> Result<u64> {
        if matches!(address, IPR | LINK) {
            return self.completion_read(address, width);
        }
        if (INTMUX..INTMUX + 12).contains(&address) {
            self.progress.reads += 1;
            return Ok(u64::from(
                *self
                    .progress
                    .mux
                    .get(index(address, width, INTMUX)?)
                    .context("invalid mux")?,
            ));
        }
        if let Some(slot) = CACHE.iter().position(|&a| a == address) {
            ensure!(width == 4, "invalid cache width");
            return Ok(u64::from(
                *self.progress.cache.get(slot).context("invalid cache")?,
            ));
        }
        if (MAR + 64..MAR + 1024).contains(&address) {
            let page = u8::try_from(index(address, width, MAR)?)?;
            let (_, enable) = self
                .progress
                .pages
                .iter()
                .rev()
                .find(|(i, _)| *i == page)
                .context("read of undefined MAR")?;
            return Ok(u64::from(*enable));
        }
        if (0xc2a0_0000..0xc2a0_0022).contains(&address) {
            let data = self.voice.as_ref().context("missing DATA_0160 header")?;
            let i = usize::try_from(address - 0xc2a0_0000)?;
            let lo = u64::from(*data.get(i).context("short voice header")?);
            return match width {
                1 => Ok(lo),
                2 => Ok(lo | (u64::from(*data.get(i + 1).context("short voice count")?) << 8)),
                _ => anyhow::bail!("invalid DATA_0160 access"),
            };
        }
        if (0xc3b2_ffe0..0xc3b3_0000).contains(&address) {
            ensure!(width == 1, "invalid AMBE footer access");
            let footer = self.footer.as_ref().context("missing AMBE footer")?;
            return Ok(u64::from(
                *footer
                    .get(usize::try_from(address - 0xc3b2_ffe0)?)
                    .context("short AMBE footer")?,
            ));
        }
        self.memory.load(address, width)
    }

    pub(super) fn write_data(&mut self, address: u32, width: usize, value: u64) -> Result<()> {
        if address == ICR {
            return self.clear_completion(width, value);
        }
        if (INTMUX..INTMUX + 12).contains(&address) {
            self.progress.writes += 1;
            *self
                .progress
                .mux
                .get_mut(index(address, width, INTMUX)?)
                .context("invalid mux")? = u32::try_from(value)? & 0x7f7f_7f7f;
        } else if let Some(slot) = CACHE.iter().position(|&a| a == address) {
            ensure!(width == 4 && value <= 4, "invalid cache mode");
            *self.progress.cache.get_mut(slot).context("invalid cache")? = u32::try_from(value)?;
        } else if (MAR + 64..MAR + 1024).contains(&address) {
            ensure!(value <= 1, "unexpected MAR value");
            self.progress
                .pages
                .push((u8::try_from(index(address, width, MAR)?)?, value == 1));
        } else if matches!(address, 0x01c1_4174 | 0x01c1_4178) {
            // Record the observed CHIPSIG[2] set/clear pair only in the
            // service probe. These writes never reach the ARM guest.
            self.signals = Some(match (self.signals, address, width, value) {
                (Some(0), 0x01c1_4174, 4, 4) => 1,
                (Some(1), 0x01c1_4178, 4, 4) => 2,
                _ => anyhow::bail!("unexpected DSP chip signal"),
            });
        } else if address == L1DWB {
            ensure!(width == 4 && value == 1, "invalid DSP write-back request");
            self.writebacks += 1;
        } else {
            self.memory.store(address, width, value)?;
        }
        Ok(())
    }
}
