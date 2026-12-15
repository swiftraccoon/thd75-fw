// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Headless TH-D75 menu browser and local subprocess interface.
//!
//! Scripted runs print one digest per display. With `--pipe`, stdout carries
//! only framed RGB8 pixels. Both modes stop on the first rejected action.

use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
};

use anyhow::{Context, Result, bail, ensure};
use thd75_emu::{DspMode, HEIGHT, Images, Key, MicKey, Radio, Screen, View, WIDTH};

const USAGE: &str =
    "Usage: thd75-emu-cli <sections-dir> [--boot <file>] [--reply] [options] [actions...]
Actions: menu up down left right enter back frame reload remount fm-on fm-off
  --png <new-file>  Write the final display as a PNG
  --bmp <new-file>  Assign virtual Mic PF1 before actions and capture the final LCD via the guest
  --pipe            Serve one interactive session over standard input and output
Back returns from a list or closes the grid. It is unavailable at Home.
Omit actions and output files with --pipe. An invalid action ends the session.
Without --boot the emulator starts at application reset. --reply models a DSP startup reply.";

#[derive(PartialEq, Eq, Debug, Copy, Clone)]
enum Action {
    Press(Key),
    Back,
    Reload,
    Remount,
    Fm(bool),
    Frame,
}

impl Action {
    fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "menu" => Self::Press(Key::Menu),
            "up" => Self::Press(Key::Up),
            "down" => Self::Press(Key::Down),
            "left" => Self::Press(Key::Left),
            "right" => Self::Press(Key::Right),
            "enter" => Self::Press(Key::Enter),
            "back" => Self::Back,
            "reload" => Self::Reload,
            "remount" => Self::Remount,
            "fm-on" => Self::Fm(true),
            "fm-off" => Self::Fm(false),
            "frame" => Self::Frame,
            _ => bail!("unknown action or duplicate option {name:?}"),
        })
    }

    fn apply(self, radio: &mut Radio) -> Result<()> {
        match self {
            Self::Frame => Ok(()),
            Self::Reload => radio.reload(),
            Self::Remount => radio.remount(),
            Self::Fm(value) => radio.set_fm_mode(value),
            Self::Press(key) => radio.press(key),
            Self::Back => radio.press(back_key(radio.screen()?.state)?),
        }
    }
}

/// Back closes the grid. Left on the grid selects another icon.
fn back_key(view: View) -> Result<Key> {
    match view {
        View::Home => bail!("back is unavailable at Home"),
        View::Grid => Ok(Key::Menu),
        View::Group | View::Item => Ok(Key::Left),
    }
}

#[derive(Default)]
struct Options {
    boot: Option<PathBuf>,
    png: Option<PathBuf>,
    bmp: Option<PathBuf>,
    dsp: DspMode,
    pipe: bool,
    actions: Vec<Action>,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let name = arg.to_str().context("expected a key or option")?;
        let mut path = || -> Result<PathBuf> {
            let value = args
                .next()
                .filter(|p| !p.is_empty() && !p.to_string_lossy().starts_with('-'))
                .with_context(|| format!("missing path after {name}"))?;
            Ok(value.into())
        };
        match name {
            "--boot" if options.boot.is_none() => options.boot = Some(path()?),
            "--png" if options.png.is_none() => options.png = Some(path()?),
            "--bmp" if options.bmp.is_none() => options.bmp = Some(path()?),
            "--reply" if options.dsp == DspMode::Timeout => options.dsp = DspMode::Reply,
            "--pipe" if !options.pipe => options.pipe = true,
            _ => options.actions.push(Action::parse(name)?),
        }
    }
    ensure!(
        !options.pipe
            || (options.actions.is_empty() && options.png.is_none() && options.bmp.is_none()),
        "use --pipe without actions or output files"
    );
    ensure!(
        options.png.is_none() || options.bmp != options.png,
        "choose different PNG and BMP paths"
    );
    Ok(options)
}

fn encode(screen: &Screen) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut enc = png::Encoder::new(&mut bytes, WIDTH.try_into()?, HEIGHT.try_into()?);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(&screen.rgb)?;
    writer.finish()?;
    Ok(bytes)
}

/// Create each export independently. Cleanup after a failed write is best effort.
fn save(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let mut file =
        File::create_new(path).with_context(|| format!("create new file {}", path.display()))?;
    if let Err(e) = file.write_all(bytes) {
        drop(file);
        drop(std::fs::remove_file(path));
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    Ok(())
}

/// Keep the LCD1 wire names independent of Rust debug formatting.
const fn view_name(view: View) -> &'static str {
    match view {
        View::Home => "Home",
        View::Grid => "Grid",
        View::Group => "Group",
        View::Item => "Item",
    }
}

/// Bound the whole line, including LF. Read one extra byte to catch overflow.
/// EOF at a command boundary closes the session, just like `quit`.
fn read_action(input: &mut impl BufRead) -> Result<Option<Action>> {
    let mut command = String::new();
    if input.take(65).read_line(&mut command)? == 0 {
        return Ok(None);
    }
    ensure!(
        command.len() <= 64 && command.ends_with('\n'),
        "expected one short, newline-terminated action"
    );
    match command.trim_end() {
        "quit" => Ok(None),
        name => Action::parse(name).map(Some),
    }
}

