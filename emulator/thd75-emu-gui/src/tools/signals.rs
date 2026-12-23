// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Timed carriers and synthetic peripheral inputs. Read the resulting
//! ADC, GPS and tone records back from the ARM on the worker thread.

use super::{frequency, parse_mhz};
use anyhow::Result;
use eframe::egui::{self, Button, DragValue, Ui};
use thd75_emu::{
    AprsMessage, AprsReport, DspMode, DspStartupStatus, DstarReport, Radio, Station, Telemetry,
    Tone,
};

mod reports;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Read,
    Schedule(u32, Station),
    Waypoint(u32, Option<(i32, i32)>),
    CancelRoute,
    Cancel,
    Advance(u16),
    Battery(u8),
    Gps(i32, i32),
    Lost,
    Aprs(AprsReport),
    Dstar(DstarReport),
    Status(u8),
}

pub(crate) struct Reply {
    startup: Option<DspStartupStatus>,
    telemetry: Telemetry,
    frequencies: [u32; 2],
    events: Vec<String>,
    pending: bool,
    waypoints: usize,
    aprs: bool,
    dstar: [bool; 2],
    stations: Vec<String>,
    messages: Vec<AprsMessage>,
    gates: [Option<bool>; 2],
    meters: [u8; 2],
    battery: u8,
    position: Option<(i32, i32)>,
    tones: [String; 2],
}

impl Action {
    pub(crate) fn script(&self) -> String {
        match self {
            Self::Read => "lab".into(),
            Self::Schedule(delay, station) => {
                let Station {
                    hz,
                    level,
                    name,
                    tone,
                } = station;
                format!("station:{delay}:{hz}:{level}:{tone}:{name}")
            }
            Self::Waypoint(delay, Some((lat, lon))) => format!("waypoint:{delay}:{lat}:{lon}"),
            Self::Waypoint(delay, None) => format!("waypoint:{delay}:lost"),
            Self::CancelRoute => "cancel-route".into(),
            Self::Cancel => "cancel-schedule".into(),
            Self::Advance(ticks) => format!("wait:{ticks}"),
            Self::Battery(value) => format!("battery:{value}"),
            Self::Gps(lat, lon) => format!("gps:{lat}:{lon}"),
            Self::Lost => "gps-lost".into(),
            Self::Aprs(report) => report.to_string(),
            Self::Dstar(report) => report.to_string(),
            Self::Status(value) => format!("dsp-status:{value}"),
        }
    }

    pub(super) fn run(&self, radio: &mut Radio) -> Result<Reply> {
        match *self {
            Self::Read => {}
            Self::Schedule(delay, ref station) => radio.schedule_station(delay, station.clone())?,
            Self::Waypoint(delay, fix) => radio.schedule_gps(delay, fix)?,
            Self::CancelRoute => radio.cancel_route(),
            Self::Cancel => radio.cancel_schedule(),
            Self::Advance(ticks) => radio.advance(ticks)?,
            Self::Battery(raw) => radio.set_battery_sample(raw)?,
            Self::Gps(lat, lon) => radio.gps_fix(lat, lon)?,
            Self::Lost => radio.gps_lost()?,
            Self::Aprs(ref report) => report.receive_for(&mut [radio])?,
            Self::Dstar(ref report) => report.receive_for(&mut [radio])?,
            Self::Status(byte) => radio.dsp_status_value(byte)?,
        }
        Ok(Reply {
            startup: radio.dsp_startup_status(),
            telemetry: radio.telemetry(),
            frequencies: radio.receiver_frequencies()?,
            events: timeline(radio),
            pending: !radio.signal_schedule().is_empty(),
            waypoints: radio.gps_schedule().len(),
            aprs: radio.aprs_ready()?,
            dstar: radio.dstar_ready()?,
            stations: radio.aprs_station_list()?,
            messages: radio.aprs_message_list()?,
            gates: radio.tone_matches()?,
            meters: radio.meter_samples()?,
            battery: radio.battery_sample()?,
            position: radio.gps_position()?,
            tones: radio
                .dsp_tone_requests()?
                .map(|request| tone(radio, request)),
        })
    }

    pub(super) const fn recoverable(&self) -> bool {
        matches!(
            self,
            Self::Read | Self::Schedule(..) | Self::Cancel | Self::Waypoint(..) | Self::CancelRoute
        )
    }
}

pub(super) struct Manager {
    latest: Option<Reply>,
    requested: bool,
    frequency: String,
    delay: u32,
    strength: u8,
    name: String,
    tone: u8,
    index: u8,
    gps_delay: u32,
    ticks: u16,
    battery: u8,
    status: u8,
    source: String,
    composer: reports::Composer,
    latitude: i32,
    longitude: i32,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            latest: None,
            requested: false,
            frequency: frequency(144_000_000),
            delay: 20,
            strength: 128,
            name: String::new(),
            tone: 0,
            index: 8,
            gps_delay: 100,
            ticks: 30,
            battery: 120,
            status: 0,
            source: "N0CALL".into(),
            composer: reports::Composer::default(),
            latitude: 40_101_222,
            longitude: -76_222_333,
        }
    }
}

