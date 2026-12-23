// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

#![doc = include_str!("../README.md")]

//! Display and front keys for an offline TH-D75 or a linked comparison pair.

mod browser;
mod capture;
mod desktop;
mod pace;
mod panel;
mod playback;
mod recording;
mod speaker;
mod tools;
mod worker;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use eframe::egui::{self, ColorImage, Context, TextureHandle, TextureOptions};
use thd75_emu::{
    CatalogPatch, DspMode, HEIGHT, Key, PanelKey, Project, Radio, Screen, Telemetry, View, WIDTH,
};

const USAGE: &str = "Usage: thd75-emu-gui [<sections-dir|updater.exe>] [--boot <file>] [--boot-input <n>] [--reply | --firmware-dsp | --timeout] [--profile <dir>] [--patched <dir> | --catalog <name> | --project <file>] [--compare] [--capture-dir <directory>] [--paused] [--record | --replay <file> | --demo <name>] [--check]";

#[derive(Clone)]
struct Source {
    guide: Option<playback::Guide>,
    record: bool,
    directory: PathBuf,
    boot_input: u8,
    paused: bool,
    import: Option<PathBuf>,
    prepared: Option<(thd75_emu::VirtualBackup, bool)>,
    boot: Option<PathBuf>,
    patched: Option<PathBuf>,
    catalog: Option<CatalogPatch>,
    project: Option<Project>,
    compare: bool,
    profile: Option<PathBuf>,
    dsp: DspMode,
    capture: Option<PathBuf>,
}

impl Source {
    fn has_patch(&self, patch: CatalogPatch) -> bool {
        self.catalog == Some(patch) || self.project.as_ref().is_some_and(|p| p.contains(patch))
    }

