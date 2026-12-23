// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Play the running DSP's mono serial output. The UI owns the only
//! writer. The device callback owns all resampling state and never waits
//! for the guest, allocates a buffer or formats a diagnostic.

use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicI32, AtomicU32, AtomicUsize,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
};

use anyhow::{Context as _, Result, bail, ensure};
use cpal::{
    Device, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _},
};
use thd75_emu::dsp::Block;

pub(crate) const DEFAULT_GAIN_DB: f32 = 60.0;

const PER_MS: usize = (Block::PCM_RATE / 1000) as usize;
const PREBUFFER: usize = 120 * PER_MS;
// Keep normal latency bounded. Reserve two extra seconds for the
// explicit preview and one slot to distinguish a full ring from empty.
const LIVE: usize = 500 * PER_MS;
const SLOTS: usize = LIVE + 2000 * PER_MS + 1;

pub(crate) struct Speaker {
    _stream: Stream,
    writer: Writer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) buffered_ms: u32,
    pub(crate) underruns: u32,
    pub(crate) overruns: u32,
    pub(crate) prebuffering: bool,
}

struct Shared {
    samples: Box<[AtomicI32]>,
    read: AtomicUsize,
    written: AtomicUsize,
    gain: AtomicU32,
    paused: AtomicBool,
    prebuffering: AtomicBool,
    underruns: AtomicU32,
    overruns: AtomicU32,
    failed: AtomicBool,
}

// Cell keeps the producer single-threaded even though push takes &self.
struct Writer {
    shared: Arc<Shared>,
    next: Cell<usize>,
}

struct Playback {
    shared: Arc<Shared>,
    rate: u32,
    phase: u32,
    playing: bool,
}

const fn distance(read: usize, written: usize) -> usize {
    (written + SLOTS - read) % SLOTS
}

fn gain(db: f32) -> f32 {
    10.0_f32.powf(db.clamp(0.0, 90.0) / 20.0)
}

impl Writer {
    fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                samples: (0..SLOTS).map(|_| AtomicI32::new(0)).collect(),
                read: AtomicUsize::new(0),
                written: AtomicUsize::new(0),
                gain: AtomicU32::new(gain(DEFAULT_GAIN_DB).to_bits()),
                paused: AtomicBool::new(false),
                prebuffering: AtomicBool::new(true),
                underruns: AtomicU32::new(0),
                overruns: AtomicU32::new(0),
                failed: AtomicBool::new(false),
            }),
            next: Cell::new(0),
        }
    }

    // Release publishes the completed portion of each block. The reader
    // returns slots only after finishing its callback. A full queue drops
    // the incoming suffix without overwriting samples in use.
    fn push(&self, pcm: &[i32]) {
        self.enqueue(pcm, LIVE);
    }

    fn enqueue(&self, pcm: &[i32], capacity: usize) {
        let start = self.next.get();
        let used = distance(self.shared.read.load(Acquire), start);
        let count = pcm.len().min(capacity.saturating_sub(used));
        if count < pcm.len() {
            let _previous = self.shared.overruns.fetch_add(1, Relaxed);
        }
        let slots = self
            .shared
            .samples
            .iter()
            .skip(start)
            .chain(&self.shared.samples);
        for (slot, sample) in slots.zip(pcm).take(count) {
            slot.store(*sample, Relaxed);
        }
        let end = (start + count) % SLOTS;
        self.next.set(end);
        self.shared.written.store(end, Release);
    }

    fn status(&self) -> Result<Status> {
        let queue = &self.shared;
        ensure!(
            !queue.failed.load(Relaxed),
            "Audio output stopped. Reopen the speaker."
        );
        Ok(Status {
            buffered_ms: u32::try_from(
                distance(queue.read.load(Acquire), self.next.get()) / PER_MS,
            )?,
            underruns: queue.underruns.load(Relaxed),
            overruns: queue.overruns.load(Relaxed),
            prebuffering: queue.prebuffering.load(Relaxed),
        })
    }
}

