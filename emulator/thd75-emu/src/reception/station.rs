// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Timed receive-only fixtures. Keep RF strength independent of the
//! firmware's CTCSS and DCS gate. No waveform is generated.

use super::{frequencies, num};
use crate::devices::Devices;
use crate::machine::Cpu;
use crate::{DspMode, Radio, peer};
use anyhow::{Context as _, Result, ensure};

/// A station's synthetic tone. Numbers are raw V1.03 code indices as
/// reported by [the ARM](Radio::dsp_tone_requests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tone {
    /// Plain carrier.
    #[default]
    Off,
    /// Match a CTCSS request with this index.
    Ctcss(u8),
    /// Match a DCS request with this index.
    Dcs(u8),
}

impl Tone {
    fn matches(self, request: (u8, u8)) -> bool {
        match self {
            Self::Off => false,
            Self::Ctcss(index) => request == (1, index),
            Self::Dcs(index) => request == (2, index),
        }
    }
}

impl std::fmt::Display for Tone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Off => f.write_str("off"),
            Self::Ctcss(index) => write!(f, "c{index}"),
            Self::Dcs(index) => write!(f, "d{index}"),
        }
    }
}

impl std::str::FromStr for Tone {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "off" => Ok(Self::Off),
            _ if s.starts_with('c') => Ok(Self::Ctcss(s[1..].parse()?)),
            _ if s.starts_with('d') => Ok(Self::Dcs(s[1..].parse()?)),
            _ => anyhow::bail!("expected off, c<CTCSS index> or d<DCS index>"),
        }
    }
}

/// One exact-frequency station on the local virtual receivers. Setting
/// the level to zero removes the station at that frequency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Station {
    /// Optional label of up to 20 printable ASCII characters. Kept on
    /// the host. It never alters memory names or firmware settings.
    pub name: String,
    /// Receiver frequency, in Hz.
    pub hz: u32,
    /// Raw 8-bit signal level.
    pub level: u8,
    /// Synthetic tone type and index.
    pub tone: Tone,
}

impl Station {
    pub(super) const fn carrier(hz: u32, level: u8) -> Self {
        Self {
            name: String::new(),
            hz,
            level,
            tone: Tone::Off,
        }
    }

    /// Validate the frequency and human-readable label.
    ///
    /// # Errors
    ///
    /// Returns an error for zero frequency or an invalid label.
    pub fn validate(&self) -> Result<()> {
        ensure!(self.hz != 0, "frequency must be nonzero");
        ensure!(
            self.name.len() <= 20
                && self.name.bytes().all(|b| (32..=126).contains(&b))
                && self.name.trim() == self.name,
            "use up to 20 printable ASCII characters without surrounding spaces"
        );
        Ok(())
    }

    /// Schedule the same change on independent guests, relative to each
    /// guest's current tick. Advance each radio by the same number of
    /// ticks to play the schedule in lockstep. Clocks and tuners stay
    /// independent. The paired GUI uses the same model.
    ///
    /// ```no_run
    /// # fn demo(a:&mut thd75_emu::Radio,b:&mut thd75_emu::Radio) -> anyhow::Result<()> {
    /// use thd75_emu::{Station, Tone};
    /// let station = Station {name:"Ridge".into(), hz:144_000_000,
    ///     level:128, tone:Tone::Ctcss(8)};
    /// station.schedule_for(20, &mut [a, b])?;
    /// a.advance(30)?;
    /// b.advance(30)?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects an empty receiver list or a station or deadline invalid
    /// for any guest. No receiver changes until all pass validation.
    pub fn schedule_for(&self, delay_ticks: u32, radios: &mut [&mut Radio]) -> Result<()> {
        ensure!(!radios.is_empty(), "no receivers selected");
        self.validate()?;
        let deadlines = radios
            .iter()
            .map(|r| r.deadline(delay_ticks, self.tone))
            .collect::<Result<Vec<_>>>()?;
        for (radio, at) in radios.iter_mut().zip(deadlines) {
            radio.queue_station(at, self.clone());
        }
        Ok(())
    }
}

pub(super) fn apply(devices: &mut Devices, station: Station) {
    let Station {
        name,
        hz,
        level,
        tone,
    } = station;
    if level == 0 {
        let _ = devices.signals.remove(&hz);
        let _old = devices.station_info.remove(&hz);
    } else {
        let _ = devices.signals.insert(hz, level);
        let _old = devices.station_info.insert(hz, (name, tone));
    }
}

// V1.03 0xC010408E sets byte 0 of the 8-byte subrecord for the active
// receiver (1 or 2). A carrier without tone decoding leaves it at zero.
// 0xC010A016 and 0xC010A038 reach this setter only in receive state 1.
fn gate_byte(cpu: &Cpu<'_>, band: u64, mode: u8) -> Result<Option<u8>> {
    if !matches!(mode, 1 | 2)
        || num(cpu, 0xc23e_4558 + 2 * band, 2)? != 6
        || num(cpu, 0xc23e_4a51 + 12 * band, 1)? != 1
    {
        return Ok(None);
    }
    Ok(Some(num(cpu, 0xc23e_5144 + 8 * band, 1)?.try_into()?))
}

