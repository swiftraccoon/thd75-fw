// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Step an independent ARM and DSP on the worker thread. Only a compact
//! history of completed blocks crosses back to the desktop.

use std::collections::VecDeque;

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Button, RichText, Ui};
use thd75_emu::{Radio, dsp};

use super::{ACCENT, Source};

const HISTORY: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Start,
    One,
    Ten,
    Impulse,
    Toggle,
    Stop,
}

pub(crate) struct Pair {
    receiver: dsp::Receiver,
    history: History,
}

#[derive(Clone)]
pub(crate) struct History {
    carrier: bool,
    rows: VecDeque<Row>,
}

#[derive(Clone)]
struct Row {
    number: u32,
    tick: u32,
    carrier: bool,
    input: &'static str,
    gate: bool,
    squelch: bool,
    nonzero: usize,
    command: Option<u8>,
}

const fn available(source: &Source) -> bool {
    !source.compare && !source.record && source.guide.is_none()
}

impl Action {
    // A failure partway through a batch invalidates the entire receiver.
    // Return it to the session only after all steps have succeeded.
    pub(crate) fn run(
        self,
        active: &mut Option<Box<Pair>>,
        radio: &Radio,
        source: &Source,
    ) -> Result<Option<History>> {
        let mut pair = active.take();
        ensure!(
            available(source),
            "Start one radio without recording or playback."
        );
        match self {
            Self::Stop => return Ok(None),
            Self::Start => {
                drop(pair);
                pair = Some(Box::new(Pair {
                    receiver: radio.dsp_receiver()?,
                    history: History::new(),
                }));
            }
            Self::One | Self::Ten | Self::Impulse | Self::Toggle => {
                let pair = pair.as_mut().context("Start a new DSP receiver.")?;
                let blocks = if self == Self::Ten { 10 } else { 1 };
                if self == Self::Toggle {
                    pair.history.carrier = !pair.history.carrier;
                }
                let impulse = self == Self::Impulse;
                for _ in 0..blocks {
                    let block = pair.receiver.step(pair.history.carrier, impulse)?;
                    pair.history.push(&block, impulse);
                }
            }
        }
        *active = pair;
        Ok(active.as_ref().map(|pair| pair.history.clone()))
    }
}

pub(super) fn start_button(ui: &mut Ui, source: &Source) -> Option<Action> {
    ui.add_enabled(available(source), Button::new("Start DSP receiver"))
        .on_hover_text("Step through band A audio on a separate temporary radio.")
        .on_disabled_hover_text("Use a single radio without recording or playback.")
        .clicked()
        .then_some(Action::Start)
}

const fn state(open: bool) -> &'static str {
    if open { "open" } else { "closed" }
}

impl History {
    const fn new() -> Self {
        Self {
            carrier: true,
            rows: VecDeque::new(),
        }
    }

    fn push(&mut self, block: &dsp::Block, impulse: bool) {
        if self.rows.len() == HISTORY {
            let _old = self.rows.pop_back();
        }
        self.rows.push_front(Row {
            number: block.number,
            tick: block.tick,
            carrier: self.carrier,
            input: if impulse { "impulse" } else { "zero" },
            gate: block.gate,
            squelch: block.squelch,
            nonzero: block.output.iter().filter(|&&word| word != 0).count(),
            command: block.command,
        });
    }

    pub(super) fn draw(&self, ui: &mut Ui) -> Option<Action> {
        let mut next = None;
        let _top = ui.horizontal_wrapped(|ui| {
            let _title = ui.strong("Temporary DSP receiver   ·   Band A   ·   144 MHz");
            if ui.button("Reset receiver").clicked() {
                next = Some(Action::Start);
            }
            if ui.button("Back to execution").clicked() {
                next = Some(Action::Stop);
            }
        });
        let carrier = if self.carrier { "level 128" } else { "off" };
        let current = self.rows.front().map_or_else(
            || "Ready at +90    ARM tick 110".into(),
            |row| format!("Block +{}    ARM tick {}", row.number, row.tick),
        );
        let _status = ui.monospace(format!("{current}    Carrier {carrier}"));
        let _controls = ui.horizontal_wrapped(|ui| {
            let toggle = if self.carrier {
                "Drop carrier"
            } else {
                "Restore carrier"
            };
            for (label, action) in [
                ("Step 1 block", Action::One),
                ("Step 10 blocks", Action::Ten),
                ("Inject impulse", Action::Impulse),
                (toggle, Action::Toggle),
            ] {
                if ui.button(label).clicked() {
                    next = Some(action);
                }
            }
        });
        let _hint = ui.weak(
            "Changing the carrier or injecting an impulse advances one block. Step to follow the response."
        );
        self.table(ui);
        next
    }

