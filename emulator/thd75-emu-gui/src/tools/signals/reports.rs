// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compose one local receive event with the same grammar used in CLI
//! replays. History always comes from the guest's configuration mirror.

use super::{Action, Manager, Reply};
use anyhow::Result;
use eframe::egui::{self, Button, DragValue, Ui};
use thd75_emu::{AprsMessage, AprsReport, DstarReport, Radio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Position,
    Moving,
    Weather,
    Object,
    Telemetry,
    Message,
    Ack,
    Dstar,
}

const KINDS: [(Kind, &str); 8] = [
    (Kind::Position, "Position"),
    (Kind::Moving, "Moving"),
    (Kind::Weather, "Weather"),
    (Kind::Object, "Object"),
    (Kind::Telemetry, "Telemetry"),
    (Kind::Message, "Message"),
    (Kind::Ack, "Ack"),
    (Kind::Dstar, "D-STAR"),
];

pub(super) struct Composer {
    pub(super) open: bool,
    kind: Kind,
    band: char,
    suffix: String,
    short_text: String,
    direction: u16,
    speed: u16,
    temperature: i16,
    gust: u16,
    object: String,
    to: String,
    id: String,
    ack_id: String,
    message: String,
    sequence: u16,
    analog: [u8; 5],
    bits: String,
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            open: false,
            kind: Kind::Moving,
            band: 'A',
            suffix: "D75".into(),
            short_text: "Hello from the lab!".into(),
            direction: 90,
            speed: 12,
            temperature: 73,
            gust: 16,
            object: "Ridge".into(),
            to: "K1ABC".into(),
            id: String::new(),
            ack_id: "15".into(),
            message: "Hello friend".into(),
            sequence: 22,
            analog: [23, 45, 67, 89, 101],
            bits: "11001001".into(),
        }
    }
}

fn text(ui: &mut Ui, label: &str, value: &mut String, limit: usize, width: f32) {
    let _label = ui.label(label);
    let _value = ui.add(
        egui::TextEdit::singleline(value)
            .char_limit(limit)
            .desired_width(width),
    );
}

impl Composer {
    fn report(&self, source: &str, latitude: i32, longitude: i32) -> Result<Action> {
        let coords = format!("{latitude}:{longitude}");
        let fields = match self.kind {
            Kind::Position => coords,
            Kind::Dstar => {
                return DstarReport::new(self.band, source, &self.suffix, &self.short_text)
                    .map(Action::Dstar);
            }
            Kind::Moving => format!("move:{coords}:{}:{}", self.direction, self.speed),
            Kind::Weather => format!(
                "weather:{coords}:{}:{}:{}:{}",
                self.temperature, self.direction, self.speed, self.gust
            ),
            Kind::Object => format!("object:{coords}:{}", self.object),
            Kind::Telemetry => {
                let [a1, a2, a3, a4, a5] = self.analog;
                format!(
                    "telemetry:{}:{a1}:{a2}:{a3}:{a4}:{a5}:{}",
                    self.sequence, self.bits
                )
            }
            Kind::Message => format!("message:{}:{}:{}", self.to, self.id, self.message),
            Kind::Ack => format!("ack:{}:{}", self.to, self.ack_id),
        };
        Radio::validate_aprs_source(source)?;
        format!("aprs:{source}:{fields}")
            .parse::<AprsReport>()
            .map(Action::Aprs)
    }