impl Playback {
    const fn new(shared: Arc<Shared>, rate: u32) -> Self {
        Self {
            shared,
            rate,
            phase: 0,
            playing: false,
        }
    }

    fn stream<T: SizedSample + FromSample<f32>>(
        mut self,
        device: &Device,
        config: StreamConfig,
    ) -> Result<Stream> {
        let channels = usize::from(config.channels);
        let queue = Arc::clone(&self.shared);
        Ok(device.build_output_stream(
            config,
            move |output: &mut [T], _| self.render(output, channels),
            move |error| match error.kind() {
                ErrorKind::Xrun => {
                    let _previous = queue.underruns.fetch_add(1, Relaxed);
                }
                ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
                _ => queue.failed.store(true, Relaxed),
            },
            None,
        )?)
    }

    // Count once per starvation, then wait for a fresh prebuffer. A
    // planned pause lets queued audio drain without logging an underrun.
    fn render<T: Sample + FromSample<f32>>(&mut self, output: &mut [T], channels: usize) {
        let queue = &self.shared;
        let mut read = queue.read.load(Relaxed);
        let mut available = distance(read, queue.written.load(Acquire));
        // A pause may have cut the first block short. Drain even that
        // tail now so it cannot play after a retune or a rewind.
        if !self.playing && available < PREBUFFER && (available == 0 || !queue.paused.load(Relaxed))
        {
            output.fill(T::EQUILIBRIUM);
            return;
        }
        let gain = f32::from_bits(queue.gain.load(Relaxed));
        self.playing = true;
        for frame in output.chunks_mut(channels) {
            if available == 0 {
                if self.playing && !queue.paused.load(Relaxed) {
                    let _previous = queue.underruns.fetch_add(1, Relaxed);
                }
                self.playing = false;
                self.phase = 0;
                frame.fill(T::EQUILIBRIUM);
                continue;
            }
            // Keep the exact rational phase across output callbacks,
            // including device rates like 44.1 kHz. Hold the last point
            // if the second sample is still owned by the producer.
            let sample = |index| {
                queue
                    .samples
                    .get(index)
                    .map_or(0.0, |v: &AtomicI32| f32::from_sample(v.load(Relaxed)))
            };
            let a = sample(read);
            let b = if available > 1 {
                sample((read + 1) % SLOTS)
            } else {
                a
            };
            let t = f32::from_sample(f64::from(self.phase) / f64::from(self.rate));
            let x = (b - a).mul_add(t, a) * gain;
            // Near unity slope for quiet speech. Even a full-scale step
            // stays at or below a quarter of host full scale.
            frame.fill(T::from_sample(x / (16.0 * x).mul_add(x, 1.0).sqrt()));
            self.phase += Block::PCM_RATE;
            let step = ((self.phase / self.rate) as usize).min(available);
            self.phase %= self.rate;
            available -= step;
            read = (read + step) % SLOTS;
        }
        queue.read.store(read, Release);
        queue.prebuffering.store(!self.playing, Relaxed);
    }
}