impl Manager {
    pub(super) fn accept(&mut self, reply: Reply) {
        self.latest = Some(reply);
    }

    pub(super) fn reset(&mut self) {
        self.latest = None;
        self.requested = false;
    }

    fn station(name: &str, mhz: &str, level: u8, mode: u8, index: u8) -> Result<Station> {
        let station = Station {
            name: name.trim().to_owned(),
            hz: parse_mhz(mhz)?,
            level,
            tone: match mode {
                1 => Tone::Ctcss(index),
                2 => Tone::Dcs(index),
                _ => Tone::Off,
            },
        };
        station.validate()?;
        Ok(station)
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        if !self.requested {
            self.requested = true;
            return Some(Action::Read);
        }
        let Some(data) = self.latest.as_ref() else {
            return ui
                .button("Read peripherals")
                .clicked()
                .then_some(Action::Read);
        };
        if self.composer.open && data.simulated() {
            return self.reports(ui, home);
        }
        let mut next = None;
        let _row = ui.horizontal(|ui| {
            let _label = ui.strong(format!("Guest tick {}", data.telemetry.ticks));
            let _input = ui.add(
                DragValue::new(&mut self.ticks)
                    .range(1..=1000)
                    .suffix(" ticks"),
            );
            if ui.button("Advance").clicked() {
                next = Some(Action::Advance(self.ticks));
            }
            if ui.button("Refresh").clicked() {
                next = Some(Action::Read);
            }
            let _label = ui.weak("Allow 10 ticks after a signal changes.");
        });
        let station = self.station_controls(ui);
        let gps = self.gps(ui, home);
        let adc = self.adc(ui, home);
        next.or(station).or(gps).or(adc)
    }