    fn open_radio(&self) -> Result<Radio> {
        let mut radio = if let Some(project) = &self.project {
            project.open(
                &self.directory,
                self.boot.as_deref(),
                self.dsp,
                self.profile.as_deref(),
                self.boot_input,
            )?
        } else if let Some(patch) = self.catalog {
            patch.open(
                &self.directory,
                self.boot.as_deref(),
                self.dsp,
                self.profile.as_deref(),
                self.boot_input,
            )?
        } else {
            Radio::open_with_input(
                &self.directory,
                self.boot.as_deref(),
                self.patched.as_deref(),
                self.dsp,
                self.profile.as_deref(),
                self.boot_input,
            )?
        };
        if let Some(path) = &self.import {
            desktop::restore(&mut radio, path, self.prepared.as_ref()).context(
                "Restore failed. Retry opens the radio without restoring. \
                 Select the backup again in Setup to retry the restore.",
            )?;
            radio.save_profile()?;
        }
        radio.set_clock_running(true);
        Ok(radio)
    }
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<(Source, bool)> {
    let (mut directory, mut boot, mut check) = (None, None, false);
    let mut dsp = None;
    let mut boot_input = None;
    let mut paused = false;
    let mut compare = false;
    let mut record = false;
    let mut guide = None;
    let mut catalog = None;
    let mut project = None;
    let (mut capture, mut patched, mut profile) = (None, None, None);
    while let Some(arg) = args.next() {
        if arg == "--boot-input" && boot_input.is_none() {
            let value = args.next().context(USAGE)?;
            let value = value.to_str().context(USAGE)?.parse::<u8>()?;
            ensure!(value <= 15, "expected boot input 0..15");
            boot_input = Some(value);
        } else if arg == "--catalog" && catalog.is_none() {
            let value = args.next().context(USAGE)?;
            catalog = Some(value.to_str().context(USAGE)?.parse()?);
        } else if arg == "--compare" && !compare {
            compare = true;
        } else if arg == "--demo" && guide.is_none() {
            guide = Some(playback::Guide::demo(
                args.next().context(USAGE)?.to_str().context(USAGE)?,
            )?);
        } else if arg == "--replay" && guide.is_none() {
            guide = Some(playback::Guide::read(args.next().context(USAGE)?.into())?);
        } else if arg == "--record" && !record {
            record = true;
        } else if arg == "--paused" && !paused {
            paused = true;
        } else if arg == "--check" && !check {
            check = true;
        } else if arg == "--reply" && dsp.is_none() {
            dsp = Some(DspMode::Reply);
        } else if arg == "--firmware-dsp" && dsp.is_none() {
            dsp = Some(DspMode::Firmware);
        } else if arg == "--timeout" && dsp.is_none() {
            dsp = Some(DspMode::Timeout);
        } else if matches!(
            arg.to_str(),
            Some("--capture-dir" | "--boot" | "--patched" | "--profile" | "--project")
        ) {
            let slot = match arg.to_str() {
                Some("--capture-dir") => &mut capture,
                Some("--boot") => &mut boot,
                Some("--patched") => &mut patched,
                Some("--project") => &mut project,
                _ => &mut profile,
            };
            let value = args.next().context(USAGE)?;
            ensure!(
                slot.is_none() && !value.is_empty() && !value.to_string_lossy().starts_with('-'),
                "{USAGE}"
            );
            *slot = Some(PathBuf::from(value));
        } else if directory.is_none() && !arg.to_string_lossy().starts_with('-') {
            directory = Some(PathBuf::from(arg));
        } else {
            bail!("{USAGE}");
        }
    }
    let dsp = dsp.unwrap_or_else(|| {
        guide
            .as_ref()
            .map_or_else(DspMode::default, playback::Guide::default_dsp)
    });
    if let Some(lesson) = &guide {
        lesson.validate_dsp(dsp)?;
    }
    let source = Source {
        record,
        project: project.as_deref().map(Project::read).transpose()?,
        catalog,
        compare,
        directory: directory.context(USAGE)?,
        boot_input: boot_input.unwrap_or(0),
        paused: paused || check || compare || guide.is_some(),
        guide,
        import: None,
        prepared: None,
        boot,
        patched,
        profile,
        dsp,
        capture,
    };
    source.validate(check)?;
    Ok((
        Source {
            capture: source
                .capture
                .as_deref()
                .map(|dir| capture::directory(dir, check))
                .transpose()?,
            ..source
        },
        check,
    ))
}

impl Source {
    fn validate(&self, check: bool) -> Result<()> {
        ensure!(
            !check || self.profile.is_none(),
            "use --check with a temporary session, omit --profile"
        );
        ensure!(
            !self.record
                || (self.profile.is_none() && !self.compare && (!check || self.capture.is_some())),
            "record one temporary radio. --check --record needs --capture-dir"
        );
        ensure!(
            self.guide.is_none()
                || (!self.compare
                    && !self.record
                    && self.profile.is_none()
                    && self.capture.is_none()),
            "playback uses one temporary radio without recording or exports"
        );
        let edits = [
            self.catalog.is_some(),
            self.patched.is_some(),
            self.project.is_some(),
        ]
        .into_iter()
        .filter(|value| *value)
        .count();
        ensure!(edits <= 1, "choose --catalog, --project or --patched");
        ensure!(
            !self.compare || (edits == 1 && self.profile.is_none() && self.capture.is_none()),
            "use --compare with a preview or edited directory and no profile or exports"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Press(Key),
    Tap(PanelKey),
    Hold(PanelKey),
    TimedHold(PanelKey, u16),
    Chord(PanelKey, PanelKey, u16),
    Turn(i16),
    Wait,
    Advance(u16),
    Pause,
    Setup,
    Tools,

    Power,
    Backup,
    Cancel,
    Restart,
    ToggleFm,
    Remount,
    Assign,
    Save,
}

#[derive(Clone, Copy, Default)]
struct KeyState {
    modes: [u8; 2],
    locked: bool,
    assigned: bool,
    fm_mode: bool,
}

impl KeyState {
    fn scanning(self) -> bool {
        self.modes != [0; 2]
    }
}

struct Frame {
    pcm: Vec<i32>,
    reference: Option<worker::Reference>,
    readings: tools::Readings,
    response: Option<Result<tools::Reply>>,
    screen: Screen,
    activity: Telemetry,
    dsp_blocks: Option<u64>,
    clock: String,
    keys: KeyState,
    export: Option<Result<PathBuf>>,
}

/// The worker sends one startup frame and one frame per accepted command.
/// Dropping the command sender ends the worker after any in-flight action.
struct Worker {
    commands: Option<SyncSender<(Request, Option<PathBuf>)>>,
    thread: Option<thread::JoinHandle<()>>,
    replies: Receiver<Result<Frame>>,
}

#[derive(Debug)]
enum Request {
    Play(usize),
    Panel(Command),
    Tool(tools::Action),
}

impl Worker {
    fn start(source: Source, ctx: Context) -> Result<Self> {
        // Live audio may have one 50 ms period running and one queued.
        let (commands, requests) = mpsc::sync_channel::<(Request, Option<PathBuf>)>(2);
        let (frames, replies) = mpsc::channel();
        // Construct and drop the CPU on this thread. The UI receives owned
        // LCD frames, audio samples and readings at command boundaries.
        let worker = thread::Builder::new()
            .name("TH-D75".into())
            .spawn(move || {
                if let Err(error) = worker::run(&source, &ctx, &requests, &frames) {
                    // The window may have closed while the guest was running.
                    drop(frames.send(Err(error)));
                    ctx.request_repaint();
                }
            })?;
        Ok(Self {
            commands: Some(commands),
            replies,
            thread: Some(worker),
        })
    }
}

// Finish an accepted action and its profile write before the window exits.
impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.commands.take());
        if let Some(worker) = self.thread.take() {
            drop(worker.join());
        }
    }
}

