// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Functional `McASP` setup. The guest releases each clock, serializer,
//! state machine and frame sync in turn. Written bits read back without
//! delay. The model makes no assertion about external clocks or pin levels.

use anyhow::{Context as _, Result, ensure};

const BASE: u32 = 0x01d0_0000;
const TX: u32 = BASE + 0xa0;
const RX: u32 = BASE + 0x60;

// 0x1181F720 configures receive and transmit formats and slots, three
// input serializers (0,4,12), two outputs (1,14), and pin directions.
// The release loop reads only the two global control registers. Keep
// a checked sequence of offsets for the settings it does not read.
const SETUP: &[(u32, u32)] = &[
    (0x64, u32::MAX),
    (0x44, 0),
    (0x68, 0x80f0),
    (0x6c, 0x112),
    (0x70, 0xa0),
    (0x78, 3),
    (0x74, 0x8000),
    (0x7c, 9),
    (0x88, 0x00ff_0008),
    (0x8c, 0),
    (0xa4, u32::MAX),
    (0xa8, 0x80f0),
    (0xac, 0x112),
    (0xb0, 0xa3),
    (0xb8, 3),
    (0xb4, 0),
    (0xbc, 0),
    (0xc8, 0x00ff_0008),
    (0xcc, 0),
    (0x180, 2),
    (0x190, 2),
    (0x184, 1),
    (0x1b0, 2),
    (0x1b8, 1),
    (0x10, 0xe200_afec),
    (0x14, 0x1400_6de2),
    (0x50, 0),
    (0x4c, 0),
    (0xc0, 0xffff),
    (0x48, 0),
    (0x80, 0xffff),
];

#[derive(Clone, Debug, Default)]
pub(super) struct Port {
    configured: usize,
    step: usize,
    transmit: u32,
    receive: u32,
    pending: bool,
}

impl Port {
    pub(super) const fn configured(&self) -> bool {
        self.configured == SETUP.len()
    }

    pub(super) fn configure(&mut self, address: u32, value: u32) -> Result<()> {
        let &(offset, expected) = SETUP.get(self.configured).context("extra McASP setup")?;
        ensure!(
            (address, value) == (BASE + offset, expected),
            "unexpected McASP configuration {address:#010x}={value:#x}"
        );
        self.configured += 1;
        Ok(())
    }

    // 0xC20356C0 interleaves the two controls. TX uses bits 12:8,
    // RX uses 4:0. XSTAT and RSTAT are cleared after the serializers.
    fn control(&mut self, address: u32) -> Result<(&mut u32, u32)> {
        let bit = match self.step {
            0 | 1 => 2,
            2 | 3 => 1,
            4 | 5 => 4,
            8 | 9 => 8,
            10 | 11 => 16,
            _ => anyhow::bail!("unexpected McASP control access"),
        };
        match (address, self.step.is_multiple_of(2)) {
            (TX, true) => Ok((&mut self.transmit, bit << 8)),
            (RX, false) => Ok((&mut self.receive, bit)),
            _ => anyhow::bail!("unexpected McASP control {address:#010x}"),
        }
    }

    pub(super) fn read(&mut self, address: u32) -> Result<u64> {
        ensure!(!self.pending, "duplicate McASP control read");
        let old = *self.control(address)?.0;
        self.pending = true;
        Ok(u64::from(old))
    }

    pub(super) fn release(&mut self, address: u32, value: u32) -> Result<()> {
        if matches!(self.step, 6 | 7) {
            let offset = if self.step == 6 { 0xc0 } else { 0x80 };
            ensure!(
                (address, value) == (BASE + offset, 0xffff),
                "missing McASP status clear"
            );
        } else {
            ensure!(self.pending, "missing McASP read before release");
            let (old, bit) = self.control(address)?;
            ensure!(value == *old | bit, "incorrect McASP release");
            *old = value;
            self.pending = false;
        }
        self.step += 1;
        Ok(())
    }

    pub(super) const fn running(&self) -> bool {
        self.configured() && self.step == 12 && self.transmit == 0x1f00 && self.receive == 0x1f
    }

    #[cfg(test)]
    pub(super) fn setup(&mut self) -> Result<()> {
        for &(offset, value) in SETUP {
            self.configure(BASE + offset, value)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn start(&mut self) -> Result<()> {
        for (previous, next) in [(0, 2), (2, 3), (3, 7), (7, 15), (15, 31)] {
            assert_eq!(self.read(TX)?, previous << 8);
            self.release(TX, next << 8)?;
            assert_eq!(self.read(RX)?, previous);
            self.release(RX, next)?;
            if next == 7 {
                self.release(BASE + 0xc0, 0xffff)?;
                self.release(BASE + 0x80, 0xffff)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_release_requires_reads_and_preserves_prior_bits()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut port = Port::default();
        assert!(port.configure(BASE + 0x44, 0).is_err());
        port.setup()?;
        assert!(port.configure(BASE + 0x64, u32::MAX).is_err());
        assert!(port.read(RX).is_err());
        assert!(port.release(TX, 0x200).is_err());
        let mut changed = port.clone();
        assert_eq!(changed.read(TX)?, 0);
        assert!(changed.read(TX).is_err());
        changed.release(TX, 0x200)?;
        assert_eq!(changed.read(RX)?, 0);
        changed.release(RX, 2)?;
        assert_eq!(changed.read(TX)?, 0x200);
        assert!(changed.release(TX, 0x100).is_err());
        assert!(!changed.running());
        port.start()?;
        assert!(port.running());
        assert!(port.read(TX).is_err());
        Ok(())
    }
}