    fn table(&self, ui: &mut Ui) {
        let _header = ui
            .monospace("Block       Tick       Carrier  Input    Mix gate Squelch  TX / 96 IRQ 29");
        let _rows = egui::ScrollArea::vertical()
            .id_salt("dsp-receiver")
            .max_height(175.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if self.rows.is_empty() {
                    let _prompt =
                        ui.weak("Band A has retuned. Try Inject impulse, then Step 10 blocks.");
                }
                for row in &self.rows {
                    let text = RichText::new(row.line()).monospace();
                    let _line = ui.label(if row.nonzero > 0 {
                        text.color(ACCENT)
                    } else {
                        text
                    });
                }
            });
        let _note = ui.weak(format!("Last {HISTORY} blocks, newest first. TX counts nonzero serial words, including buffered audio after closure."));
    }
}

impl Row {
    fn line(&self) -> String {
        let carrier = if self.carrier { "on" } else { "off" };
        let command = self
            .command
            .map_or_else(|| "-".into(), |seq| seq.to_string());
        format!(
            "+{:<11}{:<11}{carrier:<9}{:<9}{:<9}{:<9}{:<8}{command}",
            self.number,
            self.tick,
            self.input,
            state(self.gate),
            state(self.squelch),
            self.nonzero,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_receiver_history_keeps_buffered_output_after_gate_closes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut history = History::new();
        history.carrier = false;
        let mut block = dsp::Block {
            number: 90,
            tick: 110,
            gate: false,
            squelch: true,
            command: None,
            output: [0; 96],
        };
        for _ in 0..HISTORY {
            block.number += 1;
            history.push(&block, false);
        }
        block.number += 1;
        block.tick = 113;
        block.command = Some(30);
        block.output[0] = 1;
        block.output[95] = 0x8000_0000;
        history.push(&block, true);
        assert_eq!(history.rows.len(), HISTORY);
        assert_eq!(history.rows.back().context("no earlier blocks")?.number, 92);
        let latest = history.rows.front().context("no new block")?.line();
        assert_eq!(
            latest.split_whitespace().collect::<Vec<_>>(),
            ["+123", "113", "off", "impulse", "closed", "open", "2", "30"]
        );
        block.number = u32::MAX;
        block.tick = u32::MAX;
        block.command = Some(0);
        history.push(&block, false);
        assert_eq!(history.rows.len(), HISTORY);
        let wrapped = history.rows.front().context("no wrapped sequence")?.line();
        assert_eq!(
            wrapped.split_whitespace().collect::<Vec<_>>(),
            [
                "+4294967295",
                "4294967295",
                "off",
                "zero",
                "closed",
                "open",
                "2",
                "0"
            ]
        );
        let ctx = egui::Context::default();
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(704.0);
                ui.spacing_mut().item_spacing = egui::vec2(9.0, 9.0);
                assert_eq!(history.draw(ui), None);
                let size = ui.min_rect().size();
                assert!(
                    size.x <= 705.0 && size.y <= 385.0,
                    "receiver exceeds Tools {size:?}"
                );
            })
            .drop_without_applying_deltas();
        }
        Ok(())
    }

    #[test]
    fn dsp_receiver_requires_one_unrecorded_radio() -> Result<(), Box<dyn std::error::Error>> {
        let (mut source, _) = crate::parse(["stock".into()].into_iter())?;
        assert!(available(&source));
        source.compare = true;
        assert!(!available(&source));
        source.compare = false;
        source.record = true;
        assert!(!available(&source));
        assert_eq!(
            super::super::Action::DspReceiver(Action::Impulse)
                .script()
                .as_deref(),
            Some("")
        );
        Ok(())
    }
}