// Idle frames share the same single-request channel as user actions, but
// controls stay enabled and queue input while an idle frame is in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    None,
    Idle,
    Audio,
    AudioPair,
    Action,
}

impl Pending {
    const fn idle(self) -> bool {
        matches!(self, Self::Idle | Self::Audio | Self::AudioPair)
    }

    // A redraw may arrive just after the next audio deadline. Submit
    // one more period while the worker is busy so the guest need not
    // wait for another redraw. Never queue behind an interactive action.
    const fn advance(self, live: bool) -> Option<Self> {
        match (self, live) {
            (Self::None, false) => Some(Self::Idle),
            (Self::None, true) => Some(Self::Audio),
            (Self::Audio, true) => Some(Self::AudioPair),
            _ => None,
        }
    }

    const fn accepted(self) -> Self {
        match self {
            Self::AudioPair => Self::Audio,
            _ => Self::None,
        }
    }
}

struct App {
    player: playback::Player,
    source: Source,
    worker: Worker,
    screen: Option<Screen>,
    pending: VecDeque<panel::Input>,
    activity: Telemetry,
    dsp_blocks: Option<u64>,
    clock: String,
    texture: Option<TextureHandle>,
    comparison: Option<panel::Comparison>,
    layout: panel::LayoutState,
    request: Pending,
    pace: pace::Pace,
    controls: panel::Controls,
    tools: tools::Tools,
    setup: bool,
    error: Option<String>,
    keys: KeyState,
    export: Option<Result<PathBuf>>,
}

impl App {
    fn new(mut source: Source, ctx: &Context) -> Result<Self> {
        ctx.set_theme(egui::Theme::Dark);
        let worker = Worker::start(source.clone(), ctx.clone())?;
        // Importing is a one-time action. Retry must not silently reapply it.
        source.import = None;
        source.prepared = None;
        Ok(Self {
            worker,
            player: playback::Player::default(),
            pace: pace::Pace::new(source.paused),
            controls: if cfg!(test) {
                panel::Controls::default()
            } else {
                panel::Controls::load()
            },
            tools: tools::Tools::default(),
            setup: false,
            clock: String::new(),
            source,
            screen: None,
            pending: VecDeque::new(),
            activity: Telemetry::default(),
            dsp_blocks: None,
            texture: None,
            comparison: None,
            layout: panel::LayoutState::default(),
            request: Pending::Action,
            error: None,
            keys: KeyState::default(),
            export: None,
        })
    }

