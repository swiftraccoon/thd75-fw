// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Offline exact-frequency carriers. Supply ADC inputs and timer events
//! while the firmware controls squelch, scan direction and resumption.

use crate::machine::{Cpu, num};
use crate::{DspMode, PanelKey, Radio, View, devices, display, mic};
use anyhow::{Result, ensure};
use std::collections::BTreeMap;

mod aprs;
mod dstar;
mod station;
pub use aprs::{AprsMessage, AprsReport};
pub use dstar::DstarReport;
#[cfg(test)]
pub(crate) use dstar::waveform::DirectCall;
#[cfg(test)]
pub(crate) use dstar::waveform::HeaderReference;
#[cfg(test)]
pub(crate) use dstar::waveform::native;
pub(crate) use station::detect_tones;
pub use station::{Station, Tone};

// 0xC00C25E0 writes the receiver frequencies. A priority check briefly
// changes B here before any change to its displayed VFO at 0xC23E3728.
const TUNING: u64 = 0xc23e_4e78;
// Band selector byte 6 stays nonzero during an ordinary scan pause.
const MODE: u64 = 0xc23e_2046;
// 0xC00A0EAA tests the first byte of each 16-byte squelch record.
const SQUELCH: u64 = 0xc23e_4744;
const PRIORITY_ENABLED: u64 = 0xc0c0_1011;

pub(crate) fn frequencies(cpu: &Cpu<'_>) -> Result<[u32; 2]> {
    if cpu.get_data().devices.peer.receivers_ready {
        Ok([num(cpu, TUNING, 4)?, num(cpu, TUNING + 36, 4)?])
    } else {
        let target = crate::panel::TUNING;
        Ok([num(cpu, target, 4)?, num(cpu, target + 40, 4)?])
    }
}

fn modes(cpu: &Cpu<'_>) -> Result<[u8; 2]> {
    // Stopping a descending scan can leave only the direction bit set.
    let read = |addr| -> Result<u8> {
        let mode = u8::try_from(num(cpu, addr, 1)?)?;
        Ok(if mode == 0x10 { 0 } else { mode })
    };
    Ok([read(MODE)?, read(MODE + 16)?])
}

fn levels(cpu: &Cpu<'_>) -> Result<[u8; 2]> {
    let signals = &cpu.get_data().devices.signals;
    Ok(frequencies(cpu)?.map(|hz| signals.get(&hz).copied().unwrap_or_default()))
}

pub(crate) fn active(cpu: &Cpu<'_>) -> Result<bool> {
    let devices = &cpu.get_data().devices;
    Ok(crate::serial::active(cpu)
        && (!devices.signals.is_empty()
            || devices.ticks < devices.settle_until
            || modes(cpu)? != [0; 2]
            || num(cpu, PRIORITY_ENABLED, 1)? == 1))
}

// All clock sources (including the microphone) cross this boundary.
// Do not recurse into advance() here. A complete group of simultaneous
// changes is visible to the next ADC sample, with no settling in between.
pub(crate) fn scheduled(cpu: &mut Cpu<'_>) {
    let devices = &mut cpu.get_data_mut().devices;
    while let Some(entry) = devices.signal_schedule.first_entry() {
        let &(deadline, _) = entry.key();
        if deadline > devices.ticks {
            break;
        }
        let station = entry.remove();
        station::apply(devices, station);
        if devices.signals.is_empty() {
            // Keep sampling silence after the last station disappears.
            devices.settle_until = devices.ticks.saturating_add(10);
        }
    }
}

// V1.03 0xC00A0F78 and 0xC00A0F7C select channels 8/9 for signal
// strength and 6/7 for noise. Supply independent values for each band.
// The inverse mapping is a model choice. Stock FM level 2 uses thresholds
// 64 and 58 on A and B respectively. It also applies its own hysteresis.
const fn noise(strength: u8) -> u8 {
    127_u8.saturating_sub(strength)
}

pub(crate) fn samples(cpu: &mut Cpu<'_>) -> Result<([u8; 2], [u8; 2])> {
    if !active(cpu)? {
        return Ok((
            cpu.get_data()
                .devices
                .peer
                .receiver_samples
                .unwrap_or_default(),
            [0; 2],
        ));
    }
    let power = levels(cpu)?;
    let raw = power.map(noise);
    cpu.get_data_mut().devices.peer.receiver_samples = Some(raw);
    Ok((raw, power))
}

// Each compare can retune either receiver. Complete the preceding sample
// DMA before delivering the next compare so scan pauses on the matching
// channel. One system tick spans four sampling interrupts in this model.
pub(crate) fn tick(cpu: &mut Cpu<'_>) -> Result<()> {
    if active(cpu)? || cpu.get_data().devices.peer.power.is_some() {
        for _ in 0..4 {
            mic::drain(cpu, 255)?;
            devices::compare(cpu)?;
        }
    }
    Ok(())
}

