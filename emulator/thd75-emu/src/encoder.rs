// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Rotary input via the V1.03 bank 6 interrupt and keyboard task.

use anyhow::{Result, ensure};

use crate::devices::GPIO;
use crate::machine::{Cpu, num, word};
use crate::{Radio, View, devices, display, irq};

// CN5 routes ENC1 to GP6[10] and ENC2 to GP6[11]. Task 22 samples ENC1
// on both ENC2 transitions and arms the opposite edge for the next detent.
const ENC1: u32 = 1 << 10;
const ENC2: u32 = 1 << 11;

impl Radio {
    /// Turn the front-panel encoder. Positive detents increase the VFO
    /// frequency or advance through a list. The guest decides what a turn
    /// does on the active screen. Each detent advances seven timer ticks.
    ///
    /// # Errors
    ///
    /// An unexpected edge configuration, guest or storage error can
    /// interrupt a movement after earlier detents took effect.
    pub fn turn(&mut self, steps: i16) -> Result<()> {
        for _ in 0..steps.unsigned_abs() {
            detent(&mut self.cpu, steps > 0)?;
        }
        Ok(())
    }
}

fn armed(cpu: &Cpu<'_>, rising: bool) -> Result<()> {
    let edges = &cpu.get_data().devices.bank6;
    ensure!(
        (edges.rising & ENC2 != 0) == rising && (edges.falling & ENC2 != 0) != rising,
        "encoder edge not armed"
    );
    Ok(())
}

fn detent(cpu: &mut Cpu<'_>, positive: bool) -> Result<()> {
    let (view, code, enter) = display::navigation(cpu)?;
    let operating = matches!(view, View::Home | View::Panel);
    if operating {
        devices::settle(cpu)?;
    }
    cpu.get_data_mut().display = display::Display::after(view, code, enter);
    let levels = num(cpu, GPIO, 4)?;
    let rising = levels & ENC2 == 0;
    armed(cpu, rising)?;
    // In the increasing direction the phase inputs differ at the sample.
    let before = (levels & !ENC1) | if rising == positive { 0 } else { ENC1 };
    word(cpu, GPIO, before)?;
    word(cpu, GPIO, before ^ ENC2)?;
    devices::front_interrupt(cpu, ENC2)?;
    armed(cpu, !rising)?;
    // The stock timer dispatches accumulated movement every seven ticks.
    // Allow the guest to consume one detent before changing direction.
    irq::advance(cpu, 7)?;
    if operating {
        devices::settle(cpu)?;
    }
    ensure!(
        !cpu.get_data().nor.is_pending(),
        "unfinished settings write"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{env, path::PathBuf};

    use anyhow::Context;

    use super::*;
    use crate::{DspMode, Images, Key};

    #[test]
    #[ignore = "needs THD75_SECTIONS and optionally THD75_BOOT"]
    fn encoder_and_keypad_share_bank_six() -> Result<()> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        for mode in [DspMode::Timeout, DspMode::Reply] {
            let mut radio = Radio::with_dsp(Images::load(&dir, boot.as_deref())?, mode)?;
            let initial = radio.telemetry();
            let home = radio.frame_digest()?;
            radio.turn(0)?;
            assert_eq!(radio.telemetry(), initial);
            radio.press(Key::Menu)?;
            radio.press(Key::Enter)?;
            let group = radio.frame_digest()?;
            radio.turn(3)?;
            assert_eq!(radio.screen()?.code.as_deref(), Some("13-"));
            radio.turn(-3)?;
            assert_eq!(radio.frame_digest()?, group);
            let devices = &radio.cpu.get_data().devices;
            assert_eq!(devices.key_irqs, 2);
            assert_eq!(devices.irq_counts.get(&irq::KEY), Some(&8));
            assert_eq!(devices.ticks, initial.ticks + 42);
            radio.press(Key::Enter)?;
            radio.turn(1)?;
            assert_eq!(radio.screen()?.code.as_deref(), Some("101"));
            radio.press(Key::Enter)?;
            assert_eq!(radio.screen()?.state, View::Editor);
            let choice = radio.frame_digest()?;
            radio.turn(1)?;
            assert_ne!(radio.frame_digest()?, choice);
            radio.turn(-1)?;
            assert_eq!(radio.frame_digest()?, choice);
            radio.cancel_edit()?;
            radio.press(Key::Left)?;
            radio.press(Key::Left)?;
            radio.press(Key::Menu)?;
            assert_eq!(radio.frame_digest()?, home);
            if mode == DspMode::Reply {
                radio.turn(2)?;
                assert_eq!(radio.frequency_hz()?, 144_025_000);
                radio.turn(-2)?;
                assert_eq!(radio.frequency_hz()?, 144_000_000);
                assert_eq!(radio.frame_digest()?, home);
                radio.dsp_status()?;
                assert_eq!(radio.telemetry().dsp_replies, 2);
            }
        }
        Ok(())
    }
}