    fn fields(&mut self, ui: &mut Ui) {
        match self.kind {
            Kind::Moving | Kind::Weather => {
                let weather = self.kind == Kind::Weather;
                let _dir = ui.add(
                    DragValue::new(&mut self.direction)
                        .range(0..=360)
                        .prefix(if weather { "Wind from " } else { "Course " })
                        .suffix("°"),
                );
                let _speed = ui.add(
                    DragValue::new(&mut self.speed)
                        .range(0..=999)
                        .suffix(if weather { " mph" } else { " knots" }),
                );
                if weather {
                    let _gust = ui.add(
                        DragValue::new(&mut self.gust)
                            .range(0..=999)
                            .prefix("Gust ")
                            .suffix(" mph"),
                    );
                    let _temp = ui.add(
                        DragValue::new(&mut self.temperature)
                            .range(-99..=999)
                            .suffix(" °F"),
                    );
                }
            }
            Kind::Object => text(ui, "Object name", &mut self.object, 9, 110.0),
            Kind::Telemetry => {
                let _seq = ui.add(
                    DragValue::new(&mut self.sequence)
                        .range(0..=999)
                        .prefix("Seq "),
                );
                let _label = ui.label("A1–A5");
                for n in &mut self.analog {
                    let _channel = ui.add(DragValue::new(n));
                }
                text(ui, "Bits", &mut self.bits, 8, 80.0);
            }
            Kind::Message | Kind::Ack => {
                text(ui, "To", &mut self.to, 6, 72.0);
                self.to.make_ascii_uppercase();
                let id = if self.kind == Kind::Message {
                    &mut self.id
                } else {
                    &mut self.ack_id
                };
                text(ui, "ID", id, 5, 62.0);
                if self.kind == Kind::Message {
                    text(ui, "Text", &mut self.message, 67, 286.0);
                }
            }
            Kind::Dstar => {
                text(ui, "Suffix", &mut self.suffix, 4, 56.0);
                self.suffix.make_ascii_uppercase();
                text(ui, "Short text", &mut self.short_text, 20, 236.0);
                let _note = ui.weak("DIRECT to CQCQCQ");
            }
            Kind::Position => {}
        }
    }
}

impl Manager {
    pub(super) fn reports(&mut self, ui: &mut Ui, home: bool) -> Option<Action> {
        let data = self.latest.as_ref()?;
        let mut next = None;
        let form = &mut self.composer;
        let _top = ui.horizontal(|ui| {
            if ui.button("Back to Lab").clicked() {
                form.open = false;
            }
            let _label = ui.strong("Simulated reports");
            if ui.button("Refresh").clicked() {
                next = Some(Action::Read);
            }
            let _hint = ui.weak(if form.kind == Kind::Dstar {
                "Press MODE and open a carrier on the same band."
            } else if data.aprs {
                "Receive locally and close Tools to view the LCD."
            } else {
                "From Home, press F then 5 to enable APRS."
            });
        });
        let _row = ui.horizontal(|ui| {
            for (kind, label) in KINDS {
                let _kind = ui.selectable_value(&mut form.kind, kind, label);
            }
        });
        let _row = ui.horizontal(|ui| {
            text(
                ui,
                "From",
                &mut self.source,
                if form.kind == Kind::Dstar { 8 } else { 6 },
                82.0,
            );
            self.source.make_ascii_uppercase();
            match form.kind {
                Kind::Dstar => {
                    for ((band, hz), ready) in
                        ['A', 'B'].into_iter().zip(data.frequencies).zip(data.dstar)
                    {
                        let state = if ready { "ready" } else { "idle" };
                        let _band = ui.selectable_value(
                            &mut form.band,
                            band,
                            format!("{band}  {} MHz · {state}", super::frequency(hz)),
                        );
                    }
                }
                Kind::Message => {
                    let _note =
                        ui.weak("Match menu 500. Leave ID blank to keep receiving after a pause.");
                }
                Kind::Ack => {
                    let _note = ui.weak("Match menu 500 and enter a message ID.");
                }
                Kind::Telemetry => {
                    let _note = ui.weak("Five raw samples (0–255) and eight binary digits.");
                }
                _ => {
                    let _label = ui.label("Lat");
                    let _lat =
                        ui.add(DragValue::new(&mut self.latitude).range(-90_000_000..=90_000_000));
                    let _label = ui.label("Lon");
                    let _lon = ui
                        .add(DragValue::new(&mut self.longitude).range(-180_000_000..=180_000_000));
                    let _note = ui.weak("millionths of a degree");
                }
            }
        });
        let _fields = ui.horizontal(|ui| form.fields(ui));
        let _row = ui.horizontal(|ui| {
            let report = form.report(&self.source, self.latitude, self.longitude);
            let [a, b] = data.dstar;
            let ready = match (form.kind, form.band) {
                (Kind::Dstar, 'A') => a,
                (Kind::Dstar, _) => b,
                _ => data.aprs,
            };
            let button = ui.add_enabled(
                home && ready && report.is_ok(),
                Button::new("Receive report"),
            );
            match report {
                Ok(action) if button.clicked() => next = Some(action),
                Err(e) => {
                    let _hint = ui.weak(e.to_string());
                }
                _ => {}
            }
        });
        let _separator = ui.separator();
        if form.kind == Kind::Dstar {
            let _hint = ui.label(
                "Simulates a D-STAR report without decoding voice. In Lab, choose A or B, \
                 queue level 128 and advance 30 ticks. Return here to receive. Close Tools \
                 to read the call, then press Left to dismiss. Menu 600 shows RX History.",
            );
        } else {
            data.history(ui);
        }
        next
    }
}