impl Radio {
    /// Read the A and B receiver frequencies in Hz. Before first tune
    /// completion (and in DSP timeout mode), return the panel targets.
    /// During priority checks the live frequencies can diverge from
    /// the displayed [`Self::frequency_hz`].
    ///
    /// # Errors
    ///
    /// Returns errors reading the firmware tuning records.
    pub fn receiver_frequencies(&self) -> Result<[u32; 2]> {
        frequencies(&self.cpu)
    }

    /// Map from exact frequencies in Hz to raw signal amplitudes.
    #[must_use]
    pub fn signals(&self) -> &BTreeMap<u32, u8> {
        &self.cpu.get_data().devices.signals
    }

    /// Schedule an exact-frequency carrier change relative to the current
    /// guest tick, without advancing time. Zero strength removes a carrier.
    /// A second event for the same tick and frequency replaces the first.
    ///
    /// After the deadline, allow ten more ticks for the guest to sample
    /// and filter the new levels. Reboot discards outstanding changes.
    ///
    /// ```no_run
    /// # fn demo(radio:&mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// let [a, b] = radio.receiver_frequencies()?;
    /// radio.schedule_signal(4, a, 128)?;
    /// radio.schedule_signal(4, b, 155)?;
    /// radio.schedule_signal(44, a, 0)?;
    /// radio.advance(14)?;
    /// assert_eq!(radio.meter_samples()?, [128, 155]);
    /// assert_eq!(radio.signal_schedule(), vec![(30, a, 0)]);
    /// radio.cancel_schedule();
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires DSP service, a positive delay and frequency, and a deadline
    /// within the 32-bit guest tick counter.
    pub fn schedule_signal(
        &mut self,
        delay_ticks: u32,
        frequency_hz: u32,
        strength: u8,
    ) -> Result<()> {
        self.schedule_station(delay_ticks, Station::carrier(frequency_hz, strength))
    }

    /// Pending changes ordered by remaining ticks, then frequency, as
    /// `(ticks_remaining, frequency_hz, strength)` triples.
    #[must_use]
    pub fn signal_schedule(&self) -> Vec<(u32, u32, u8)> {
        let devices = &self.cpu.get_data().devices;
        devices
            .signal_schedule
            .iter()
            .map(|(&(deadline, hz), station)| (deadline - devices.ticks, hz, station.level))
            .collect()
    }

    /// Drop future carrier changes while leaving active carriers untouched.
    pub fn cancel_schedule(&mut self) {
        self.cpu.get_data_mut().devices.signal_schedule.clear();
    }

    /// Return the synthetic carrier strengths at the selected A and B
    /// frequencies. A zero denotes silence. Use [`Self::squelch_open`] to
    /// see whether the firmware has accepted the signal.
    ///
    /// # Errors
    ///
    /// Returns errors reading the firmware tuning records.
    pub fn signal_levels(&self) -> Result<[u8; 2]> {
        levels(&self.cpu)
    }

    /// Read the guest squelch decisions for A and B. These can lag behind
    /// a frequency change while the receiver settles.
    ///
    /// # Errors
    ///
    /// Returns errors reading the firmware receiver records.
    pub fn squelch_open(&self) -> Result<[bool; 2]> {
        Ok([
            num(&self.cpu, SQUELCH, 1)? >= 3,
            num(&self.cpu, SQUELCH + 16, 1)? >= 3,
        ])
    }

    /// Read V1.03 scan modes for A and B. Known values are 0 (off),
    /// 1 (band), 2 (program), 3 (MHz), 4 (memory), 5 (call) and 7 (group link).
    /// Bit 4 denotes descending direction during a scan. An idle 0x10
    /// reads as zero. Other values pass through.
    /// Menu 134 uses an independent [priority setting](Self::priority_enabled).
    ///
    /// # Errors
    ///
    /// Returns errors reading the firmware band selectors.
    pub fn scan_modes(&self) -> Result<[u8; 2]> {
        modes(&self.cpu)
    }

    fn scan_mode(&self) -> Result<u8> {
        let [a, b] = self.scan_modes()?;
        Ok(if self.active_band()? == 'A' { a } else { b })
    }

    /// Whether the active band is scanning, even if paused on a signal.
    ///
    /// # Errors
    ///
    /// Returns errors reading the firmware band selectors.
    pub fn scanning(&self) -> Result<bool> {
        Ok(self.scan_mode()? != 0)
    }

