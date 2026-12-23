// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Recover the stock serial trace from the CLI's mono WAV.

use anyhow::{Context as _, Result};
use png as _;
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use thd75_emu::dsp::BlockDigest;
use thd75_emu_cli as _;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct Directory(PathBuf);

impl Directory {
    fn new() -> Result<Self> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let serial = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "thd75-dsp-wav-{}-{nonce}-{serial}",
            std::process::id()
        ));
        #[cfg(unix)]
        let mut dir = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let _ = dir.mode(0o700);
        }
        dir.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

#[test]
fn dsp_wav_preserves_existing_files_before_boot() -> Result<(), Box<dyn std::error::Error>> {
    let files = Directory::new()?;
    let path = files.0.join("test.wav");
    fs::write(&path, b"original")?;
    for args in [
        &["--dsp-wav", "hit=32"][..],
        &["--dsp-wav-normalized", "hit=32"],
        &["--firmware-dsp", "--dsp-audio", "A", "in.wav"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"))
            .arg(files.0.join("missing-sections"))
            .args(args)
            .arg(&path)
            .output()?;
        let error = std::str::from_utf8(&result.stderr)?;
        assert_eq!(result.status.code(), Some(1), "{error}");
        assert!(error.contains("output already exists"), "{error}");
    }
    assert_eq!(fs::read(path)?, b"original");
    Ok(())
}

#[test]
fn dsp_wav_rejects_path_aliases_before_boot() -> Result<(), Box<dyn std::error::Error>> {
    let files = Directory::new()?;
    for args in [
        &["--dsp-wav", "hit=32", "out.wav", "--png", "./out.wav"][..],
        &["--dsp-wav", "hit=32", "out.wav", "--profile", "./out.wav"],
        &[
            "--dsp-wav",
            "hit=32",
            "out.wav",
            "--export-config",
            "./out.wav",
        ],
        &[
            "--dsp-wav",
            "hit=32",
            "out.wav",
            "--copy-profile",
            "./out.wav",
        ],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"))
            .current_dir(&files.0)
            .arg(files.0.join("missing-sections"))
            .args(args)
            .output()?;
        let error = std::str::from_utf8(&result.stderr)?;
        assert_eq!(result.status.code(), Some(1), "{error}");
        assert!(error.contains("different new path"), "{error}");
        assert!(
            !files.0.join("out.wav").try_exists()?,
            "alias left output for {args:?}"
        );
    }
    Ok(())
}

#[test]
fn dsp_wav_rejects_missing_parent_aliases_before_boot() -> Result<(), Box<dyn std::error::Error>> {
    let files = Directory::new()?;
    for (output, alias) in [
        ("sub/out.wav", "./sub/out.wav"),
        ("sub/../out.wav", "out.wav"),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"))
            .current_dir(&files.0)
            .arg(files.0.join("missing-sections"))
            .args(["--dsp-wav", "hit=32", output, "--png", alias])
            .output()?;
        let error = std::str::from_utf8(&result.stderr)?;
        assert_eq!(result.status.code(), Some(1), "{error}");
        assert!(error.contains("different new path"), "{error}");
        assert!(
            !files.0.join(output).try_exists()?,
            "alias left output for {output}"
        );
        assert!(
            !files.0.join(alias).try_exists()?,
            "alias left alias for {alias}"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn dsp_wav_rejects_symlink_aliases_before_boot() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;
    let files = Directory::new()?;
    let other = files.0.join("other");
    let cwd = files.0.join("cwd");
    fs::create_dir_all(other.join("dir"))?;
    fs::create_dir_all(&cwd)?;
    symlink("../other/dir", cwd.join("link"))?;
    let result = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"))
        .current_dir(&cwd)
        .arg(files.0.join("missing-sections"))
        .args([
            "--dsp-wav",
            "hit=32",
            "link/../out.wav",
            "--png",
            "../other/out.wav",
        ])
        .output()?;
    let error = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(1), "{error}");
    assert!(error.contains("different new path"), "{error}");
    assert!(
        !other.join("out.wav").try_exists()?,
        "alias left output: {error}"
    );
    let existing = other.join("existing.wav");
    fs::write(&existing, b"existing")?;
    symlink(&existing, cwd.join("existing-link.wav"))?;
    let result = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"))
        .current_dir(&cwd)
        .arg(files.0.join("missing-sections"))
        .args([
            "--dsp-wav",
            "hit=32",
            "../other/existing.wav",
            "--png",
            "existing-link.wav",
        ])
        .output()?;
    let error = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(1), "{error}");
    assert!(error.contains("different new path"), "{error}");
    assert_eq!(fs::read(&existing)?, b"existing");
    Ok(())
}

fn application() -> Result<Command> {
    let sections = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
    let _ = command.arg(sections);
    if let Some(boot) = env::var_os("THD75_BOOT") {
        let _ = command.arg("--boot").arg(boot);
    }
    Ok(command)
}

// Repeat one period of a 2 kHz sine at 48 kHz, plus a partial block.
fn pcm16(silence: bool) -> Vec<u8> {
    let mut wav = b"RIFF".to_vec();
    wav.extend(9638_u32.to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(48_000_u32.to_le_bytes());
    wav.extend(96_000_u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend(9602_u32.to_le_bytes());
    let period = [
        0_i16, 2120, 4096, 5793, 7094, 7913, 8192, 7913, 7094, 5793, 4096, 2120, 0, -2120, -4096,
        -5793, -7094, -7913, -8192, -7913, -7094, -5793, -4096, -2120,
    ];
    for sample in period.into_iter().cycle().take(4801) {
        wav.extend(if silence {
            [0; 2]
        } else {
            sample.to_le_bytes()
        });
    }
    wav
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_wav_live_audio_follows_band_and_squelch() -> Result<(), Box<dyn std::error::Error>> {
    let files = Directory::new()?;
    let tone = files.0.join("sine.wav");
    let silence = files.0.join("silence.wav");
    fs::write(&tone, pcm16(false))?;
    fs::write(&silence, pcm16(true))?;
    for (band, frequency, other) in [("A", 144_000_000, "B"), ("B", 430_000_000, "A")] {
        let closed = files.0.join(format!("closed-{band}.wav"));
        let quiet = files.0.join(format!("quiet-{band}.wav"));
        let open = files.0.join(format!("open-{band}.wav"));
        let result = application()?
            .arg(format!("signal-hz:{frequency}:128"))
            .arg(format!("expect:squelch:{band}:on"))
            .arg(format!("expect:squelch:{other}:off"))
            .args(["--dsp-audio", other])
            .arg(&tone)
            .arg(&closed)
            .args(["--dsp-audio", band])
            .arg(&silence)
            .arg(&quiet)
            .args(["--dsp-audio", band])
            .arg(&tone)
            .arg(&open)
            .arg(format!("expect:level:{band}:128"))
            .arg(format!("expect:squelch:{other}:off"))
            .output()?;
        let log = std::str::from_utf8(&result.stderr)?;
        if !result.status.success() {
            return Err(log.to_owned().into());
        }
        for anchor in [
            "4801 input samples  23 padded  201 blocks + 32 tail",
            "raw peak 67925",
            "TX 5404 nonzero of 22368 words",
            "70dce13faf6a3c4ffd1b9ca9b522677fc98f32a79fc79035c778bf8df921c1c7",
        ] {
            assert!(log.contains(anchor), "missing {anchor} in {log}");
        }
        for path in [closed, quiet] {
            let bytes = fs::read(path)?;
            let (_, data) = bytes.split_first_chunk::<44>().context("short recording")?;
            assert_eq!(data.len(), 5592 * 4);
            assert!(data.iter().all(|&byte| byte == 0), "unexpected output");
        }
        let bytes = fs::read(open)?;
        let (_, data) = bytes.split_first_chunk::<44>().context("short recording")?;
        let peak = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&v| i32::from_le_bytes(v).unsigned_abs())
            .max();
        assert_eq!(peak, Some(1 << 30));
    }
    assert_eq!(fs::read(tone)?, pcm16(false));
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_wav_alias_collision_is_rejected_before_output_and_partial_outputs_remain()
-> Result<(), Box<dyn std::error::Error>> {
    let files = Directory::new()?;
    let result = application()?
        .current_dir(&files.0)
        .args([
            "--timeout",
            "--dsp-wav",
            "hit=32",
            "out.wav",
            "--png",
            "./out.wav",
        ])
        .output()?;
    let log = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(1), "{log}");
    assert!(log.contains("different new path"), "{log}");
    assert!(
        !files.0.join("out.wav").try_exists()?,
        "alias wrote output: {log}"
    );
    let partial = files.0.join("partial.wav");
    let result = application()?
        .current_dir(&files.0)
        .args(["--timeout", "--dsp-wav", "hit=32"])
        .arg(&partial)
        .arg("expect:view:Grid")
        .output()?;
    let log = std::str::from_utf8(&result.stderr)?;
    assert_eq!(result.status.code(), Some(1), "{log}");
    assert!(
        partial.try_exists()?,
        "earlier WAV output was removed: {log}"
    );
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS and optionally THD75_BOOT"]
fn dsp_wav_exports_serial_audio_across_the_old_boundary() -> Result<(), Box<dyn std::error::Error>>
{
    let files = Directory::new()?;
    let path = files.0.join("serial audio.wav");
    let listen = files.0.join("normalized.wav");
    let result = application()?
        .args([
            "--timeout",
            "--dsp-wav",
            "off=60,off-hit=30,on=58,hit=32,on=821",
        ])
        .arg(&path)
        .args(["--dsp-wav-normalized", "off=60,off-hit=30,on=58,hit=32"])
        .arg(&listen)
        .output()?;
    let log = std::str::from_utf8(&result.stderr)?;
    if !result.status.success() {
        return Err(log.to_owned().into());
    }
    for anchor in [
        "All 1001 blocks",
        "of 96096 words",
        "24024 mono PCM32 samples at 48000 Hz (modeled)",
        "raw peak 25691",
        "Normalized playback  output peak 1073741824",
    ] {
        assert!(log.contains(anchor), "missing {anchor} in {log}");
    }
    let mut frames = std::str::from_utf8(&result.stdout)?.lines().skip(1);
    let first = frames.next().context("missing initial screen")?;
    assert_eq!(
        frames.next(),
        Some(first),
        "export advanced the running guest"
    );
    let bytes = fs::read(path)?;
    let (header, pcm) = bytes.split_first_chunk::<44>().context("short WAV")?;
    assert_eq!(&header[..4], b"RIFF");
    assert_eq!(&header[4..8], &96_132_u32.to_le_bytes());
    assert_eq!(&header[8..24], b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    assert_eq!(&header[24..28], &48_000_u32.to_le_bytes());
    assert_eq!(&header[28..32], &192_000_u32.to_le_bytes());
    assert_eq!(&header[32..40], b"\x04\0\x20\0data");
    assert_eq!(&header[40..], &96_096_u32.to_le_bytes());
    assert_eq!(pcm.len(), 96_096);

    // Hash the first 180 blocks, the dsp-continuous experiment. On stock V1.03 all
    // other TX columns are zero, so we can reconstruct the exact trace.
    let mut hash = BlockDigest::default();
    for block in pcm.as_chunks::<96>().0.iter().take(180) {
        let mut output = [0; 96];
        for ([first, ..], &sample) in output
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(block.as_chunks::<4>().0)
        {
            *first = u32::from_le_bytes(sample);
        }
        hash.update_tx(&output);
    }
    assert_eq!(
        hash.finish(),
        "3d641507b8026b1a6df3ea3e388adfcbc815d715dda22ef0a261fef059a0ce58"
    );
    let playback = fs::read(listen)?;
    let (normalized, samples) = playback
        .split_first_chunk::<44>()
        .context("short playback")?;
    assert_eq!(&header[8..40], &normalized[8..40]);
    assert_eq!(samples.len(), 17_280);
    for (&raw, &scaled) in pcm
        .as_chunks::<4>()
        .0
        .iter()
        .zip(samples.as_chunks::<4>().0)
    {
        let expected = (i64::from(i32::from_le_bytes(raw)) << 30) / 25_691;
        assert_eq!(i64::from(i32::from_le_bytes(scaled)), expected);
    }
    Ok(())
}