impl Reply {
    fn history(&self, ui: &mut Ui) {
        ui.columns(2, |columns| {
            let [left, right] = columns else {
                return;
            };
            let _title = left.strong(format!("Station List ({})", self.stations.len()));
            let _stations = egui::ScrollArea::vertical()
                .id_salt("stations")
                .max_height(115.0)
                .show(left, |ui| {
                    for (i, name) in self.stations.iter().enumerate() {
                        let _name = ui.monospace(format!("{:3}  {name}", i + 1));
                    }
                });
            let _title = right.strong(format!("Incoming messages ({})", self.messages.len()));
            let _messages = egui::ScrollArea::vertical()
                .id_salt("messages")
                .max_height(115.0)
                .show(right, |ui| {
                    for AprsMessage { source, id, text } in &self.messages {
                        let _row = ui.label(format!("{source}  {id}   {text}"));
                    }
                });
        });
    }
}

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
    fn every_report_fits_the_tools_window() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let mut manager = Manager::default();
        manager.composer.open = true;
        manager.accept(Reply {
            startup: Some(super::super::SIMULATED),
            telemetry: thd75_emu::Telemetry::default(),
            frequencies: [144_000_000, 430_000_000],
            events: Vec::new(),
            pending: false,
            waypoints: 0,
            aprs: true,
            dstar: [true, true],
            stations: vec!["N0CALL".into(); 100],
            messages: vec![
                AprsMessage {
                    source: "N0CALL".into(),
                    id: "12345".into(),
                    text: "T".repeat(67)
                };
                100
            ],
            gates: [None; 2],
            meters: [0; 2],
            battery: 0,
            position: None,
            tones: ["Off".into(), "Off".into()],
        });
        for (kind, label) in KINDS {
            manager.composer.kind = kind;
            let mut size = egui::Vec2::ZERO;
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(704.0);
                ui.spacing_mut().item_spacing = egui::vec2(9.0, 9.0);
                assert_eq!(manager.reports(ui, true), None);
                size = ui.min_rect().size();
            });
            output.drop_without_applying_deltas();
            check(
                size.x <= 705.0 && size.y <= 385.0,
                format!("{label} does not fit Tools {size:?}"),
            )?;
        }
        Ok(())
    }

    #[test]
    fn all_default_reports_parse_and_replay() -> Result<(), Box<dyn std::error::Error>> {
        let mut form = Composer::default();
        for (kind, _) in KINDS {
            form.kind = kind;
            let action = form.report("N0CALL", 42, -1)?;
            let line = action.script();
            let replay = if kind == Kind::Dstar {
                Action::Dstar(line.parse()?)
            } else {
                Action::Aprs(line.parse()?)
            };
            assert_eq!(action, replay);
        }
        Ok(())
    }
}
