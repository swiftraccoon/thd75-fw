// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Native display and front keys for one offline TH-D75 emulator.

mod capture;
mod panel;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use eframe::egui::{self, ColorImage, Context, TextureHandle, TextureOptions};
use thd75_emu::{DspMode, HEIGHT, Images, Key, MicKey, Radio, Screen, View, WIDTH};

const USAGE: &str = "Usage: thd75-emu-gui <sections-dir> [--boot <file>] [--reply] [--capture-dir <directory>] [--check]";

#[derive(Clone)]
struct Source {
    directory: PathBuf,
    boot: Option<PathBuf>,
    dsp: DspMode,
    capture: Option<PathBuf>,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<(Source, bool)> {
    let (mut directory, mut boot, mut check) = (None, None, false);
    let mut dsp = DspMode::Timeout;
    let mut capture = None;
    while let Some(arg) = args.next() {
        if arg == "--check" && !check {
            check = true;
        } else if arg == "--reply" && dsp == DspMode::Timeout {
            dsp = DspMode::Reply;
        } else if arg == "--capture-dir" && capture.is_none() {
            let dir = args.next().context(USAGE)?;
            ensure!(!dir.to_string_lossy().starts_with('-'), "{USAGE}");
            capture = Some(PathBuf::from(dir));
        } else if arg == "--boot" && boot.is_none() {
            let file = args.next().context(USAGE)?;
            ensure!(!file.to_string_lossy().starts_with('-'), "{USAGE}");
            boot = Some(PathBuf::from(file));
        } else if directory.is_none() && !arg.to_string_lossy().starts_with('-') {
            directory = Some(PathBuf::from(arg));
        } else {
            bail!("{USAGE}");
        }
    }
    Ok((
        Source {
            directory: directory.context(USAGE)?,
            boot,
            dsp,
            capture: capture
                .map(|dir| capture::directory(&dir, check))
                .transpose()?,
        },
        check,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Press(Key),
    Restart,
    ToggleFm,
    Remount,
    Assign,
    Save,
}

struct Frame {
    screen: Screen,
    assigned: bool,
    fm_mode: bool,
    export: Option<Result<PathBuf>>,
}

/// The worker sends one startup frame and one frame per accepted command.
/// Dropping the command sender ends the worker after any in-flight action.
struct Worker {
    commands: SyncSender<Command>,
    replies: Receiver<Result<Frame>>,
}

impl Worker {
    fn start(source: Source, ctx: Context) -> Result<Self> {
        let (commands, requests) = mpsc::sync_channel(1);
        let (frames, replies) = mpsc::channel();
        // Construct and drop the CPU on this thread. Only owned RGB frames,
        // user actions and errors cross the channel.
        let _worker = thread::Builder::new()
            .name("TH-D75".into())
            .spawn(move || {
                let run = || -> Result<()> {
                    let images = Images::load(&source.directory, source.boot.as_deref())?;
                    let mut radio = Radio::with_dsp(images, source.dsp)?;
                    let mut export = None;
                    loop {
                        let frame = Frame {
                            screen: radio.screen()?,
                            fm_mode: radio.fm_mode()?,
                            assigned: source.capture.is_some() && radio.assigned(MicKey::Pf1)?,
                            export: export.take(),
                        };
                        if frames.send(Ok(frame)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                        match requests.recv() {
                            Ok(Command::Press(key)) => radio.press(key)?,
                            Ok(Command::Restart) => radio.reload()?,
                            Ok(Command::ToggleFm) => radio.set_fm_mode(!radio.fm_mode()?)?,
                            Ok(Command::Remount) => radio.remount()?,
                            Ok(Command::Assign) => {
                                ensure!(source.capture.is_some(), "capture not enabled");
                                radio.assign_capture(MicKey::Pf1)?;
                            }
                            Ok(Command::Save) => {
                                let dir =
                                    source.capture.as_deref().context("capture not enabled")?;
                                export = Some(capture::save(dir, &radio.capture(MicKey::Pf1)?));
                            }
                            Err(_) => break,
                        }
                    }
                    Ok(())
                };
                if let Err(error) = run() {
                    // The window may have closed while the guest was running.
                    drop(frames.send(Err(error)));
                    ctx.request_repaint();
                }
            })?;
        Ok(Self { commands, replies })
    }
}

struct App {
    source: Source,
    worker: Worker,
    screen: Option<Screen>,
    texture: Option<TextureHandle>,
    busy: bool,
    error: Option<String>,
    assigned: bool,
    fm_mode: bool,
    export: Option<Result<PathBuf>>,
}

impl App {
    fn new(source: Source, ctx: &Context) -> Result<Self> {
        ctx.set_theme(egui::Theme::Dark);
        Ok(Self {
            worker: Worker::start(source.clone(), ctx.clone())?,
            source,
            screen: None,
            texture: None,
            busy: true,
            error: None,
            assigned: false,
            fm_mode: false,
            export: None,
        })
    }

    fn accept(&mut self, ctx: &Context, frame: Frame) -> Result<()> {
        let Frame {
            screen,
            assigned,
            fm_mode,
            export,
        } = frame;
        ensure!(
            screen.rgb.len() == WIDTH * HEIGHT * 3,
            "Invalid LCD dimensions"
        );
        let pixels = ColorImage::from_rgb([WIDTH, HEIGHT], &screen.rgb);
        if let Some(texture) = &mut self.texture {
            texture.set(pixels, TextureOptions::NEAREST);
        } else {
            self.texture = Some(ctx.load_texture("LCD", pixels, TextureOptions::NEAREST));
        }
        self.screen = Some(screen);
        self.assigned = assigned;
        self.fm_mode = fm_mode;
        self.export = export;
        self.busy = false;
        Ok(())
    }

    fn update(&mut self, ui: &mut egui::Ui) -> Result<()> {
        if self.busy {
            match self.worker.replies.try_recv() {
                Ok(frame) => self.accept(ui.ctx(), frame?)?,
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
                Err(TryRecvError::Disconnected) => bail!("The emulator worker stopped."),
            }
        }
        if let Some(action) = panel::draw(self, ui) {
            self.dispatch(ui.ctx(), action)?;
        }
        Ok(())
    }

    /// Ignore input until the worker publishes the state for the last command.
    /// After a fatal guest error, Retry creates a new guest with factory settings.
    fn dispatch(&mut self, ctx: &Context, action: Command) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        match action {
            Command::Restart if self.error.is_some() => {
                self.worker = Worker::start(self.source.clone(), ctx.clone())?;
                self.error = None;
            }
            Command::Press(key) if !self.screen.as_ref().is_some_and(|s| s.allows(key)) => {
                return Ok(());
            }
            Command::ToggleFm | Command::Remount
                if self.screen.as_ref().is_none_or(|s| s.state != View::Home) =>
            {
                return Ok(());
            }
            Command::Assign | Command::Save if self.capture_action() != Some(action) => {
                return Ok(());
            }
            _ => self
                .worker
                .commands
                .try_send(action)
                .context("sending a radio key")?,
        }
        self.busy = true;
        ctx.request_repaint();
        Ok(())
    }

    fn capture_action(&self) -> Option<Command> {
        let _directory = self.source.capture.as_ref()?;
        let screen = self.screen.as_ref()?;
        if self.assigned {
            Some(Command::Save)
        } else if screen.state == View::Home {
            Some(Command::Assign)
        } else {
            None
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if let Err(error) = self.update(ui) {
            self.error = Some(format!("{error:#}"));
            self.busy = false;
            self.screen = None;
            self.texture = None;
            ui.ctx().request_repaint();
        }
    }
}

/// Exercise the same worker, texture uploads, input routing and layout without a window.
fn check(source: Source) -> Result<()> {
    use egui::Key as K;
    let ctx = Context::default();
    let mut app = App::new(source, &ctx)?;
    let mut original = None;
    let mut fm = false;
    for (key, view) in [
        (None, View::Home),
        (Some(K::M), View::Grid),
        (Some(K::Enter), View::Group),
        (Some(K::Enter), View::Item),
        (Some(K::Escape), View::Group),
        (Some(K::Escape), View::Grid),
        (Some(K::Escape), View::Home),
        (Some(K::F5), View::Home),
        (Some(K::F), View::Home),
        (Some(K::M), View::Grid),
        (Some(K::Enter), View::Group),
        (Some(K::ArrowDown), View::Group),
        (Some(K::Enter), View::Item),
        (Some(K::Escape), View::Group),
        (Some(K::Escape), View::Grid),
        (Some(K::Escape), View::Home),
        (Some(K::F), View::Home),
        (Some(K::R), View::Home),
    ] {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                panel::DEFAULT_SIZE,
            )),
            ..Default::default()
        };
        if let Some(key) = key {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut command = None;
            ctx.run_ui(input, |ui| command = panel::draw(&app, ui).or(command))
                .drop_without_applying_deltas();
            app.dispatch(&ctx, command.context("unhandled keyboard input")?)?;
        }
        ensure!(app.busy, "no response to {key:?} {:?}", app.error);
        let frame = app.worker.replies.recv_timeout(Duration::from_secs(90))??;
        ensure!(frame.screen.state == view, "unexpected view after {key:?}");
        if key == Some(K::F) {
            fm = !fm;
        }
        ensure!(frame.fm_mode == fm, "FM mode changed unexpectedly");
        if view == View::Item {
            let code = if fm { "710" } else { "100" };
            ensure!(
                frame.screen.code.as_deref() == Some(code),
                "missing menu {code}"
            );
        }
        if view == View::Home && !fm {
            ensure!(
                original.get_or_insert_with(|| frame.screen.rgb.clone()) == &frame.screen.rgb,
                "home screen changed"
            );
        }
        app.accept(&ctx, frame)?;
    }
    if app.source.capture.is_some() {
        capture::check(&mut app, &ctx)?;
    }
    println!("GUI navigation, display, restart, FM mode and card remount passed.");
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "{USAGE}
--boot starts at the supplied Boot Program. The default starts at application reset.
--reply supplies a simulated DSP response during startup.
--capture-dir enables Mic PF1 assignment on Home and Save BMP to an existing directory.
--check runs without a window. With --capture-dir, it requires an empty temporary
directory and writes one BMP there. Otherwise the check writes nothing."
        );
        return Ok(());
    }
    let (source, headless) = parse(args.into_iter())?;
    if headless {
        return check(source);
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(panel::DEFAULT_SIZE)
            .with_min_inner_size(panel::MIN_SIZE),
        ..Default::default()
    };
    eframe::run_native(
        "TH-D75 Firmware Emulator",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(source, &cc.egui_ctx)?))),
    )
    .map_err(|e| anyhow!("Cannot open the native window. {e}"))
}
