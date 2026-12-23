// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Local EDMA register and `PaRAM` state for the completion probe.

use super::{Cpu, mcasp::Port};
use anyhow::{Context as _, Result, bail, ensure};

// EDMA3 PaRAM sets 0/1 are active RX/TX. Their respective reload
// pairs are 32/33 and 34/35. All six must be initialized by the guest,
// including halfword fields whose expected contents are zero.
const CHANNELS: [u32; 6] = [
    0x01c0_4000,
    0x01c0_4020,
    0x01c0_4400,
    0x01c0_4420,
    0x01c0_4440,
    0x01c0_4460,
];
// EECR, DRAE1 (grant channels 0 then 1), DMAQNUM0, IESR. The caller
// clears DRAE1 and DMAQNUM0 before the first pass. The second pass
// reads back the first pass's grants and PaRAM, including OPT.
const CONTROLS: [(u32, u32); 6] = [
    (0x01c0_2228, 3),
    (0x01c0_0348, 1),
    (0x01c0_0348, 3),
    (0x01c0_0240, 0),
    (0x01c0_0240, 0),
    (0x01c0_2260, 1),
];

// Between passes, then once more before McASP release, the caller
// clears secondary and missed events and enables TX followed by RX.
const ENABLE: [(u32, u32); 6] = [
    (0x01c0_2240, 2),
    (0x01c0_0308, 2),
    (0x01c0_2230, 2),
    (0x01c0_2240, 1),
    (0x01c0_0308, 1),
    (0x01c0_2230, 1),
];

const fn rx(dst: u32, link: u32) -> [u32; 8] {
    [
        0x0010_0004,
        0x01d0_2000,
        0x0003_0004,
        dst,
        0x0004_0000,
        0x0003_0000 | link,
        0x000c_0000,
        48,
    ]
}

const fn tx(src: u32, link: u32) -> [u32; 8] {
    [
        4,
        src,
        0x0002_0004,
        0x01d0_2000,
        4,
        0x0002_0000 | link,
        8,
        48,
    ]
}

const EXPECTED: [[u32; 8]; 6] = [
    rx(0x1182_c978, 0x4400),
    tx(0x1182_c678, 0x4440),
    rx(0x1182_cbb8, 0x4420),
    rx(0x1182_c978, 0x4400),
    tx(0x1182_c7f8, 0x4460),
    tx(0x1182_c678, 0x4440),
];

#[derive(Clone, Copy, Debug, Default)]
struct Param {
    bytes: [u8; 32],
    mask: u16,
}

impl Param {
    fn words(&self) -> [u32; 8] {
        let mut words = [0; 8];
        for (word, chunk) in words.iter_mut().zip(self.bytes.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*chunk);
        }
        words
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::dsp::reset::engine) struct Dma {
    port: Port,
    grants: u32,
    passes: usize,
    enabled: usize,
    control: usize,
    reads: usize,
    option_writes: usize,
    armed: bool,
    pub(in crate::dsp::reset::engine) frames: usize,
    params: [Param; 6],
}

impl Dma {
    pub(in crate::dsp::reset::engine) fn read(
        &mut self,
        address: u32,
        width: usize,
    ) -> Result<u64> {
        ensure!(!self.armed && width == 4, "unexpected DSP EDMA setup read");
        ensure!(self.port.configured(), "incomplete McASP configuration");
        if self.passes == 2 {
            return self.port.read(address);
        }
        // The four read-modify-write operations precede two reads of
        // channel zero's OPT. The second read follows a TCC field clear.
        let value = match (address, self.control, self.reads) {
            (0x01c0_0348, 1, 0) | (0x01c0_0348, 2, 1) => self.grants,
            (0x01c0_0240, 3, 2) | (0x01c0_0240, 4, 3) => 0,
            (0x01c0_4000, 6, 4 | 5) if self.reads == self.option_writes + 4 => {
                let param = self.params.first().context("missing EDMA channel")?;
                u32::from_le_bytes(*param.bytes.first_chunk().context("short EDMA channel")?)
            }
            _ => bail!("unsupported DSP EDMA read {address:#010x}"),
        };
        self.reads += 1;
        Ok(u64::from(value))
    }