    fn station_controls(&mut self, ui: &mut Ui) -> Option<Action> {
        let data = self.latest.as_ref()?;
        let mut next = None;
        let _row = ui.horizontal(|ui| {
            let _label = ui.label("MHz");
            let _field =
                ui.add(egui::TextEdit::singleline(&mut self.frequency).desired_width(105.0));
            for (label, hz) in ["A", "B"].into_iter().zip(data.frequencies) {
                if ui
                    .button(label)
                    .on_hover_text(format!("Use {} MHz", frequency(hz)))
                    .clicked()
                {
                    self.frequency = frequency(hz);
                }
            }
            let _delay = ui.add(
                DragValue::new(&mut self.delay)
                    .range(1..=u32::MAX)
                    .prefix("+")
                    .suffix(" ticks"),
            );
            let _level = ui
                .add(DragValue::new(&mut self.strength).prefix("Level "))
                .on_hover_text("0 removes the station.");
            let station = Self::station(
                &self.name,
                &self.frequency,
                self.strength,
                if data.simulated() { self.tone } else { 0 },
                self.index,
            );
            let queue = ui.add_enabled(station.is_ok(), Button::new("Queue"));
            match station {
                Ok(station) if queue.clicked() => {
                    next = Some(Action::Schedule(self.delay, station));
                }
                Err(e) => {
                    let _hint = queue.on_disabled_hover_text(e.to_string());
                }
                _ => {}
            }
            if ui
                .add_enabled(data.pending, Button::new("Cancel pending"))
                .clicked()
            {
                next = Some(Action::Cancel);
            }
        });
        let _row = ui.horizontal(|ui| {
            let _label = ui.label("Station");
            let _name = ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .char_limit(20)
                    .desired_width(140.0)
                    .hint_text("Optional name"),
            );
            if !data.simulated() {
                let _hint =
                    ui.weak("Choose DSP reply in Setup for tones or simulated DSP reports.");
                return;
            }
            for (i, label) in [(0, "Off"), (1, "CTCSS"), (2, "DCS")] {
                if ui.selectable_value(&mut self.tone, i, label).clicked() {
                    self.index = if i == 1 { 8 } else { 0 };
                }
            }
            let _value = ui.add_enabled(
                self.tone != 0,
                DragValue::new(&mut self.index).prefix("Index "),
            );
            let _hint = ui.weak("Use the DSP index below.");
        });
        data.timeline(ui);
        next
    }

    fn gps(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        let data = self.latest.as_ref()?;
        let mut next = None;
        let _separator = ui.separator();
        let _row = ui.horizontal(|ui| {
            let _text = ui.strong("GPS");
            let _text = ui.label("Lat");
            let _lat = ui.add(DragValue::new(&mut self.latitude).range(-90_000_000..=90_000_000));
            let _text = ui.label("Lon");
            let _lon =
                ui.add(DragValue::new(&mut self.longitude).range(-180_000_000..=180_000_000));
            let _text = ui.weak("millionths of a degree");
            if ui.button("Send fix").clicked() {
                next = Some(Action::Gps(self.latitude, self.longitude));
            }
            if ui.button("Lose fix").clicked() {
                next = Some(Action::Lost);
            }
        });
        let _row = ui.horizontal(|ui| {
            let _label = ui.label("Route");
            let _value = ui.add(
                DragValue::new(&mut self.gps_delay)
                    .range(1..=u32::MAX)
                    .prefix("+")
                    .suffix(" ticks"),
            );
            if ui.button("Queue fix").clicked() {
                next = Some(Action::Waypoint(
                    self.gps_delay,
                    Some((self.latitude, self.longitude)),
                ));
            }
            if ui.button("Queue loss").clicked() {
                next = Some(Action::Waypoint(self.gps_delay, None));
            }
            if ui
                .add_enabled(data.waypoints > 0, Button::new("Cancel route"))
                .clicked()
            {
                next = Some(Action::CancelRoute);
            }
            let _count = ui.weak(format!("{} pending", data.waypoints));
        });
        let fix = data.position.map_or_else(
            || "No fix".to_owned(),
            |(lat, lon)| format!("{:.6}°, {:.6}°", f64::from(lat) / 1e6, f64::from(lon) / 1e6),
        );
        let _label = ui.monospace(format!(
            "Guest GPS   {fix}     UART1 RX   {} bytes",
            data.telemetry.uart_received[1]
        ));
        if !data.simulated() {
            return next;
        }
        let _row = ui.horizontal(|ui| {
            let _text = ui.strong("APRS");
            let _input = ui.add(
                egui::TextEdit::singleline(&mut self.source)
                    .char_limit(6)
                    .desired_width(75.0),
            );
            self.source.make_ascii_uppercase();
            let report =
                format!("aprs:{}:{}:{}", self.source, self.latitude, self.longitude).parse();
            let valid = report.is_ok();
            let receive =
                ui.add_enabled(home && data.aprs && valid, Button::new("Receive position"));
            if receive.clicked()
                && let Ok(report) = report
            {
                next = Some(Action::Aprs(report));
            }
            if ui.button("More reports").clicked() {
                self.composer.open = true;
            }
            let _help = ui.weak(if !data.aprs {
                "From Home, press F then 5 to enable APRS."
            } else if !valid {
                "Use 1–6 letters or digits."
            } else {
                "Use the coordinates above."
            });
        });
        next
    }

    fn adc(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        let data = self.latest.as_ref()?;
        let mut next = None;
        let _separator = ui.separator();
        let _row = ui.horizontal(|ui| {
            let _text = ui.strong("ADC");
            let _label = ui.monospace(format!(
                "Meters A/B {:?}   VBAT {}",
                data.meters, data.battery
            ));
            let _raw = ui.add(DragValue::new(&mut self.battery));
            if ui
                .button("Set VBAT")
                .on_hover_text(
                    "Advances ten ticks. Try 120 before enabling signals. The guest filters later changes and can report Charge Error at 170.",
                )
                .clicked()
            {
                next = Some(Action::Battery(self.battery));
            }
            let _label = ui.weak("Raw samples, 0–255");
            data.startup_label(ui);
        });
        let _row = ui.horizontal(|ui| {
            let _text = ui.strong("DSP");
            for ((label, request), gate) in ["A", "B"].into_iter().zip(&data.tones).zip(data.gates)
            {
                let suffix = match gate {
                    Some(true) => " · pass",
                    Some(false) => " · blocked",
                    None => "",
                };
                let _label = ui.label(format!("{label}  {request}{suffix}"));
            }
            let _label = ui.label(format!(
                "0x90   {}",
                data.telemetry
                    .dsp_last_status
                    .map_or_else(|| "-".to_owned(), |v| v.to_string())
            ));
            if data.simulated() {
                let _value = ui.add(DragValue::new(&mut self.status));
                if ui.add_enabled(home, Button::new("Send status")).clicked() {
                    next = Some(Action::Status(self.status));
                }
            }
        });
        next
    }
}

fn timeline(radio: &Radio) -> Vec<String> {
    let mut events = Vec::new();
    for (delay, station) in radio
        .stations()
        .into_iter()
        .map(|s| (0, s))
        .chain(radio.station_schedule())
    {
        events.push((
            delay,
            format!(
                "{} MHz     level {:3}    {}    {}",
                frequency(station.hz),
                station.level,
                station.tone,
                station.name
            ),
        ));
    }
    for (delay, fix) in radio.gps_schedule() {
        events.push((
            delay,
            fix.map_or_else(
                || "GPS loss".to_owned(),
                |(lat, lon)| format!("GPS {lat}, {lon}"),
            ),
        ));
    }
    events.sort_by_key(|(delay, _)| *delay);
    events
        .into_iter()
        .map(|(delay, details)| {
            let when = if delay == 0 {
                "Now".to_owned()
            } else {
                format!("+{delay} ticks")
            };
            format!("{when:>13}    {details}")
        })
        .collect()
}

