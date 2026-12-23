// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Stargazer v1 archives supply slow data and codec timing. Encoded
//! voice stays with the caller's external decoder.

use super::{DstarReport, FRAME_BYTES, MAX_WAV_BYTES, MonitoredAudio, RATE, Radio, wav};
use anyhow::{Context as _, Result, ensure};

struct Archive {
    frames: usize,
    text: Option<String>,
}

impl Archive {
    fn read(data: &[u8]) -> Result<Self> {
        ensure!(
            u64::try_from(data.len())? <= MAX_WAV_BYTES,
            "voice archive exceeds 16 MiB"
        );
        let (header, body) = data
            .split_first_chunk::<16>()
            .context("short archive header")?;
        ensure!(
            header.starts_with(b"STGZAMBE\x01\x00\x0d\x00"),
            "expected Stargazer v1 archive"
        );
        let (records, tail) = body.as_chunks::<13>();
        ensure!(
            !records.is_empty() && tail.is_empty(),
            "expected whole voice records"
        );
        let mut result = Self {
            frames: records.len(),
            text: None,
        };
        let mut previous = None;
        let mut text = [b' '; 20];
        let mut seen = 0_u8;
        let mut half = None;
        for &[seq, .., x, y, z] in records {
            // Stargazer inserts concealment for missing sequence values
            // modulo 21. Duplicates and unknown values add no gap.
            if let Some(prev) = previous
                && seq < 21
                && prev < 21
            {
                let distance: u8 = (seq + 21 - prev) % 21;
                result.frames += usize::from(distance.saturating_sub(1));
                if seq < prev {
                    half = None;
                    seen = 0;
                }
            }
            previous = Some(seq);
            if seq == 0 || seq > 20 {
                half = None;
                seen = 0;
                continue;
            }
            // Consecutive odd/even triples form one six-byte block. Only
            // combine blocks from the same 21-frame superframe.
            let triple = [x ^ 0x70, y ^ 0x4f, z ^ 0x93];
            if seq % 2 == 1 {
                half = Some((seq, triple));
            } else if let Some((start, [tag @ 0x40..=0x43, a, b])) = half.take()
                && start + 1 == seq
                && result.text.is_none()
            {
                let index = tag - 0x40;
                let offset = usize::from(index) * 5;
                let [c, d, e] = triple;
                text.get_mut(offset..offset + 5)
                    .context("invalid text slot")?
                    .copy_from_slice(&[a, b, c, d, e]);
                seen |= 1 << index;
                if seen == 15 && text.iter().all(|b| (32..=126).contains(b)) {
                    let message = std::str::from_utf8(&text)?.trim();
                    if !message.is_empty() {
                        result.text = Some(message.to_owned());
                    }
                }
            }
        }
        Ok(result)
    }
}