    pub(in crate::dsp::reset::engine) fn write(
        &mut self,
        address: u32,
        width: usize,
        value: u64,
    ) -> Result<()> {
        ensure!(!self.armed, "unexpected DSP EDMA reconfiguration");
        if !self.port.configured() || self.passes == 2 {
            ensure!(width == 4, "unexpected McASP width");
            let value = u32::try_from(value)?;
            return if self.passes == 2 {
                self.port.release(address, value)
            } else {
                self.port.configure(address, value)
            };
        }
        if let Some(&(control, expected)) = CONTROLS.get(self.control) {
            let expected = if control == 0x01c0_0348 {
                self.grants | expected
            } else {
                expected
            };
            ensure!(
                address == control
                    && width == 4
                    && value == u64::from(expected)
                    && self.reads == self.control.min(4),
                "invalid DSP EDMA control {address:#x}={value:#x}"
            );
            if control == 0x01c0_0348 {
                self.grants = expected;
            }
            self.control += 1;
            return Ok(());
        }
        if address == 0x01c0_2240 || self.enabled != 0 {
            return self.enable(address, width, value);
        }
        ensure!(
            matches!(width, 2 | 4) && address.is_multiple_of(u32::try_from(width)?),
            "invalid EDMA PaRAM access"
        );
        let (param, base) = self
            .params
            .iter_mut()
            .zip(CHANNELS)
            .find(|&(_, base)| base == address & !31)
            .context("unsupported EDMA PaRAM slot")?;
        let off = usize::try_from(address - base)?;
        let mask = (if width == 2 { 1 } else { 3 }) << (off / 2);
        if address == 0x01c0_4000 {
            let previous = if self.passes == 0 { 0 } else { 0x0010_0004 };
            ensure!(
                width == 4
                    && match (self.option_writes, self.reads) {
                        (0, 5) | (1, 6) => value == previous,
                        (2, 6) => value == 0x0010_0004,
                        _ => false,
                    },
                "invalid EDMA option sequence"
            );
            self.option_writes += 1;
        } else {
            ensure!(param.mask & mask == 0, "duplicate EDMA parameter write");
        }
        param
            .bytes
            .get_mut(off..off + width)
            .context("invalid EDMA PaRAM field")?
            .copy_from_slice(
                value
                    .to_le_bytes()
                    .get(..width)
                    .context("invalid EDMA width")?,
            );
        param.mask |= mask;
        Ok(())
    }

    fn check_params(&self) -> Result<()> {
        ensure!(
            self.control == CONTROLS.len() && self.option_writes == 3,
            "incomplete EDMA setup"
        );
        for ((channel, param), expected) in CHANNELS.into_iter().zip(&self.params).zip(EXPECTED) {
            ensure!(
                param.mask == u16::MAX && param.words() == expected,
                "unsupported or incomplete EDMA PaRAM at {channel:#010x}"
            );
        }
        Ok(())
    }

    fn enable(&mut self, address: u32, width: usize, value: u64) -> Result<()> {
        if self.enabled == 0 {
            self.check_params()?;
        }
        ensure!(
            width == 4 && ENABLE.get(self.enabled) == Some(&(address, u32::try_from(value)?)),
            "unexpected EDMA enable {address:#010x}={value:#x}"
        );
        self.enabled += 1;
        if self.enabled == ENABLE.len() {
            self.passes += 1;
            if self.passes == 1 {
                // Require a complete second initialization, even for
                // unchanged fields. Retain the actual register values.
                self.enabled = 0;
                self.control = 0;
                self.reads = 0;
                self.option_writes = 0;
                for param in &mut self.params {
                    param.mask = 0;
                }
            }
        }
        Ok(())
    }