    fn accept(&mut self, ctx: &Context, frame: Frame) -> Result<()> {
        let Frame {
            pcm,
            reference,
            readings,
            response,
            screen,
            activity,
            dsp_blocks,
            clock,
            keys,
            export,
        } = frame;
        ensure!(
            screen.rgb.len() == WIDTH * HEIGHT * 3,
            "Invalid LCD dimensions"
        );
        // Most automatic ticks leave all 43,200 LCD pixels unchanged.
        if self
            .screen
            .as_ref()
            .is_none_or(|prev| prev.rgb != screen.rgb)
        {
            let pixels = ColorImage::from_rgb([WIDTH, HEIGHT], &screen.rgb);
            if let Some(texture) = &mut self.texture {
                texture.set(pixels, TextureOptions::NEAREST);
            } else {
                self.texture = Some(ctx.load_texture("LCD", pixels, TextureOptions::NEAREST));
            }
        }
        if let Some(reference) = reference {
            panel::Comparison::upload(
                ctx,
                &mut self.comparison,
                reference,
                &screen,
                self.screen.as_ref(),
            )?;
        }
        if self.pace.speed() == 1 {
            self.tools.audio.push(&pcm);
        }
        self.player.accept();
        self.tools.accept(readings, response);
        self.screen = Some(screen);
        self.clock = clock;
        if !self.request.idle() {
            self.pace.reset();
            self.export = export;
        }
        self.activity = activity;
        self.dsp_blocks = dsp_blocks;
        self.keys = keys;
        self.request = self.request.accepted();
        Ok(())
    }

    fn update(&mut self, ui: &mut egui::Ui) -> Result<()> {
        while self.request != Pending::None {
            match self.worker.replies.try_recv() {
                Ok(frame) => self.accept(ui.ctx(), frame?)?,
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    break;
                }
                Err(TryRecvError::Disconnected) => bail!("The emulator worker stopped."),
            }
        }
        if self.source.guide.is_some() {
            return self.playback(ui);
        }
        if self.tools.open {
            self.tools.audio.set_paused(true);
            let _ = panel::draw(self, ui);
            if let Some(action) = self.draw_tools(ui) {
                let output = if action == tools::Action::SaveReplay {
                    self.source.capture.clone()
                } else if action == tools::Action::CopyProfile {
                    Some(self.tools.copy_path()?)
                } else {
                    None
                };
                self.worker
                    .commands
                    .as_ref()
                    .context("worker closed")?
                    .try_send((Request::Tool(action), output))
                    .context("sending a tool action")?;
                self.request = Pending::Action;
                ui.ctx().request_repaint();
            }
            return Ok(());
        }
        if self.screen.is_some() || self.error.is_some() {
            self.controls.keyboard(ui, &mut self.pending);
        }
        if let Some(action) = panel::draw(self, ui) {
            if self.request.idle() || (self.working() && matches!(action, Command::Turn(_))) {
                if self.pending.len() < 32 {
                    self.pending.push_back(panel::Input::Shortcut(action));
                }
            } else {
                self.dispatch(ui.ctx(), action)?;
            }
        }
        while self.request == Pending::None && !self.setup {
            let Some(input) = self.pending.pop_front() else {
                break;
            };
            if let Some(action) = input.resolve(self.screen.as_ref().map(|s| s.state)) {
                self.dispatch(ui.ctx(), action)?;
            }
        }
        let paused = self.pace.paused || self.setup || self.tools.open || self.controls.editing();
        self.tools
            .audio
            .set_paused(paused || self.pace.speed() != 1);
        let live = self.pace.speed() == 1 && self.tools.live_audio();
        if !paused
            && self.pending.is_empty()
            && self.screen.is_some()
            && let Some(next) = self.request.advance(live)
            && let Some(ticks) = self.pace.due(ui.ctx(), live)
        {
            self.worker
                .commands
                .as_ref()
                .context("worker closed")?
                .try_send((Request::Panel(Command::Advance(ticks)), None))
                .context("advancing the radio")?;
            self.request = next;
            ui.ctx().request_repaint();
        }
        Ok(())
    }

    /// Submit at most one command before the guest publishes the next LCD.
    /// After a fatal guest error, Retry reopens the profile or a fresh session.
    fn dispatch(&mut self, ctx: &Context, action: Command) -> Result<()> {
        if self.request != Pending::None {
            return Ok(());
        }
        let output = match action {
            Command::Assign | Command::Save | Command::Backup => self.source.capture.clone(),

            _ => None,
        };
        match action {
            Command::Tools => {
                self.pending.clear();
                self.tools.show();
                ctx.request_repaint();
                return Ok(());
            }
            Command::Setup => {
                self.setup = true;
                self.pending.clear();
                return Ok(());
            }
            Command::Pause => {
                self.pace.toggle();
                ctx.request_repaint();
                return Ok(());
            }
            Command::Restart if self.error.is_some() => {
                self.worker = Worker::start(self.source.clone(), ctx.clone())?;
                self.error = None;
            }
            _ if self.screen.is_none() => return Ok(()),
            Command::Cancel if self.screen.as_ref().is_none_or(|s| s.state != View::Editor) => {
                return Ok(());
            }
            Command::Press(key) if !self.screen.as_ref().is_some_and(|s| s.allows(key)) => {
                return Ok(());
            }
            Command::ToggleFm | Command::Remount | Command::Power | Command::Backup
                if self.screen.as_ref().is_none_or(|s| s.state != View::Home) =>
            {
                return Ok(());
            }
            Command::ToggleFm | Command::Remount | Command::Backup
                if self.keys.locked || self.keys.scanning() =>
            {
                return Ok(());
            }
            Command::Backup
                if self.source.capture.is_none() || self.source.dsp == DspMode::Timeout =>
            {
                return Ok(());
            }
            Command::Assign | Command::Save if self.capture_action() != Some(action) => {
                return Ok(());
            }
            _ => self
                .worker
                .commands
                .as_ref()
                .context("worker closed")?
                .try_send((Request::Panel(action), output))
                .context("sending a radio key")?,
        }
        self.request = Pending::Action;
        ctx.request_repaint();
        Ok(())
    }

    const fn working(&self) -> bool {
        matches!(self.request, Pending::Action)
    }

    fn capture_action(&self) -> Option<Command> {
        let _directory = self.source.capture.as_ref()?;
        let screen = self.screen.as_ref()?;
        if self.keys.locked {
            return None;
        }
        if self.keys.assigned && screen.state != View::Panel {
            Some(Command::Save)
        } else if !self.keys.assigned && !self.keys.scanning() && screen.state == View::Home {
            Some(Command::Assign)
        } else {
            None
        }
    }
}

