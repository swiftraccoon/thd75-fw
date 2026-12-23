// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Interleave the ARM's sampling and timer interrupts with DSP audio.
//! Use UART service throughout. Only a DSP interrupt can clear a command.

mod report;

use super::super::receiver::FREQUENCY;
use super::{BANK, Phase, TX, respond, watch_counter, watch_signal};
use crate::machine::{Cpu, num};
use crate::peer::{self, drain_with, monitor_dma, pending};
use crate::{devices, dsp, dsp::Block, irq, mic, serial};
use anyhow::{Context as _, Result, ensure};
use std::{cell::Cell, fmt, rc::Rc};

// The retune probe took 90 individual DSP steps with ARM time paused
// at tick 110. Start the first complete timer interval after that probe.
pub(super) const RETUNED_BLOCK: u32 = 90;
pub(super) const RETUNED_COUNT: u32 = 15 + RETUNED_BLOCK;

/// A disposable V1.03 ARM and DSP pair tuned to 144 MHz on band A.
/// Create it with [`crate::Radio::dsp_receiver`]. Every step shares
/// the same guest memory, filter histories and alternating DMA banks.
pub struct Receiver {
    cpu: Cpu<'static>,
    link: dsp::Link,
    banks: [[u32; 96]; 2],
    phase: Rc<Cell<Phase>>,
    counter: Rc<Cell<u32>>,
    adc: devices::AdcClock,
    block: u32,
    failed: bool,
}

