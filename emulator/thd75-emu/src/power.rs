// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 power key, shutdown acknowledgement and subsequent power-on reset.

use crate::devices::GPIO_IN;
use crate::machine::{Cpu, num, word};
use crate::{Radio, View, devices, display, input, irq, startup};
use anyhow::{Result, ensure};

// GPIO table 0xC0072230 entry 2 resolves to GP0[1]. Task 12 uses the
// descriptor at 0xC0192918 to debounce both edges. A high level at the
// tenth reset initializer (0xC006D034) requests power-on even when the
// previous session wrote zero at logical settings offset 1.
const BUTTON: u32 = 1 << 1;
const SYS: u64 = 0xc23e_5760;
const STATE: u64 = SYS + 4;
const ENABLED: u64 = SYS + 13;
const POWER_FLAG: u64 = SYS + 15;

pub(crate) fn set_button(cpu: &mut Cpu<'_>, down: bool) -> Result<()> {
    let pins = num(cpu, GPIO_IN, 4)?;
    ensure!(
        (pins & BUTTON != 0) != down,
        "unexpected power button level"
    );
    word(cpu, GPIO_IN, pins ^ BUTTON)
}

fn edge(cpu: &mut Cpu<'_>, down: bool) -> Result<()> {
    let armed = |cpu: &Cpu<'_>| {
        let edges = &cpu.get_data().devices.bank0;
        (if down { edges.rising } else { edges.falling }) & BUTTON != 0
    };
    ensure!(armed(cpu), "power key edge not armed");
    let latch = num(cpu, input::SHARED_LATCH, 4)?;
    input::preflight_irq(cpu, input::SHARED_IRQ)?;
    let pins = num(cpu, GPIO_IN, 4)?;
    set_button(cpu, down)?;
    if let Err(error) = word(cpu, input::SHARED_LATCH, latch | BUTTON) {
        let restored = word(cpu, GPIO_IN, pins);
        return input::combine(Err(error), restored, "restore power key GPIO");
    }
    let delivered = irq::deliver(cpu, input::SHARED_IRQ);
    let delivered_ok = delivered.is_ok();
    let outcome = delivered.and_then(|()| {
        ensure!(!armed(cpu), "power key edge not acknowledged");
        Ok(())
    });
    let restore_pin = !delivered_ok && armed(cpu);
    let pin_restored = if restore_pin {
        word(cpu, GPIO_IN, pins)
    } else {
        Ok(())
    };
    let latch_restored = word(cpu, input::SHARED_LATCH, latch);
    let outcome = input::combine(outcome, pin_restored, "restore power key GPIO");
    input::combine(outcome, latch_restored, "restore power key interrupt latch")
}

fn shutdown(cpu: &mut Cpu<'_>) -> Result<()> {
    ensure!(
        display::navigation(cpu)?.0 == View::Home
            && num(cpu, STATE, 1)? == 2
            && num(cpu, POWER_FLAG, 1)? == 1,
        "return Home before cycling power"
    );
    devices::settle(cpu)?;
    devices::acknowledge_light(cpu)?;
    // The debounced press starts timer 3. On stock V1.03 it expires
    // 101 ticks later. Task 1 enters state 4, the application commits
    // 192 bytes at 0x300 and the power flag, and storage replies 0x4001E3.
    // Allow extra ticks for the DSP timeout path and bound patched guests.
    let before = cpu.get_data().nor.activity();
    edge(cpu, true)?;
    for _ in 0..200 {
        irq::advance(cpu, 1)?;
        if num(cpu, STATE, 1)? == 4 {
            // Without a DSP peer, task 15 waits for its own timer before
            // the system controller can complete shutdown.
            irq::deliver(cpu, irq::DSP_TIMER)?;
        }
        if num(cpu, STATE, 1)? == 5 {
            break;
        }
    }
    let nor = &cpu.get_data().nor;
    ensure!(
        num(cpu, STATE, 1)? == 5
            && num(cpu, POWER_FLAG, 1)? == 0
            && !nor.is_pending()
            && nor.activity() != before,
        "guest did not finish shutdown"
    );
    // At state 5 the controller waits for release. Task 1 clears its
    // output-enable byte at 0xC006CB90 after the debounced falling edge.
    edge(cpu, false)?;
    irq::advance(cpu, 4)?;
    ensure!(
        num(cpu, ENABLED, 1)? == 0 && num(cpu, STATE, 1)? == 5,
        "power key release not processed"
    );
    Ok(())
}