impl Reply {
    fn simulated(&self) -> bool {
        self.startup.is_some_and(|s| s.mode == DspMode::Reply)
    }

    fn startup_label(&self, ui: &mut Ui) {
        let Some(status) = self.startup else {
            return;
        };
        let flag = if self.simulated() {
            "simulated"
        } else if status.ambe_ready_bit() {
            "bit 7 set"
        } else {
            "bit 7 clear"
        };
        let _label = ui
            .label(format!("AMBE {:#04x} · {flag}", status.ambe_status))
            .on_hover_text(format!(
                "{status}\nThe startup flag alone cannot confirm D-STAR voice decoding."
            ));
    }

    fn timeline(&self, ui: &mut Ui) {
        if self.events.is_empty() {
            let _label =
                ui.weak("Queue stations or route points at equal delays to change them together.");
            return;
        }
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let _list = egui::ScrollArea::vertical().max_height(55.0).show_rows(
            ui,
            row_height,
            self.events.len(),
            |ui, range| {
                for line in self.events.get(range).unwrap_or_default() {
                    let _label = ui.monospace(line);
                }
            },
        );
    }
}

fn tone(radio: &Radio, (mode, code): (u8, u8)) -> String {
    let (label, request) = match mode {
        0 => return "Off".into(),
        1 => ("CTCSS", Tone::Ctcss(code)),
        2 => ("DCS", Tone::Dcs(code)),
        _ => return format!("Mode {mode} #{code}"),
    };
    let label = format!("{label} #{code}");
    radio
        .tone_label(request)
        .map_or_else(|_| label.clone(), |value| format!("{label} {value}"))
}

#[cfg(test)]
const SIMULATED: DspStartupStatus = DspStartupStatus {
    mode: DspMode::Reply,
    packet_status: 0,
    ambe_status: 0x80,
    prompt_status: 0,
    event_result: 0,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn check(
        condition: bool,
        message: impl Into<String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if condition {
            Ok(())
        } else {
            Err(message.into().into())
        }
    }

    #[test]
    fn scripts_preserve_station_and_waypoint_details() -> Result<(), Box<dyn std::error::Error>> {
        let station = Station {
            name: "Blue Ridge".into(),
            hz: 144_000_000,
            tone: Tone::Ctcss(8),
            level: 128,
        };
        assert_eq!(
            Action::Schedule(10, station).script(),
            "station:10:144000000:128:c8:Blue Ridge"
        );
        assert_eq!(
            Action::Waypoint(2, Some((-42, 100))).script(),
            "waypoint:2:-42:100"
        );
        assert_eq!(Action::Waypoint(42, None).script(), "waypoint:42:lost");
        assert_eq!(
            Action::Aprs("aprs:N0CALL:42:-1".parse()?).script(),
            "aprs:N0CALL:42:-1"
        );
        Ok(())
    }

    #[test]
    fn lab_fits_tools_and_does_not_repeat_read_requests() -> Result<(), Box<dyn std::error::Error>>
    {
        let context = egui::Context::default();
        let mut manager = Manager::default();
        let mut size = egui::Vec2::ZERO;
        let output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(704.0);
            ui.spacing_mut().item_spacing = egui::vec2(9.0, 9.0);
            assert_eq!(manager.draw(ui, true), Some(Action::Read));
            manager.accept(Reply {
                startup: Some(SIMULATED),
                telemetry: Telemetry {
                    ticks: u32::MAX,
                    dsp_last_status: Some(255),
                    ..Telemetry::default()
                },
                frequencies: [144_000_000, 430_000_000],
                pending: true,
                events: vec!["Route point".into(); 10],
                waypoints: 10,
                aprs: true,
                dstar: [true, false],
                stations: vec!["N0CALL".into()],
                messages: vec![],
                gates: [Some(false), Some(true)],
                meters: [255, 255],
                battery: 255,
                position: Some((-90_000_000, -180_000_000)),
                tones: ["CTCSS #45 123.4 Hz".into(), "DCS #100 777".into()],
            });
            assert_eq!(manager.draw(ui, true), None);
            size = ui.min_rect().size();
            manager.reset();
            assert_eq!(manager.draw(ui, true), Some(Action::Read));
        });
        output.drop_without_applying_deltas();
        check(
            size.x <= 705.0 && size.y <= 385.0,
            format!("Lab controls overflow the Tools area {size:?}"),
        )?;
        Ok(())
    }
}