const fn gate(byte: Option<u8>) -> Option<bool> {
    match byte {
        Some(1) => Some(true),
        Some(2) => Some(false),
        _ => None,
    }
}

// The DSP dispatcher selects 0xC00FFE04 for A and 0xC00FFE10 for B.
// The single-byte reports are modeled from the observed gate transitions
// in stock V1.03. The actual DSP's detection latency is unknown.
pub(crate) fn detect_tones(cpu: &mut Cpu<'_>) -> Result<()> {
    if cpu.get_data().devices.signals.is_empty()
        || !crate::serial::active(cpu)
        || cpu.get_data().dsp.is_some()
    {
        return Ok(());
    }
    let requests = peer::tone_requests(cpu)?;
    if requests.iter().all(|&(mode, _)| mode == 0) {
        return Ok(());
    }
    for ((band, group), (hz, request)) in [(0, 4), (1, 5)]
        .into_iter()
        .zip(frequencies(cpu)?.into_iter().zip(requests))
    {
        let Some(state) = gate_byte(cpu, band, request.0)? else {
            continue;
        };
        let matches = cpu
            .get_data()
            .devices
            .station_info
            .get(&hz)
            .is_some_and(|(_, tone)| tone.matches(request));
        if gate(Some(state)) != Some(matches) {
            peer::status_packet(cpu, group, if matches { 2 } else { 0 })?;
        }
    }
    Ok(())
}

impl Radio {
    /// Read the V1.03 guest tone gates for A and B. A matching tone gives
    /// `Some(true)`, a blocked tone gives `Some(false)`. Returns `None`
    /// outside tone reception, including a closed carrier squelch.
    /// Carrier squelch remains separately available in [`Self::squelch_open`].
    ///
    /// # Errors
    ///
    /// Returns errors reading the ARM's receive records.
    pub fn tone_matches(&self) -> Result<[Option<bool>; 2]> {
        let [a, b] = self.dsp_tone_requests()?;
        Ok([
            gate(gate_byte(&self.cpu, 0, a.0)?),
            gate(gate_byte(&self.cpu, 1, b.0)?),
        ])
    }

    /// Add or replace a named station and let the receiver settle, as in
    /// [`Self::set_signal`]. Level zero removes any station on that frequency.
    ///
    /// # Errors
    ///
    /// Requires DSP service and a valid station. Firmware mode accepts only
    /// stations with tone off. Guest execution may fail
    /// after the change is applied.
    pub fn set_station(&mut self, station: Station) -> Result<()> {
        self.stage_station(station)?;
        self.refresh_signals()
    }

    // Recorded audio accounts for the settling interval inside the clip.
    pub(crate) fn stage_station(&mut self, station: Station) -> Result<()> {
        self.require_carrier(station.tone)?;
        station.validate()?;
        apply(&mut self.cpu.get_data_mut().devices, station);
        Ok(())
    }

    fn require_carrier(&self, tone: Tone) -> Result<()> {
        ensure!(self.dsp != DspMode::Timeout, "signal requires DSP service");
        ensure!(
            tone == Tone::Off || self.dsp == DspMode::Reply,
            "synthetic tone reports require DSP reply mode"
        );
        Ok(())
    }

    fn deadline(&self, delay_ticks: u32, tone: Tone) -> Result<u32> {
        self.require_carrier(tone)?;
        ensure!(delay_ticks > 0, "delay must be positive");
        self.cpu
            .get_data()
            .devices
            .ticks
            .checked_add(delay_ticks)
            .context("signal deadline overflows timer")
    }

    fn queue_station(&mut self, at: u32, station: Station) {
        let _old = self
            .cpu
            .get_data_mut()
            .devices
            .signal_schedule
            .insert((at, station.hz), station);
    }

    /// Schedule a named station. Replaces any queued change for the same
    /// frequency and tick. See [`Self::schedule_signal`] for timing.
    ///
    /// # Errors
    ///
    /// Requires DSP service, a valid station and a positive delay that
    /// fits the guest timer. Firmware mode accepts only stations with tone off.
    pub fn schedule_station(&mut self, delay_ticks: u32, station: Station) -> Result<()> {
        station.validate()?;
        let at = self.deadline(delay_ticks, station.tone)?;
        self.queue_station(at, station);
        Ok(())
    }

    /// Active stations ordered by frequency.
    #[must_use]
    pub fn stations(&self) -> Vec<Station> {
        let devices = &self.cpu.get_data().devices;
        devices
            .signals
            .iter()
            .map(|(&hz, &level)| {
                let (name, tone) = devices.station_info.get(&hz).cloned().unwrap_or_default();
                Station {
                    name,
                    hz,
                    level,
                    tone,
                }
            })
            .collect()
    }

    /// Remaining ticks and station data for each pending carrier change.
    #[must_use]
    pub fn station_schedule(&self) -> Vec<(u32, Station)> {
        let devices = &self.cpu.get_data().devices;
        devices
            .signal_schedule
            .iter()
            .map(|(&(deadline, _), station)| (deadline - devices.ticks, station.clone()))
            .collect()
    }
}