impl DstarReport {
    /// Monitor a paired Stargazer v1 voice archive and its external
    /// decoder's 8 kHz mono WAV. Use the first complete printable
    /// short text from the archive or keep the report's fallback text.
    /// Returns gated audio and whether the archive supplied the text.
    /// The caller supplies the header. See [`Self::monitor_pcm`].
    ///
    /// ```no_run
    /// # fn demo(call:&thd75_emu::DstarReport,radio:&mut thd75_emu::Radio,archive:&[u8],wav:&[u8]) -> anyhow::Result<()> {
    /// let (audio, recovered) = call.monitor_archive(radio, archive, wav)?;
    /// assert_eq!(audio.rate, 8000);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Requires a nonempty archive and exactly 160 samples per received
    /// or concealed frame. Each file is limited to 16 MiB. A delivery
    /// error may occur after accepting the call or advancing guest time.
    pub fn monitor_archive(
        &self,
        radio: &mut Radio,
        archive: &[u8],
        recording: &[u8],
    ) -> Result<(MonitoredAudio, bool)> {
        let archive = Archive::read(archive)?;
        let (pcm, rate) = wav::read(recording)?;
        ensure!(
            rate == RATE
                && pcm.len().is_multiple_of(FRAME_BYTES)
                && pcm.len() / FRAME_BYTES == archive.frames,
            "expected {} complete 8 kHz voice frames including inferred gaps",
            archive.frames
        );
        if let Some(text) = archive.text {
            Ok((self.with_message(&text)?.decoded(radio, pcm)?, true))
        } else {
            Ok((self.decoded(radio, pcm)?, false))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let mut data = b"STGZAMBE\x01\x00\x0d\x00\x00\x00\x00\x00".to_vec();
        data.extend([0; 10]);
        data.extend([0x55, 0x2d, 0x16]);
        for (seq, &[a, b, c]) in (1..).zip(b"@HelloA fromB the Cguest".as_chunks::<3>().0) {
            data.push(seq);
            data.extend([0; 9]);
            data.extend([a ^ 0x70, b ^ 0x4f, c ^ 0x93]);
        }
        data
    }

    #[test]
    fn archive_tracks_sync_and_missing_fragments() -> Result<(), Box<dyn std::error::Error>> {
        let mut data = fixture();
        let archive = Archive::read(&data)?;
        assert_eq!(archive.frames, 9);
        assert_eq!(archive.text.as_deref(), Some("Hello from the guest"));
        drop(data.drain(42..55));
        let truncated = Archive::read(&data)?;
        assert_eq!(truncated.frames, 9);
        assert_eq!(truncated.text, None);
        data.push(0);
        assert!(Archive::read(&data).is_err(), "partial record accepted");
        assert!(Archive::read(b"STGZAMBE").is_err(), "short header accepted");
        Ok(())
    }

    #[test]
    fn count_concealment_without_combining_fragments_across_wraps()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut bytes = fixture();
        for (step, row) in (13..=20).zip(
            bytes
                .get_mut(29..)
                .context("short fixture")?
                .as_chunks_mut::<13>()
                .0,
        ) {
            *row.first_mut().context("empty record")? = step;
        }
        // One sync frame, 12 lost records and eight retained records.
        assert_eq!(Archive::read(&bytes)?.frames, 21);
        for seq in [1, 1, 0xff, 20] {
            bytes.push(seq);
            bytes.extend([0; 12]);
        }
        // 20 -> 1 skips one record. Duplicates and unknown sequences
        // still contribute a record each, without another inferred gap.
        assert_eq!(Archive::read(&bytes)?.frames, 26);
        let mut bytes = fixture();
        let records = bytes
            .get_mut(29..)
            .context("short fixture")?
            .as_chunks_mut::<13>()
            .0;
        for (seq, record) in [17, 18, 19, 20, 1, 2, 3, 4].into_iter().zip(records) {
            *record.first_mut().context("empty record")? = seq;
        }
        assert_eq!(Archive::read(&bytes)?.text, None);
        Ok(())
    }

    #[test]
    #[ignore = "requires local V1.03 sections"]
    fn archive_text_reaches_history_only_after_validating_paired_pcm()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut radio = super::super::tests::stock()?;
        radio.tap(crate::PanelKey::Mode)?;
        radio.set_signal(144_000_000, 128)?;
        let report = DstarReport::new('A', "N0CALL", "D75", "Unknown text")?;
        let input = fixture();
        let recording =
            |n| MonitoredAudio::new(RATE, &vec![12; n * FRAME_BYTES]).map(|out| out.wav);
        let before = radio.telemetry();
        assert!(
            report
                .monitor_archive(&mut radio, &input, &recording(8)?)
                .is_err(),
            "wrong length accepted"
        );
        assert_eq!(radio.telemetry(), before);
        let wav = recording(9)?;
        let (output, recovered) = report.monitor_archive(&mut radio, &input, &wav)?;
        assert!(recovered, "missed short text");
        assert_eq!(output.wav, wav);
        assert_eq!(output.ticks, 18);
        assert_eq!(
            radio.cpu.mem_read_as_vec(0xc0c2_0032, 20)?,
            b"Hello from the guest"
        );
        Ok(())
    }
}