impl App {
    fn draw(&mut self, ui: &mut egui::Ui) {
        if let Err(error) = self.update(ui) {
            self.tools.audio.close();
            self.tools.open = false;
            self.error = Some(format!("{error:#}"));
            self.request = Pending::None;
            self.pending.clear();
            if self.source.guide.is_none() {
                self.screen = None;
                self.texture = None;
            } else {
                self.player.stop();
            }
            self.comparison = None;
            ui.ctx().request_repaint();
        }
    }
}

fn check_input(app: &mut App, ctx: &Context, key: Option<egui::Key>) -> Result<Frame> {
    if let Some(key) = key {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                panel::DEFAULT_SIZE,
            )),
            ..Default::default()
        };
        for pressed in [true, false] {
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut result = Ok(());
        ctx.run_ui(input, |ui| {
            app.controls.keyboard(ui, &mut app.pending);
            let _ = panel::draw(app, ui);
            if let Some(action) = app
                .pending
                .pop_front()
                .and_then(|e| e.resolve(app.screen.as_ref().map(|s| s.state)))
            {
                result = app.dispatch(ctx, action);
            }
        })
        .drop_without_applying_deltas();
        result?;
    }
    ensure!(
        app.request != Pending::None,
        "no response to {key:?} {:?}",
        app.error
    );
    app.worker.replies.recv_timeout(Duration::from_secs(90))?
}