impl Speaker {
    /// Open the default output only on request. Dropping the speaker
    /// closes the stream and discards pending PCM.
    pub(crate) fn open() -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("No audio output device.")?;
        let default = device.default_output_config()?;
        let config = default.config();
        ensure!(
            config.channels > 0 && (8000..=768_000).contains(&config.sample_rate),
            "Unsupported speaker configuration."
        );
        let writer = Writer::new();
        let player = Playback::new(Arc::clone(&writer.shared), config.sample_rate);
        let stream = match default.sample_format() {
            SampleFormat::F32 => player.stream::<f32>(&device, config),
            SampleFormat::F64 => player.stream::<f64>(&device, config),
            SampleFormat::I8 => player.stream::<i8>(&device, config),
            SampleFormat::I16 => player.stream::<i16>(&device, config),
            SampleFormat::I24 => player.stream::<cpal::I24>(&device, config),
            SampleFormat::I32 => player.stream::<i32>(&device, config),
            SampleFormat::I64 => player.stream::<i64>(&device, config),
            SampleFormat::U8 => player.stream::<u8>(&device, config),
            SampleFormat::U16 => player.stream::<u16>(&device, config),
            SampleFormat::U24 => player.stream::<cpal::U24>(&device, config),
            SampleFormat::U32 => player.stream::<u32>(&device, config),
            SampleFormat::U64 => player.stream::<u64>(&device, config),
            other => bail!("Unsupported speaker sample format {other}."),
        }?;
        stream.play()?;
        Ok(Self {
            _stream: stream,
            writer,
        })
    }

    pub(crate) fn push(&self, pcm: &[i32]) {
        self.writer.push(pcm);
    }

    pub(crate) fn push_preview(&self, pcm: &[i32]) {
        self.writer.enqueue(pcm, SLOTS - 1);
    }

    pub(crate) fn status(&self) -> Result<Status> {
        self.writer.status()
    }

    pub(crate) fn set_gain_db(&self, db: f32) {
        if db.is_finite() {
            self.writer.shared.gain.store(gain(db).to_bits(), Relaxed);
        }
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.writer.shared.paused.store(paused, Relaxed);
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

    fn local(rate: u32) -> (Writer, Playback) {
        let writer = Writer::new();
        let player = Playback::new(Arc::clone(&writer.shared), rate);
        (writer, player)
    }

    #[test]
    fn starvation_counts_once_until_refilled_and_pauses_drain_quietly()
    -> Result<(), Box<dyn std::error::Error>> {
        let (writer, mut player) = local(Block::PCM_RATE);
        let partial = vec![67_500; PREBUFFER / 2];
        writer.push(&partial);
        let mut buffer = vec![0_u16; PREBUFFER + 1];
        player.render(&mut buffer, 1);
        assert!(buffer.iter().all(|&v| v == u16::EQUILIBRIUM));
        assert_eq!(writer.status()?.buffered_ms, 60);
        assert_eq!(writer.status()?.underruns, 0);
        writer.push(&partial);
        player.render(&mut buffer, 1);
        let (last, audio) = buffer.split_last().context("empty test buffer")?;
        assert_eq!(*last, u16::EQUILIBRIUM);
        assert!(audio.iter().all(|&v| v > u16::EQUILIBRIUM));
        assert!(writer.status()?.prebuffering);
        writer.push(&partial);
        player.render(&mut buffer, 1);
        assert!(buffer.iter().all(|&v| v == u16::EQUILIBRIUM));
        assert_eq!(writer.status()?.underruns, 1);
        writer.shared.paused.store(true, Relaxed);
        player.render(&mut buffer, 1);
        assert!(buffer.iter().any(|&v| v > u16::EQUILIBRIUM));
        assert_eq!(writer.status()?.buffered_ms, 0);
        assert_eq!(writer.status()?.underruns, 1);
        writer.shared.failed.store(true, Relaxed);
        assert!(writer.status().is_err());
        Ok(())
    }

    #[test]
    fn overflow_preserves_unread_samples_across_wrap() -> Result<(), Box<dyn std::error::Error>> {
        let (writer, mut player) = local(Block::PCM_RATE);
        writer.push(&vec![1000; LIVE]);
        writer.push(&[-1000; 24]);
        assert_eq!(writer.status()?.buffered_ms, 500);
        assert_eq!(writer.status()?.overruns, 1);
        let mut buffer = vec![0_i16; PREBUFFER];
        player.render(&mut buffer, 1);
        assert!(buffer.iter().all(|&v| v > 0));
        writer.push(&vec![-1000; PREBUFFER + 1]);
        assert_eq!(writer.status()?.overruns, 2);
        let mut rest = vec![0_i16; LIVE - PREBUFFER];
        player.render(&mut rest, 1);
        assert!(rest.iter().all(|&v| v > 0));
        player.render(&mut buffer, 1);
        assert!(buffer.iter().all(|&v| v < 0));
        assert_eq!(writer.status()?.buffered_ms, 0);
        Ok(())
    }

    #[test]
    fn preview_wraps_without_overwriting_live_audio() -> Result<(), Box<dyn std::error::Error>> {
        let (writer, mut player) = local(Block::PCM_RATE);
        let mut output = vec![0_i16; LIVE];
        writer.push(&vec![1000; LIVE]);
        player.render(&mut output, 1);
        writer.push(&vec![1000; LIVE]);
        writer.enqueue(&vec![-1000; 2000 * PER_MS], SLOTS - 1);
        assert_eq!(writer.status()?.buffered_ms, 2500);
        assert_eq!(writer.status()?.overruns, 0);
        writer.push(&[0]);
        assert_eq!(writer.status()?.overruns, 1);
        player.render(&mut output, 1);
        assert!(output.iter().all(|&x| x > 0));
        for _ in 0..4 {
            player.render(&mut output, 1);
            assert!(output.iter().all(|&x| x < 0));
        }
        assert_eq!(writer.status()?.buffered_ms, 0);
        Ok(())
    }

    #[test]
    fn rational_clock_survives_callback_boundaries() -> Result<(), Box<dyn std::error::Error>> {
        for (rate, frames) in [(16_000, 1600), (44_100, 4410), (48_000, 4800)] {
            let (writer, mut player) = local(rate);
            writer.push(&vec![67_500; PREBUFFER]);
            let mut output = vec![0.0_f32; frames * 2];
            for chunk in output.chunks_mut(254) {
                player.render(chunk, 2);
            }
            assert_eq!(player.phase, 0);
            assert_eq!(writer.status()?.buffered_ms, 20);
            assert!(!writer.status()?.prebuffering);
            for [left, right] in output.as_chunks::<2>().0 {
                assert_eq!(left.to_bits(), right.to_bits());
                assert!((0.03..0.032).contains(left));
            }
        }
        Ok(())
    }

    #[test]
    fn interpolation_precedes_gain_and_soft_limit() -> Result<(), Box<dyn std::error::Error>> {
        let (writer, mut player) = local(2 * Block::PCM_RATE);
        writer.push(&[i32::MIN, i32::MAX]);
        writer.push(&vec![0; PREBUFFER]);
        writer.shared.gain.store(gain(90.0).to_bits(), Relaxed);
        let mut output = [0.0_f32; 5];
        player.render(&mut output, 1);
        let [low, midpoint, high, _, silence] = output;
        check(
            output.iter().all(|v| v.abs() <= 0.25),
            "output exceeded soft limit",
        )?;
        check(low < -0.24 && high > 0.24, "wrong extremes")?;
        check(midpoint.abs() < 0.0001, "wrong midpoint")?;
        check(silence.to_bits() == 0, "silence was not zero")?;
        check(gain(-10.0).to_bits() == 1.0_f32.to_bits(), "wrong low gain")?;
        check(
            gain(120.0).to_bits() == gain(90.0).to_bits(),
            "wrong high gain",
        )?;
        Ok(())
    }

    #[test]
    #[ignore = "opt in with THD75_SPEAKER_TEST=1 to open the default device with digital silence"]
    fn default_device_drains_silence() -> Result<(), Box<dyn std::error::Error>> {
        use std::{
            env, thread,
            time::{Duration, Instant},
        };

        if env::var("THD75_SPEAKER_TEST").as_deref() != Ok("1") {
            return Ok(());
        }
        let speaker = Speaker::open()?;
        speaker.set_gain_db(0.0);
        speaker.push(&vec![0; PREBUFFER / 2]);
        let status = speaker.status()?;
        assert!(status.prebuffering);
        assert_eq!(status.buffered_ms, 60);
        speaker.push(&vec![0; PREBUFFER / 2]);
        speaker.set_paused(true);
        let deadline = Instant::now() + Duration::from_secs(3);
        while speaker.status()?.buffered_ms > 0 {
            check(
                Instant::now() < deadline,
                "Speaker did not drain 120 ms of silence.",
            )?;
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}
