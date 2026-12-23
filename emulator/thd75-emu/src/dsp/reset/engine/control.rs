// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! DSP-local interrupt selectors, cache controls and peripheral accesses.
//! The completion experiment supplies pending bits after each frame.
//! The transfer model provides the reloaded EDMA buffer link.

use super::{
    Cpu,
    interrupt::vector::{ICR, IPR, LINK},
    pins::Port,
};
use crate::dsp::ambe::{FOOTER_ADDRESS, RESOURCE_BASE, RESOURCE_END};
use crate::dsp::reset::memory::{
    PLAYBACK, PLAYBACK_BYTES, RECORDING_BYTES, RECORDING_DDR, RESOURCE_DEST, RESOURCE_STATUS,
};
use anyhow::{Context as _, Result, ensure};

// TI SPRUFK5A, Table 3-6. The functional model writes straight to
// RAM. Observe the L1D global write-back request without modeling latency.
const L1DWB: u32 = 0x0184_5040;
const RESOURCE_LOOP: u32 = 0x1182_834c;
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
        #[cfg(test)]
        if let Some(copy) = &mut self.resource_copy {
            return copy.load(self.pc, address, width);
        }
        if Port::handles(address) {
            return self.port.read(address, width);
        }
        if matches!(address, IPR | LINK) {
            return self.completion_read(address, width);
        }
        if let Some(dma) = &mut self.dma
            && matches!(address >> 16, 0x01c0 | 0x01d0)
        {
            return dma.read(address, width);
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
        if (RESOURCE_BASE..RESOURCE_END).contains(&address) {
            if let Some(resource) = &self.resource {
                let offset = usize::try_from(address - RESOURCE_BASE)?;
                ensure!(
                    offset
                        .checked_add(width)
                        .is_some_and(|end| end <= resource.len()),
                    "short AMBE resource"
                );
                if width == 1 {
                    return Ok(u64::from(
                        *resource.get(offset).context("short AMBE resource")?,
                    ));
                }
                let mut value = [0; 8];
                value
                    .get_mut(..width)
                    .context("wide AMBE resource load")?
                    .copy_from_slice(
                        resource
                            .get(offset..offset + width)
                            .context("short AMBE resource")?,
                    );
                return Ok(u64::from_le_bytes(value));
            }
            ensure!(
                (FOOTER_ADDRESS..RESOURCE_END).contains(&address) && width == 1,
                "invalid AMBE footer access"
            );
            let footer = self.footer.as_ref().context("missing AMBE footer")?;
            return Ok(u64::from(
                *footer
                    .get(usize::try_from(address - FOOTER_ADDRESS)?)
                    .context("short AMBE footer")?,
            ));
        }
        if (PLAYBACK..PLAYBACK + PLAYBACK_BYTES).contains(&address) {
            // Only the menu 300 playback SPLOOP reads this ARM buffer,
            // eight signed halfwords (16 bytes) per frame with II=2 and ILC=6.
            ensure!(
                (0x1182_524a..=0x1182_5266).contains(&self.pc) && width == 2,
                "unexpected DSP playback read at {address:#010x}/{width} from {:#010x}",
                self.pc
            );
        }
        self.memory.load(address, width)
    }

    pub(super) fn write_data(&mut self, address: u32, width: usize, value: u64) -> Result<()> {
        #[cfg(test)]
        if let Some(copy) = &mut self.resource_copy {
            return copy.store(self.pc, address, width, value);
        }
        if Port::handles(address) {
            return self.port.write(address, width, value);
        }
        if let Some(tail) = &mut self.tail
            && matches!(address >> 16, 0x01c0 | 0x01d0 | 0x01e2)
        {
            return tail.write(address, width, value);
        }
        if address == ICR {
            return self.clear_completion(width, value);
        }
        if let Some(dma) = &mut self.dma
            && matches!(address >> 16, 0x01c0 | 0x01d0)
        {
            return dma.write(address, width, value);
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
            // CHIPSIG[2] publishes a reply. CHIPSIG[1] acknowledges an
            // ARM command from the audio handler. Never conflate them.
            if value == 2 {
                return self.command_signal(address, width);
            }
            self.signals = Some(match (self.signals, address, width, value) {
                (Some(0), 0x01c1_4174, 4, 4) => 1,
                (Some(1), 0x01c1_4178, 4, 4) => 2,
                _ => anyhow::bail!("unexpected DSP chip signal"),
            });
        } else if address == L1DWB {
            ensure!(width == 4 && value == 1, "invalid DSP write-back request");
            // The Battery Saver entry flush precedes the six-frame
            // countdown. Keep the mailbox publication count independent.
            if self.pc == 0x1181_4ab0 {
                ensure!(
                    self.memory.load(0x1183_4560, 8)? == 0x0601_0000_0000_0000,
                    "unexpected DSP power write-back"
                );
                self.saver_writebacks = self
                    .saver_writebacks
                    .checked_add(1)
                    .context("DSP power count overflow")?;
            } else {
                self.writebacks += 1;
            }
        } else if matches!(
            (self.pc, address),
            (0xc203_53ba, 0xc3d3_0000..0xc3d3_bb80) | (0xc203_550a, 0xc3d2_0000..0xc3d2_fa00)
        ) {
            // Only these two SPLOOPD kernels can clear external audio RAM.
            ensure!(width == 8 && value == 0, "unexpected DSP audio store");
            self.memory.store_audio_zero(address)?;
        } else if (RECORDING_DDR..RECORDING_DDR + RECORDING_BYTES).contains(&address) {
            // Only the verified recording SPLOOP may write halfwords here.
            ensure!(
                self.pc == 0x1182_52c6 && width == 2,
                "unexpected DSP recording store at {address:#010x}"
            );
            self.memory.store_recording_halfword(address, value)?;
        } else if self.ddr_scratch && address >= 0xc200_0000 {
            self.memory.store_ddr_scratch(address, width, value)?;
        } else if self.pc == RESOURCE_LOOP
            && self.resource.is_some()
            && address >= RESOURCE_DEST
            && self.memory.load(RESOURCE_STATUS, 1)? & 0x80 != 0
        {
            self.memory.store_resource_byte(address, width, value)?;
        } else {
            self.memory.store(address, width, value)?;
        }
        Ok(())
    }
}