/// Exercise both halves of the encoder cycle, six-digit entry and F + MR.
/// Only the temporary guest used by --check receives this memory write.
fn check_tuning(app: &mut App, ctx: &Context) -> Result<()> {
    use egui::Key as K;
    let home = app.screen.as_ref().context("missing Home")?.rgb.clone();
    for (key, view) in [
        (K::PageUp, View::Home),
        (K::PageDown, View::Home),
        (K::A, View::Home),
        (K::A, View::Home),
        (K::Enter, View::Panel),
        (K::Num1, View::Panel),
        (K::Num4, View::Panel),
        (K::Num5, View::Panel),
        (K::Num5, View::Panel),
        (K::Num0, View::Panel),
        (K::Num0, View::Home),
        (K::X, View::Panel),
        (K::Num2, View::Panel),
        (K::Num0, View::Panel),
        (K::Num1, View::Panel),
        (K::Num2, View::Panel),
        (K::Enter, View::Panel),
        (K::ArrowLeft, View::Home),
        (K::Num2, View::Home),
    ] {
        let frame = check_input(app, ctx, Some(key))?;
        ensure!(
            frame.screen.state == view,
            "unexpected tuning view after {key:?}"
        );
        if key == K::PageUp {
            ensure!(frame.screen.rgb != home, "dial did not change LCD");
        } else if key == K::PageDown {
            ensure!(
                frame.screen.rgb == home,
                "reverse detent did not restore LCD"
            );
        }
        app.accept(ctx, frame)?;
    }
    println!("GUI dial, band switch, frequency entry and memory keys passed.");
    Ok(())
}