    pub(super) fn arm(&mut self) -> Result<()> {
        ensure!(
            !self.armed && self.passes == 2 && self.port.running(),
            "EDMA or McASP startup incomplete"
        );
        self.check_params()?;
        self.armed = true;
        Ok(())
    }
}

mod stream;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::reset::prefix::Trace;

    fn parameters(dma: &mut Dma, grants: u32, opt: u64) -> Result<()> {
        let mut previous = grants;
        for (address, value) in CONTROLS {
            if address == 0x01c0_0348 {
                assert_eq!(dma.read(address, 4)?, u64::from(previous));
                previous |= value;
                dma.write(address, 4, u64::from(previous))?;
            } else {
                if address == 0x01c0_0240 {
                    assert_eq!(dma.read(address, 4)?, 0);
                }
                dma.write(address, 4, u64::from(value))?;
            }
        }
        for _ in 0..2 {
            assert_eq!(dma.read(0x01c0_4000, 4)?, opt);
            dma.write(0x01c0_4000, 4, opt)?;
        }
        for (base, words) in CHANNELS.into_iter().zip(EXPECTED) {
            for (off, word) in (0..).step_by(4).zip(words) {
                if base + off == 0x01c0_4000 {
                    dma.write(base + off, 4, u64::from(word))?;
                    continue;
                }
                dma.write(base + off, 2, u64::from(word))?;
                dma.write(base + off + 2, 2, u64::from(word >> 16))?;
            }
        }
        Ok(())
    }

    fn enable(dma: &mut Dma) -> Result<()> {
        for (address, value) in ENABLE {
            dma.write(address, 4, u64::from(value))?;
        }
        Ok(())
    }

    fn setup() -> Result<Dma> {
        let mut dma = Dma::default();
        dma.port.setup()?;
        parameters(&mut dma, 0, 0)?;
        enable(&mut dma)?;
        assert!(dma.arm().is_err());
        parameters(&mut dma, 3, 0x0010_0004)?;
        enable(&mut dma)?;
        assert!(dma.arm().is_err());
        dma.port.start()?;
        Ok(dma)
    }

    #[test]
    fn receive_reloads_link_and_preserves_the_other_buffer()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(&vec![0; 0x4_0000], &Trace::default())?;
        let mut dma = setup()?;
        dma.arm()?;
        cpu.dma = Some(dma);
        for (counter, address, link) in [
            (1, 0x1182_c978, 0x4420),
            (2, 0x1182_cbb8, 0x4400),
            (3, 0x1182_c978, 0x4420),
        ] {
            let mut frame = [0; 144];
            for (word, value) in frame.iter_mut().zip(counter * 144..) {
                *word = value;
            }
            let start = cpu.memory.changes.len();
            assert_eq!(cpu.transfer_frame(&frame)?.rx_link, link);
            let expected = (address..).zip(frame.into_iter().flat_map(u32::to_le_bytes));
            assert!(
                cpu.memory.changes.iter().skip(start).copied().eq(expected),
                "incorrect DSP DMA store sequence"
            );
        }
        assert_eq!(cpu.memory.load(0x1182_cbb8, 4)?, 288);
        Ok(())
    }

    #[test]
    fn paired_dma_drains_transmit_before_the_interrupt_refills_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(&vec![0; 0x4_0000], &Trace::default())?;
        let mut dma = setup()?;
        dma.arm()?;
        cpu.dma = Some(dma);
        let low = 0x1182_c678;
        let high = 0x1182_c7f8;
        // Refill only the completed half. Its new data must emerge
        // two blocks later, with neither a row nor a channel swap.
        for (block, (source, link)) in (0u32..)
            .zip([(low, 0x4460), (high, 0x4440)].into_iter().cycle())
            .take(8)
        {
            let frame = cpu.transfer_frame(&[0; 144])?;
            assert_eq!((frame.source, frame.tx_link), (source, link));
            for (index, sample) in (0u32..).zip(frame.output) {
                assert_eq!(
                    sample,
                    if block < 2 {
                        0
                    } else {
                        (block - 1) << 16 | index
                    }
                );
                cpu.memory
                    .store(source + 4 * index, 4, u64::from((block + 1) << 16 | index))?;
            }
        }
        Ok(())
    }

    #[test]
    fn divergent_transmit_phase_fails_before_any_receive_store()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cpu = Cpu::start(&vec![0; 0x4_0000], &Trace::default())?;
        let mut dma = setup()?;
        dma.arm()?;
        let [_, tx, _, _, high, _] = &mut dma.params;
        *tx = *high;
        cpu.dma = Some(dma);
        assert!(cpu.transfer_frame(&[1; 144]).is_err());
        assert!(cpu.memory.changes.is_empty(), "unpaired DMA wrote to RAM");
        Ok(())
    }

    #[test]
    fn invalid_control_sequence_cannot_arm() -> Result<(), Box<dyn std::error::Error>> {
        let mut dma = Dma::default();
        assert!(dma.write(0x01c0_2228, 4, 3).is_err());
        assert!(dma.write(0x01d0_0064, 2, 0xffff).is_err());
        dma.port.setup()?;
        assert!(dma.write(0x01c0_2228, 2, 3).is_err());
        assert!(dma.write(0x01c0_2228, 4, 1).is_err());
        assert!(dma.read(0x01c0_0348, 4).is_err());
        dma.write(0x01c0_2228, 4, 3)?;
        assert!(dma.write(0x01c0_0348, 4, 1).is_err());
        assert_eq!(dma.read(0x01c0_0348, 4)?, 0);
        assert!(dma.read(0x01c0_0348, 4).is_err());
        assert!(dma.read(0x01c0_0348, 2).is_err());
        dma.write(0x01c0_0348, 4, 1)?;
        assert_eq!(dma.read(0x01c0_0348, 4)?, 1);
        assert!(dma.arm().is_err());
        Ok(())
    }

    #[test]
    fn reject_bad_setup_addresses_and_unsupported_geometry()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut dma = Dma::default();
        dma.port.setup()?;
        parameters(&mut dma, 0, 0)?;
        for (addr, width) in [
            (0x01c0_4000, 1),
            (0x01c0_4001, 2),
            (0x01c0_441e, 4),
            (0x01c0_4040, 4),
            (0x01c0_4480, 2),
        ] {
            assert!(
                dma.write(addr, width, 0).is_err(),
                "invalid EDMA access at {addr:#x}"
            );
        }
        assert!(dma.read(0x01c0_4000, 4).is_err());
        assert!(dma.write(0x01c0_4000, 4, 0x0010_0004).is_err());
        assert!(dma.write(0x01c0_4414, 2, 0x4420).is_err());
        assert!(dma.write(0x01c0_2240, 4, 1).is_err());
        enable(&mut dma)?;
        // No PaRAM field survives into the second write mask, even
        // though the register data remains visible for read-back.
        assert!(dma.params.iter().all(|p| p.mask == 0));
        parameters(&mut dma, 3, 0x0010_0004)?;
        for (slot, offset) in [(0, 8), (0, 12), (2, 20), (3, 4), (4, 28), (5, 16)] {
            let mut bad = dma.clone();
            let param = bad.params.get_mut(slot).context("missing EDMA channel")?;
            *param.bytes.get_mut(offset).context("missing EDMA field")? ^= 1;
            assert!(
                enable(&mut bad).is_err(),
                "accepted invalid PaRAM slot {slot} offset {offset}"
            );
        }
        let mut incomplete = dma.clone();
        incomplete
            .params
            .first_mut()
            .context("missing EDMA channel")?
            .mask &= !(1 << 15);
        assert!(enable(&mut incomplete).is_err());
        enable(&mut dma)?;
        assert!(dma.write(0x01c0_2228, 4, 3).is_err());
        dma.port.start()?;
        dma.arm()?;
        assert!(dma.write(0x01c0_400c, 4, 0).is_err());
        Ok(())
    }
}