    /// Whether Priority Scan is enabled in menu 134.
    ///
    /// # Errors
    ///
    /// Fails if the setting is unreadable or not a boolean.
    pub fn priority_enabled(&self) -> Result<bool> {
        let value = num(&self.cpu, PRIORITY_ENABLED, 1)?;
        ensure!(value < 2, "unexpected priority scan setting");
        Ok(value == 1)
    }

    /// Start a scan from Home by holding VFO or MR until the guest's
    /// long-press threshold. Memory scan requires two eligible channels.
    /// Use [`Self::advance`] for further movement. The guest handles
    /// frequency steps, squelch, changes of direction and menu 130.
    ///
    /// ```no_run
    /// # fn demo(radio: &mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// radio.set_signal(144_075_000, 128)?;
    /// radio.start_scan()?;
    /// radio.advance(40)?;
    /// assert!(radio.squelch_open()?[0]);
    /// radio.stop_scan()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Requires an unlocked idle receiver at Home with DSP service.
    /// The guest can reject a scan after processing the switch.
    pub fn start_scan(&mut self) -> Result<()> {
        ensure!(self.try_start_scan()?, "firmware did not start scan");
        Ok(())
    }

    /// Like [`start_scan`](Self::start_scan), returning false when the
    /// firmware handles the hold but leaves scanning off, for example
    /// with too few eligible memory channels.
    ///
    /// # Errors
    ///
    /// Rejects a busy or locked radio and propagates guest execution errors.
    pub fn try_start_scan(&mut self) -> Result<bool> {
        self.require_scan_home()?;
        ensure!(!self.scanning()?, "active band already scanning");
        let digit = 1 + u8::from(self.memory_channel()?.is_some());
        // V1.03 takes the long-press branch on tick 101. Release there
        // so scripts can inspect the first channel before advancing time.
        self.hold(PanelKey::Digit(digit), 101)?;
        self.scanning()
    }

    /// Tap the key for the active band's current scan without changing
    /// the guest's frequency directly.
    ///
    /// # Errors
    ///
    /// Requires a recognized scan on an unlocked radio at Home with DSP
    /// service. A failed stop can leave the guest scanning.
    pub fn stop_scan(&mut self) -> Result<()> {
        self.require_scan_home()?;
        let key = match self.scan_mode()? & !0x10 {
            1 | 2 => PanelKey::Digit(1),
            3 | 7 => PanelKey::Star,
            4 => PanelKey::Digit(2),
            5 => PanelKey::Digit(3),
            0 => anyhow::bail!("active band is not scanning"),
            n => anyhow::bail!("unsupported scan mode {n}"),
        };
        self.tap(key)?;
        ensure!(!self.scanning()?, "firmware did not stop scan");
        Ok(())
    }

    pub(crate) fn require_scan_home(&self) -> Result<()> {
        self.require_unlocked()?;
        ensure!(
            self.dsp != DspMode::Timeout && display::navigation(&self.cpu)?.0 == View::Home,
            "scan requires Home and DSP service"
        );
        Ok(())
    }

    /// Add or replace a simulated carrier in Hz, or remove it with zero
    /// strength. The 8-bit signal level has no physical units. The guest
    /// samples each exact match and filters the inputs over 10 ticks.
    /// See [`Self::start_scan`] for an example.
    ///
    /// # Errors
    ///
    /// Requires DSP service and a nonzero frequency. An execution error
    /// can occur after the environment changes.
    pub fn set_signal(&mut self, frequency_hz: u32, strength: u8) -> Result<()> {
        self.set_station(Station::carrier(frequency_hz, strength))
    }

    /// Remove all current and scheduled carriers, then give the firmware 10 ticks to
    /// close squelch. A scan may remain paused during the resume delay.
    ///
    /// # Errors
    ///
    /// Requires DSP service. Interrupt processing can fail after removal.
    pub fn clear_signals(&mut self) -> Result<()> {
        ensure!(self.dsp != DspMode::Timeout, "signal requires DSP service");
        self.cancel_schedule();
        let devices = &mut self.cpu.get_data_mut().devices;
        devices.signals.clear();
        devices.station_info.clear();
        self.refresh_signals()
    }

    fn refresh_signals(&mut self) -> Result<()> {
        let devices = &mut self.cpu.get_data_mut().devices;
        if devices.signals.is_empty() && !devices.signal_schedule.is_empty() {
            devices.settle_until = devices.ticks.saturating_add(10);
        }
        if active(&self.cpu)? {
            self.advance(10)
        } else {
            self.receiver_samples(noise(0), noise(0))
        }
    }

    pub(crate) fn restore_signals(&mut self, signals: Vec<Station>) -> Result<()> {
        if !signals.is_empty() {
            ensure!(self.dsp != DspMode::Timeout, "signal requires DSP service");
            for station in signals {
                station::apply(&mut self.cpu.get_data_mut().devices, station);
            }
            self.refresh_signals()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
