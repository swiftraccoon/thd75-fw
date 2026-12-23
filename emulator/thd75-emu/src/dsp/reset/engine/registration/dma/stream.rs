// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Advance both AB-synchronized channels by one audio block. Assume
//! 48 paired peripheral requests per block. Only RX requests INT8.
//! Reload both descriptors before interrupt entry, so the handler
//! sees the next LINK, not the one that just selected a reload set.

use super::{Cpu, EXPECTED};
use crate::dsp::reset::engine::post::word;
use anyhow::{Context as _, Result, bail, ensure};

pub(in crate::dsp::reset::engine) struct Frame {
    pub(in crate::dsp::reset::engine) rx_link: u16,
    pub(in crate::dsp::reset::engine) tx_link: u16,
    pub(in crate::dsp::reset::engine) source: u32,
    pub(in crate::dsp::reset::engine) output: [u32; 96],
}

impl Cpu {
    pub(in crate::dsp::reset::engine) fn transfer_frame(
        &mut self,
        input: &[u32; 144],
    ) -> Result<Frame> {
        let dma = self.dma.as_mut().context("missing DSP EDMA state")?;
        ensure!(dma.armed && self.completion.is_none(), "DSP EDMA not ready");
        let [rx, tx, rx_high, rx_low, tx_high, tx_low] = &mut dma.params;
        let (receive, transmit) = (rx.words(), tx.words());
        let [_, _, _, dest, rb, rl, rc, _] = receive;
        let [_, source, _, _, tb, tl, tc, _] = transmit;
        let [low_rx, low_tx, high_rx, _, high_tx, _] = EXPECTED;
        let (next_rx, next_tx, current, next) = match (rl, tl) {
            (0x0003_4400, 0x0002_4440) => {
                (*rx_high, *tx_high, (low_rx, low_tx), (high_rx, high_tx))
            }
            (0x0003_4420, 0x0002_4460) => (*rx_low, *tx_low, (high_rx, high_tx), (low_rx, low_tx)),
            _ => bail!("unpaired DSP EDMA links"),
        };
        ensure!(
            (receive, transmit) == current && (next_rx.words(), next_tx.words()) == next,
            "changed DSP EDMA frame geometry"
        );

        // One McASP request moves three input words and drains two
        // output words. In AB sync CIDX is relative to the row start.
        let mut output = [0; 96];
        let rows = input
            .as_chunks::<3>()
            .0
            .iter()
            .zip(output.as_chunks_mut::<2>().0);
        for (row, (received, sent)) in (0..).zip(rows) {
            for (column, value) in (0..).zip(sent) {
                *value = word(
                    &self.memory,
                    source + row * (tc & 0xffff) + column * (tb & 0xffff),
                )?;
            }
            for (column, &value) in (0..).zip(received) {
                self.memory.store(
                    dest + row * (rc >> 16) + column * (rb >> 16),
                    4,
                    u64::from(value),
                )?;
            }
        }
        dma.frames += 1;
        *rx = next_rx;
        *tx = next_tx;
        let [_, _, _, _, _, rx_reload, _, _] = rx.words();
        let [_, _, _, _, _, tx_reload, _, _] = tx.words();
        Ok(Frame {
            rx_link: u16::try_from(rx_reload & 0xffff)?,
            tx_link: u16::try_from(tx_reload & 0xffff)?,
            source,
            output,
        })
    }
}