/// Exercise the same worker, texture uploads, input routing and layout without a window.
fn check(source: Source) -> Result<()> {
    use egui::Key as K;
    let ctx = Context::default();
    let mut app = App::new(source, &ctx)?;
    app.controls = panel::Controls::default();
    if app.source.guide.is_some() {
        return app.check_playback(&ctx);
    }
    let mut original = None;
    let mut fm = false;
    for (key, view) in [
        (None, View::Home),
        (Some(K::M), View::Grid),
        (Some(K::Enter), View::Group),
        (Some(K::Enter), View::Item),
        (Some(K::Enter), View::Editor),
        (Some(K::ArrowUp), View::Editor),
        (Some(K::Escape), View::Item),
        (Some(K::Escape), View::Group),
        (Some(K::Escape), View::Grid),
        (Some(K::Escape), View::Home),
        (Some(K::F5), View::Home),
        (Some(K::M), View::Grid),
        (Some(K::Num1), View::Group),
        (Some(K::Num0), View::Item),
        (Some(K::Num1), View::Editor),
        (Some(K::ArrowDown), View::Editor),
        (Some(K::Enter), View::Item),
        (Some(K::M), View::Home),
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
        let frame = check_input(&mut app, &ctx, key)?;
        ensure!(frame.screen.state == view, "unexpected view after {key:?}");
        if key == Some(K::F) {
            fm = !fm;
        }
        ensure!(frame.keys.fm_mode == fm, "FM mode changed unexpectedly");
        if view == View::Item {
            let code = if fm {
                "710"
            } else if key == Some(K::Enter)
                && app.screen.as_ref().is_some_and(|s| s.state == View::Editor)
            {
                "101"
            } else {
                "100"
            };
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
    println!("GUI navigation, editing, display, restart, FM mode and card remount passed.");
    if app.source.dsp != DspMode::Timeout {
        check_tuning(&mut app, &ctx)?;
    }
    if app.source.record {
        recording::save_check(&mut app, &ctx)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "{USAGE}
With no arguments, choose firmware and profiles in the setup window.
--demo runs a guide (first-steps, aprs, aprs-stations, aprs-messages, dstar, hardware, route, band-scan, checks).
--replay opens a local action file. Add --check to play it without a window.
--record keeps a temporary session in memory. Save via Tools → Execution.
--paused starts with automatic timer ticks paused. Keys still work.
--boot-input selects a modeled GPIO setting from 0 to 15. The default is 0.
--boot starts at the supplied Boot Program. The default starts at application reset.
The default --firmware-dsp runs the loaded DSP alongside the ARM.
Use Tools → Audio to attach station audio and enable speaker output.
--reply supplies simulated DSP responses. Lessons with simulated reports use it by default.
--timeout lets the firmware DSP startup timer expire.
--profile saves settings and the virtual card between launches. Omit it with --check.
--patched loads a local directory of edited sections over the stock base.
--catalog previews orange-on-black or pf-screen-capture in memory.
--project opens a local V1.03 TOML display project.
--compare links a paused stock radio to the edited radio. Both are temporary.
--capture-dir sets an existing directory for BMP screenshots and .D75 backups.
--check runs without a window. With --capture-dir, it requires an empty temporary
directory and writes one BMP plus a replay if --record was selected."
        );
        return Ok(());
    }
    let source = if args.is_empty() {
        None
    } else {
        let (source, headless) = parse(args.into_iter())?;
        if headless {
            return check(source);
        }
        Some(source)
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(panel::DEFAULT_SIZE)
            .with_min_inner_size(panel::MIN_SIZE),
        ..Default::default()
    };
    eframe::run_native(
        "TH-D75 Firmware Emulator",
        options,
        Box::new(move |cc| Ok(Box::new(desktop::Desktop::new(source, &cc.egui_ctx)?))),
    )
    .map_err(|e| anyhow!("Cannot open the native window. {e}"))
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
    fn live_audio_can_queue_only_one_more_period() -> Result<(), Box<dyn std::error::Error>> {
        check(
            Pending::None.advance(false) == Some(Pending::Idle),
            "idle transition",
        )?;
        check(
            Pending::None.advance(true) == Some(Pending::Audio),
            "audio transition",
        )?;
        check(
            Pending::Audio.advance(true) == Some(Pending::AudioPair),
            "audio pair transition",
        )?;
        check(
            Pending::Audio.advance(false).is_none(),
            "audio transition without request",
        )?;
        for state in [Pending::Action, Pending::Idle, Pending::AudioPair] {
            check(state.advance(false).is_none(), "unexpected false advance")?;
            check(state.advance(true).is_none(), "unexpected true advance")?;
        }
        let remaining = Pending::AudioPair.accepted();
        check(remaining == Pending::Audio, "wrong remaining state")?;
        check(remaining.accepted() == Pending::None, "wrong final state")?;
        Ok(())
    }

    #[test]
    fn check_does_not_touch_a_saved_profile() -> Result<(), Box<dyn std::error::Error>> {
        for args in [
            &["stock", "--check", "--profile", "work"][..],
            &["stock", "--patched", "--check"],
            &["stock", "--profile", ""],
            &["stock", "--compare"],
            &["stock", "--catalog", "bad"],
            &["stock", "--project", "a.toml", "--patched", "edits"],
            &[
                "stock",
                "--project",
                "a.toml",
                "--catalog",
                "orange-on-black",
            ],
            &["stock", "--catalog", "orange-on-black", "--patched", "dir"],
            &[
                "stock",
                "--catalog",
                "orange-on-black",
                "--compare",
                "--profile",
                "saved",
            ],
            &[
                "stock",
                "--compare",
                "--patched",
                "edits",
                "--capture-dir",
                ".",
            ],
            &["stock", "--reply", "--timeout"],
            &["stock", "--reply", "--firmware-dsp"],
            &["stock", "--firmware-dsp", "--timeout"],
            &["stock", "--firmware-dsp", "--firmware-dsp"],
            &["stock", "--patched", "a", "--patched", "b"],
        ] {
            assert!(parse(args.iter().map(OsString::from)).is_err(), "{args:?}");
        }
        let (source, check) = parse(
            ["stock", "--profile", "work", "--patched", "edited"]
                .into_iter()
                .map(OsString::from),
        )?;
        assert!(!check, "unexpected --check");
        assert_eq!(source.dsp, DspMode::Firmware);
        assert!(!source.paused, "ordinary radio should run automatically");
        assert_eq!(source.profile, Some("work".into()));
        assert_eq!(source.patched, Some("edited".into()));
        Ok(())
    }

    #[test]
    fn firmware_dsp_supports_pause_and_comparison() -> Result<(), Box<dyn std::error::Error>> {
        for args in [
            &["stock", "--firmware-dsp", "--paused", "--profile", "demo"][..],
            &["stock", "--firmware-dsp", "--compare", "--patched", "edits"],
        ] {
            let (source, check) = parse(args.iter().map(OsString::from))?;
            assert!(!check, "unexpected --check");
            assert_eq!(source.dsp, DspMode::Firmware);
            assert!(source.paused, "automatic ticks for {args:?}");
            assert_eq!(source.compare, args.contains(&"--compare"));
        }
        Ok(())
    }
}