impl Radio {
    /// Hold and release the simulated power key at Home, then boot with
    /// the same virtual card and settings. The firmware saves the active
    /// band and VFO or memory selection before shutdown. An ordinary
    /// [reload](Self::reload) skips that writeback. A successful power
    /// cycle reapplies explicit power inputs before restoring stations
    /// and checkpoints an open profile after startup completes.
    ///
    /// ```no_run
    /// # fn example() -> anyhow::Result<()> {
    /// use std::path::Path;
    /// use thd75_emu::{DspMode, Radio};
    /// let mut radio = Radio::open(Path::new("stock"), None, None, DspMode::Reply, None)?;
    /// radio.tune(145_500)?;
    /// radio.power_cycle()?;
    /// assert_eq!(radio.frequency_hz()?, 145_500_000);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires Home. An execution error can leave the guest shut down.
    /// Reopen the last saved profile if startup fails. A host save error
    /// after startup leaves the new session in memory for retry.
    pub fn power_cycle(&mut self) -> Result<()> {
        shutdown(&mut self.cpu)?;
        let state = self.cpu.get_data();
        let power = state.devices.peer.power;
        let clock = self.clock()?;
        let signals = self.stations();
        self.cpu = startup::power_button_start(
            &self.images,
            state.nor.data.clone(),
            state.devices.card.disk.clone(),
            self.dsp,
        )?;
        self.restore_clock(clock)?;
        if let Some([battery, thermistor, dc]) = power {
            self.set_power_inputs(battery, thermistor, dc)?;
        }
        self.restore_signals(signals)?;
        self.save_profile()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DspMode, Key};
    use anyhow::Context;
    use std::{env, path::PathBuf};

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn guest_shutdown_uses_both_edges_and_flushes_settings()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
        let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
        for mode in [DspMode::Reply, DspMode::Timeout] {
            let mut radio = Radio::open(&dir, boot.as_deref(), None, mode, None)?;
            radio.press(Key::Menu)?;
            let before = radio.telemetry();
            assert!(radio.power_cycle().is_err());
            assert_eq!(radio.telemetry(), before);
            radio.press(Key::Menu)?;
            let cpu = &mut radio.cpu;
            let ticks = cpu.get_data().devices.ticks;
            let timers = cpu
                .get_data()
                .devices
                .irq_counts
                .get(&irq::DSP_TIMER)
                .copied()
                .unwrap_or(0);
            shutdown(cpu)?;
            let state = cpu.get_data();
            assert_eq!(state.devices.irq_counts.get(&input::SHARED_IRQ), Some(&2));
            // The first DSP timer IRQ shares the tick that starts shutdown.
            let (elapsed, extra) = match mode {
                DspMode::Reply | DspMode::Firmware => (109, 0),
                DspMode::Timeout => (139, 31),
            };
            assert_eq!(state.devices.ticks - ticks, elapsed);
            assert_eq!(
                state
                    .devices
                    .irq_counts
                    .get(&irq::DSP_TIMER)
                    .copied()
                    .unwrap_or(0),
                timers + extra
            );
            assert_eq!(state.nor.bus_writes, 290);
            assert_eq!(state.nor.transactions, 8);
            assert_eq!(num(cpu, ENABLED, 1)?, 0);
            assert_eq!(num(cpu, POWER_FLAG, 1)?, 0);
        }
        Ok(())
    }
}
