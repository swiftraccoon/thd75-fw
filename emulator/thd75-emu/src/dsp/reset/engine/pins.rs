// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! SYSCFG0 and GPIO bank 0/1 at the handoff from the ARM to task 0.
//! Keep this state private to the DSP snapshot. In particular the GPIO
//! write-one-to-clear port changes OUTPUT without becoming readable.

use super::Cpu;
use anyhow::{Result, ensure};

const PINMUX10: u32 = 0x01c1_4128;
const DIR01: u32 = 0x01e2_6010;
const CLR_DATA01: u32 = 0x01e2_601c;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pins {
    pub(crate) pinmux: u32,
    pub(crate) direction: u32,
    pub(crate) output: u32,
}

impl Pins {
    // Both V1.03 ARM entry paths leave these values at DSP release.
    // dsp-info uses them for the section-only replay. The handshake
    // reads the emulated registers from its own ARM guest.
    pub(crate) const STOCK: Self = Self {
        pinmux: 0x1144_1118,
        direction: 0x7bff_f7d6,
        output: 1,
    };
}

#[derive(Clone)]
pub(super) struct Port {
    pub(super) pins: Pins,
    step: usize,
    extra: bool,
}

// The first four writes select the two mux fields, the next two
// configure outputs. The caller and its helper both drive 29/30 low.
const FIELDS: [(u32, u32, u32); 6] = [
    (PINMUX10, 0xf00, 0),
    (PINMUX10, 0, 0x400),
    (PINMUX10, 0xf0, 0),
    (PINMUX10, 0, 0x40),
    (DIR01, 1 << 29, 0),
    (DIR01, 1 << 30, 0),
];
const CLEAR: [u32; 6] = [1 << 29, 1 << 30, 8, 32, 1 << 29, 1 << 30];
const EXTRA: [u32; 2] = [8, 32];
const CONFIGURED: usize = 2 * FIELDS.len() + CLEAR.len();

impl Port {
    pub(super) const fn new(pins: Pins) -> Self {
        Self {
            pins,
            step: 0,
            extra: false,
        }
    }

    pub(super) const fn handles(address: u32) -> bool {
        matches!(address, PINMUX10 | DIR01 | CLR_DATA01)
    }

    pub(super) fn read(&mut self, address: u32, width: usize) -> Result<u64> {
        ensure!(
            width == 4
                && self.step.is_multiple_of(2)
                && FIELDS
                    .get(self.step / 2)
                    .is_some_and(|field| field.0 == address),
            "unexpected DSP pin read {address:#010x}"
        );
        self.step += 1;
        Ok(u64::from(if address == PINMUX10 {
            self.pins.pinmux
        } else {
            self.pins.direction
        }))
    }

    pub(super) fn write(&mut self, address: u32, width: usize, value: u64) -> Result<()> {
        let value = u32::try_from(value)?;
        ensure!(width == 4, "invalid DSP GPIO width");
        if let Some(&(register, clear, set)) = FIELDS.get(self.step / 2) {
            let field = if address == PINMUX10 {
                &mut self.pins.pinmux
            } else {
                &mut self.pins.direction
            };
            ensure!(
                self.step % 2 == 1 && register == address && value == (*field & !clear) | set,
                "unexpected DSP pin field {address:#010x}={value:#010x}"
            );
            *field = value;
        } else {
            ensure!(
                address == CLR_DATA01
                    && if self.extra {
                        EXTRA.get(self.step - CONFIGURED) == Some(&value)
                    } else {
                        CLEAR.get(self.step - 2 * FIELDS.len()) == Some(&value)
                    },
                "unexpected DSP output clear {address:#010x}={value:#010x}"
            );
            self.pins.output &= !value;
        }
        self.step += 1;
        Ok(())
    }
}

impl Cpu {
    // Mode 1 initializes a 64-byte buffer to FF and drives two
    // additional GPIO clears via 0x118274A0.
    pub(super) fn setup_extra_pins(&mut self) -> Result<()> {
        ensure!(self.port.step == CONFIGURED, "DSP GPIO not configured");
        self.port.extra = true;
        self.until(0x1182_74a0)?;
        self.until(0xc203_5c98)?;
        self.port.extra = false;
        ensure!(
            self.port.step == CONFIGURED + EXTRA.len(),
            "missing DSP GPIO clears"
        );
        Ok(())
    }

    pub(super) fn setup_pins(&mut self) -> Result<()> {
        self.check_loop_entry()?;
        let start = self.memory.changes.len();
        self.until(0xc203_7450)?;
        ensure!(
            self.regs.read(true, 3)? == 0xc203_5c0a,
            "invalid DSP GPIO call"
        );
        self.until(0x1182_76e0)?;
        self.until(0xc203_5c0a)?;
        self.check_loop_entry()?;
        ensure!(
            self.port.step == CONFIGURED && self.memory.changes.len() == start,
            "incomplete DSP pin setup"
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

    #[test]
    fn pin_read_modify_writes_require_the_guest_sequence() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut port = Port::new(Pins::STOCK);
        assert!(port.read(DIR01, 4).is_err());
        assert!(port.read(CLR_DATA01, 4).is_err());
        assert!(port.read(PINMUX10, 2).is_err());
        assert!(port.write(PINMUX10, 4, 0).is_err());
        assert_eq!(port.read(PINMUX10, 4)?, 0x1144_1118);
        assert!(port.read(PINMUX10, 4).is_err());
        assert!(port.write(PINMUX10, 4, 0x1144_1008).is_err());
        assert!(port.write(PINMUX10, 2, 0x1144_1018).is_err());
        assert!(port.write(DIR01, 4, 0x1144_1018).is_err());
        port.write(PINMUX10, 4, 0x1144_1018)?;
        assert_eq!(port.read(PINMUX10, 4)?, 0x1144_1018);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn guest_preserves_unrelated_bits_and_executes_both_mode_paths()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let bytes = std::fs::read(path.join("DATA_00E0_0x00E00000.bin"))?;
        for (mode, pins) in [
            (0, Pins::STOCK),
            (
                1,
                Pins {
                    pinmux: 0xafff_8ffc,
                    direction: u32::MAX,
                    output: u32::MAX,
                },
            ),
            (
                2,
                Pins {
                    pinmux: 0,
                    direction: 0,
                    output: 0,
                },
            ),
        ] {
            let mut cpu = Cpu::start(
                &bytes,
                &Trace {
                    target: 0xc203_5ba0,
                    dp: 0x1183_eb20,
                    ..Trace::default()
                },
            )?;
            cpu.port = Port::new(pins);
            cpu.memory.store(0x1182_9d52, 1, mode)?;
            cpu.memory.store(0x1182_c370, 8, 0)?;
            cpu.until(0xc203_5ba8)?;
            cpu.setup_pins()?;
            assert_eq!(
                cpu.port.pins,
                Pins {
                    pinmux: pins.pinmux & !0xff0 | 0x440,
                    direction: pins.direction & !0x6000_0000,
                    output: pins.output & !0x6000_0028,
                }
            );
            cpu.clear_frames()?;
            assert_eq!(
                cpu.memory.load(0x1182_c370, 8)?,
                if mode == 1 { u64::MAX } else { 0 }
            );
            assert_eq!(cpu.memory.load(0x1183_ebaa, 1)?, mode);
            assert!(cpu.write_data(CLR_DATA01, 4, 8).is_err());
        }
        Ok(())
    }
}
