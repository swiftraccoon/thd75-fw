// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Local signals at the serial input. Tune by the receiver records (which
//! also follow scan and priority checks), leaving both gates to V1.03.

use crate::{Radio, dsp, machine::Cpu, reception};
use anyhow::{Context as _, Result, ensure};
use std::{collections::VecDeque, rc::Rc};

const HISTORY: usize = dsp::Block::PCM_RATE as usize / 2;

#[derive(Clone)]
struct Clip {
    hz: u32,
    samples: Rc<[i16]>,
    cursor: usize,
}

#[derive(Default)]
pub(super) struct Audio {
    clips: Vec<Clip>,
    pending: VecDeque<i32>,
}

// Rewinding restores the source phases. Samples already sent to a host
// device are outside guest state and must never be queued a second time.
impl Clone for Audio {
    fn clone(&self) -> Self {
        Self {
            clips: self.clips.clone(),
            pending: VecDeque::new(),
        }
    }
}

impl Audio {
    pub(super) fn input(&mut self, cpu: &Cpu<'_>, input: &mut [u32; 144]) -> Result<()> {
        if self.clips.is_empty() {
            return Ok(());
        }
        let tuned = reception::frequencies(cpu)?;
        for clip in &mut self.clips {
            let active = cpu.get_data().devices.signals.contains_key(&clip.hz);
            let [a, b] = tuned.map(|hz| active && hz == clip.hz);
            let (_, rest) = clip
                .samples
                .split_at_checked(clip.cursor)
                .context("invalid clip offset")?;
            let samples = rest.iter().chain(clip.samples.iter().cycle());
            for (row, &sample) in input.as_chunks_mut::<6>().0.iter_mut().zip(samples) {
                let word = u32::from(sample.cast_unsigned()) << 16;
                if a {
                    row[0] = word;
                }
                if b {
                    row[3] = word;
                }
            }
            clip.cursor = (clip.cursor + 24) % clip.samples.len();
        }
        Ok(())
    }

    pub(super) fn capture(&mut self, output: &[u32; 96]) {
        if !self.clips.is_empty() {
            if self.pending.len() == HISTORY {
                drop(self.pending.drain(..24));
            }
            self.pending.extend(dsp::serial_pcm(output));
        }
    }
}

impl Radio {
    /// Loop mono PCM16 samples at [the serial rate](dsp::Block::PCM_RATE).
    /// Up to two distinct frequencies may have a clip. Use [a carrier](Self::set_signal)
    /// at the same frequency to feed any receiver tuned there. Clip time
    /// advances during tuning and silence. Explicit [input](Self::dsp_input)
    /// overrides a block. Reset removes clips and rewind restores them.
    ///
    /// # Errors
    ///
    /// Requires a running DSP, nonzero frequency and a nonempty clip of
    /// at most 16 MiB. Replacing an existing frequency restarts its loop.
    pub fn set_dsp_audio(&mut self, frequency_hz: u32, samples: &[i16]) -> Result<()> {
        ensure!(frequency_hz > 0, "expected a positive frequency");
        ensure!(
            !samples.is_empty() && u64::try_from(size_of_val(samples))? <= dsp::MAX_WAV_BYTES,
            "expected nonempty audio up to 16 MiB"
        );
        let session = self
            .cpu
            .get_data_mut()
            .dsp
            .as_mut()
            .context("audio requires DSP firmware")?;
        let clips = &mut session.audio.clips;
        ensure!(
            clips.len() < 2 || clips.iter().any(|c| c.hz == frequency_hz),
            "clear one audio source before adding another"
        );
        clips.retain(|c| c.hz != frequency_hz);
        clips.push(Clip {
            hz: frequency_hz,
            samples: Rc::from(samples),
            cursor: 0,
        });
        Ok(())
    }

    /// Frequencies in Hz with a looping serial input, including silent stations.
    pub fn dsp_audio_sources(&self) -> impl Iterator<Item = u32> {
        self.cpu
            .get_data()
            .dsp
            .iter()
            .flat_map(|session| session.audio.clips.iter().map(|clip| clip.hz))
    }

    /// Disconnect one clip without removing its carrier.
    pub fn remove_dsp_audio(&mut self, frequency_hz: u32) {
        if let Some(session) = self.cpu.get_data_mut().dsp.as_mut() {
            session.audio.clips.retain(|c| c.hz != frequency_hz);
            session.audio.pending.clear();
        }
    }

    /// Drain up to the most recent half second of [mono PCM32](dsp::serial_pcm)
    /// generated with at least one source connected. No gain is applied.
    pub fn drain_dsp_audio(&mut self) -> Vec<i32> {
        self.cpu
            .get_data_mut()
            .dsp
            .as_mut()
            .map_or_else(Vec::new, |session| {
                session.audio.pending.drain(..).collect()
            })
    }
}