/// Flush each complete frame before waiting for the next action. Any error
/// ends the session, including a write failure partway through a frame.
fn serve(radio: &mut Radio, mut input: impl BufRead, mut out: impl Write) -> Result<()> {
    loop {
        let screen = radio.screen()?;
        writeln!(
            out,
            "LCD1 {} {} {} {}",
            view_name(screen.state),
            screen.code.as_deref().unwrap_or("-"),
            u8::from(screen.can_enter),
            screen.rgb.len()
        )?;
        out.write_all(&screen.rgb)?;
        out.flush()?;
        let Some(action) = read_action(&mut input)? else {
            return Ok(());
        };
        action.apply(radio)?;
    }
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let Some(dir) = args.next() else {
        bail!("{USAGE}")
    };
    if dir == "-h" || dir == "--help" {
        println!("{USAGE}");
        return Ok(());
    }
    ensure!(!dir.to_string_lossy().starts_with('-'), "{USAGE}");
    let options = parse(args)?;
    for path in options.png.iter().chain(options.bmp.iter()) {
        ensure!(
            !path.try_exists()?,
            "output already exists: {}",
            path.display()
        );
    }
    let images = Images::load(&PathBuf::from(dir), options.boot.as_deref())?;
    let mut radio = Radio::with_dsp(images, options.dsp)?;
    if options.pipe {
        return serve(&mut radio, io::stdin().lock(), io::stdout().lock());
    }
    println!(
        "V1.03   startup={}   DSP={}",
        if options.boot.is_some() {
            "boot-program"
        } else {
            "application"
        },
        match options.dsp {
            DspMode::Reply => "synthetic-reply",
            DspMode::Timeout => "timeout",
        }
    );
    if options.bmp.is_some() {
        radio.assign_capture(MicKey::Pf1)?;
    }
    report(&radio)?;
    for action in options.actions {
        action.apply(&mut radio)?;
        report(&radio)?;
    }
    if let Some(path) = options.bmp {
        save(&path, &radio.capture(MicKey::Pf1)?)?;
    }
    if let Some(path) = options.png {
        save(&path, &encode(&radio.screen()?)?)?;
    }
    Ok(())
}

fn report(radio: &Radio) -> Result<()> {
    let screen = radio.screen()?;
    println!(
        "{:<6}  {:3}  {}",
        view_name(screen.state),
        screen.code.as_deref().unwrap_or("-"),
        radio.frame_digest()?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Result<Options> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn reject_missing_paths_and_conflicts() {
        for args in [
            &["--png", "--reply"][..],
            &["--boot"],
            &["--reply", "--reply"],
            &["--pipe", "menu"],
            &["--bmp", "test", "--png", "test"],
            &["--png", "test", "--pipe"],
        ] {
            assert!(options(args).is_err(), "unexpectedly accepted {args:?}");
        }
    }

    #[test]
    fn back_obeys_the_current_view() -> Result<()> {
        let input = options(&["menu", "back", "left"])?;
        assert_eq!(
            input.actions,
            [
                Action::Press(Key::Menu),
                Action::Back,
                Action::Press(Key::Left)
            ]
        );
        assert!(back_key(View::Home).is_err(), "Home has no parent view");
        assert_eq!(back_key(View::Grid)?, Key::Menu);
        assert_eq!(back_key(View::Group)?, Key::Left);
        assert_eq!(back_key(View::Item)?, Key::Left);
        Ok(())
    }

    #[test]
    fn pipe_consumes_one_bounded_line_at_a_time() -> Result<()> {
        let commands = format!("frame{}\nback\nquit\n", " ".repeat(58));
        let mut input = commands.as_bytes();
        assert_eq!(read_action(&mut input)?, Some(Action::Frame));
        assert_eq!(read_action(&mut input)?, Some(Action::Back));
        assert_eq!(read_action(&mut input)?, None);
        assert_eq!(read_action(&mut input)?, None);
        let long = format!("frame{}\n", " ".repeat(59));
        for invalid in [
            long.as_bytes(),
            b"frame",
            b"quit",
            b"\n",
            b"unknown\n",
            b"\xff\n",
        ] {
            let mut input = invalid;
            assert!(read_action(&mut input).is_err(), "accepted {invalid:?}");
        }
        Ok(())
    }

    #[test]
    fn writes_only_new_files() -> Result<()> {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = env::temp_dir().join(format!("thd75-emu-{}-{nonce}.png", std::process::id()));
        File::create_new(&path)?.write_all(b"original")?;
        let result = save(&path, b"replacement");
        let contents = std::fs::read(&path);
        std::fs::remove_file(path)?;
        assert_eq!(
            result
                .err()
                .context("existing export was overwritten")?
                .downcast_ref::<io::Error>()
                .map(io::Error::kind),
            Some(io::ErrorKind::AlreadyExists)
        );
        assert_eq!(contents?, b"original");
        Ok(())
    }
}