impl fmt::Debug for Receiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receiver")
            .field("block", &self.block)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl Receiver {
    // Keep both channels powered during a long gap in the carrier. A
    // separate firmware boot saves menu 920, just as on the front panel.
    // Only the guest's committed settings pass to the measured run.
    pub(in crate::peer::bridge) fn settings(images: &crate::Images) -> Result<Vec<u8>> {
        use crate::PanelKey::{Digit, Enter, Menu, Up};
        use crate::{DspMode, View, display, startup};

        const PAGE: u64 = 0xc0c0_1000;
        let defaults = startup::defaults(images)?;
        let mut cpu = startup::cold_start(images, defaults, None, DspMode::Firmware)?;
        let before = cpu.get_data().nor.activity();
        let mut expected = cpu.mem_read_as_vec(PAGE, 256)?;
        let saver = expected
            .get_mut(0x76)
            .context("missing Battery Saver setting")?;
        ensure!(*saver == 5, "expected factory Battery Saver at 1.0 second");
        *saver = 0;
        for key in [Menu, Digit(9), Digit(2), Enter, Up, Up, Up, Up, Up, Enter] {
            let (view, code, enter) = display::navigation(&cpu)?;
            cpu.get_data_mut().display = display::Display::after(view, code, enter);
            devices::scan(&mut cpu, key.scan()?)?;
        }
        let (view, code, _) = display::navigation(&cpu)?;
        let nor = &cpu.get_data().nor;
        ensure!(
            view == View::Item
                && code.as_deref() == Some("920")
                && !nor.is_pending()
                && nor.replaced_page(before)
                && nor.committed_page(0x80, 0x10, &expected)
                && cpu.mem_read_as_vec(PAGE, 256)? == expected,
            "guest did not save Battery Saver Off in menu 920"
        );
        Ok(nor.data.clone())
    }

    pub(in crate::peer::bridge) fn new(mut cpu: Cpu<'static>, link: dsp::Link) -> Result<Self> {
        let banks = link.start_audio()?;
        let phase = Rc::new(Cell::new(Phase::Idle));
        let counter = Rc::new(Cell::new(RETUNED_COUNT));
        let _counter = watch_counter(&mut cpu, Rc::clone(&phase), Some(Rc::clone(&counter)))?;
        let _signal = watch_signal(&mut cpu, Rc::clone(&phase), Some(Rc::clone(&counter)))?;
        let _dma = monitor_dma(&mut cpu)?;
        ensure!(
            cpu.get_data().devices.ticks == 110
                && cpu.get_data().devices.peer.sent == 30
                && cpu.get_data().devices.signals.get(&FREQUENCY) == Some(&128)
                && cpu.mem_read_as_vec(TX, BANK)? == link.shared()?,
            "unexpected receiver state at +90"
        );
        Ok(Self {
            cpu,
            link,
            banks,
            phase,
            counter,
            adc: devices::AdcClock::default(),
            block: RETUNED_BLOCK,
            failed: false,
        })
    }

    /// Run one block with a synthetic carrier at level 128 or absent.
    /// With `impulse` set, input row 7 in column 0 receives `0x20000000`.
    /// All other inputs are zero. The carrier drives the ARM ADC separately.
    /// Changes between ADC samples can pass unnoticed by the firmware.
    /// See [`crate::Radio::dsp_receiver`] for a replay example.
    ///
    /// # Errors
    ///
    /// A failed guest step can partially advance either processor and
    /// invalidates the receiver. Start a fresh one after an error.
    /// The 32-bit DSP service counter must have room for one more block.
    pub fn step(&mut self, carrier: bool, impulse: bool) -> Result<Block> {
        ensure!(
            !self.failed,
            "start a new receiver after an execution error"
        );
        ensure!(self.block < u32::MAX - 15, "DSP service count overflow");
        self.failed = true;
        self.block += 1;
        self.counter.set(14 + self.block);
        let elapsed = self.block - RETUNED_BLOCK;
        let mut block = Block {
            number: self.block,
            tick: 0,
            output: [0; 96],
            gate: false,
            squelch: false,
            command: None,
        };
        let phase = &self.phase;
        let link = &mut self.link;
        let banks = &mut self.banks;
        let adc = &mut self.adc;
        serial::defer_dsp(&mut self.cpu, |cpu| {
            sample(cpu, carrier, adc)?;
            let command = pending(cpu)?;
            if command {
                block.command = Some(cpu.get_data().devices.peer.sent.to_le_bytes()[0]);
                drain_with(cpu, &[0x8108], |cpu, packet| {
                    respond(cpu, phase, packet, |shared| {
                        link.audio_frame(shared, &mut block, impulse, banks)
                    })
                })?;
            } else {
                let mut shared = cpu.mem_read_as_vec(TX, BANK)?;
                link.audio_frame(&mut shared, &mut block, impulse, banks)?;
                cpu.mem_write(TX, &shared)?;
            }
            if elapsed.is_multiple_of(Block::BLOCKS_PER_TICK) {
                ensure!(
                    peer::tone_requests(cpu)?.iter().all(|&(mode, _)| mode == 0),
                    "unsupported tone mode"
                );
                irq::system_tick(cpu)?;
            }
            let state = cpu.get_data();
            block.tick = state.devices.ticks;
            ensure!(
                phase.get() == Phase::Idle
                    && !pending(cpu)?
                    && state.devices.peer.replies == 9
                    && state.devices.peer.sent == num(cpu, TX + 0x97e0, 4)?
                    && !state.nor.is_pending()
                    && cpu.mem_read_as_vec(TX, BANK)? == link.shared()?,
                "incomplete paired receiver exchange"
            );
            Ok(())
        })
        .with_context(|| format!("executing receiver block +{}", self.block))?;
        self.failed = false;
        Ok(block)
    }
}

// Complete the sample DMA before the DSP reads shared RAM, including
// during carrier loss. Leave the next deadline to the guest.
fn sample(cpu: &mut Cpu<'_>, carrier: bool, adc: &mut devices::AdcClock) -> Result<()> {
    let devices = &mut cpu.get_data_mut().devices;
    if carrier {
        let _old = devices.signals.insert(FREQUENCY, 128);
    } else {
        let _old = devices.signals.remove(&FREQUENCY);
        devices.settle_until = devices.ticks + 1;
    }
    if adc.advance(cpu)? {
        devices::compare(cpu)?;
        mic::drain(cpu, 255)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
