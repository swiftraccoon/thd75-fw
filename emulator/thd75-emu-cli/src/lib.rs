// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

#![doc = include_str!("../README.md")]

//! Headless TH-D75 emulator and local subprocess interface.
//!
//! Scripted runs print one digest per display. With `--pipe`, stdout carries
//! only framed RGB8 pixels. Both modes stop on the first rejected action.

mod backups;
mod channels;
mod compare;
mod dsp;
mod expect;
mod files;
mod gallery;
mod home;
mod lab;
mod receivers;
mod recorded;
mod replay;
mod session;
mod survey;
pub use replay::{Replay, Step};

use session::Session;

use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, BufRead, Read, Write},
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, bail, ensure};
use thd75_emu::{
    BackupSelection, CatalogPatch, DspMode, HEIGHT, Key, MicKey, PanelKey, Project, PttState,
    Radio, Screen, View, WIDTH,
};

const USAGE: &str =
    "Usage: thd75-emu-cli <sections-dir|updater.exe> [--boot <file>] [--reply | --firmware-dsp | --timeout] [options] [actions...]
       thd75-emu-cli --compare-surveys <previous> <current> --diff-dir <new>
Navigation: menu up down left right enter back select:101 save cancel
Text: select:903 enter text:Hello save menu
Checks: expect:view:Home expect:menu:101 expect:hz:145500000 expect:channel:012:145500000
        expect:name:012:Local expect:fm:on expect:level:A:128 expect:tone:A:on
        expect:lcd:SHA256 expect:settings:SHA256 expect:sd:SHA256
Front PF1 preview: --compare-catalog pf-screen-capture prepare-pf1 pf1
Panel: 0..9 star hash ab mode f moni vfo mr call pf1 pf2 tap:KEY hold:KEY[:TICKS] turn:STEPS chord:KEY:KEY:TICKS
Tuning: tune:145500 (kHz) ab store:012 recall:012   Store replaces the selected memory.
Memory: rename:012:Local clear:012 store:pri   Store replaces the priority channel.
Receive: signal:144075:128 (kHz, 0..255) signal-hz:144012500:128 clear-signals scan stop-scan
Development: inspect snapshot rewind refresh-edits (temporary radio)
  --replay <file>    Insert one action per line, in order
  --boot-input <n>   Select startup GPIO input 0..15 (default 0)
  --sd-list <dir>   List a virtual SD directory after actions
  --sd-get <file> <new-host-path>  Export from the virtual card
  --sd-put <host-path> <file>  Import onto a --profile card
  --menus            List the guest menu catalog after the last action
Session: frame wait:TICKS reload power-cycle remount fm-on fm-off
Peripheral inputs: dsp-status[:BYTE] samples:A:B uart0:HEX uart1:HEX ptt:down ptt:up
  --clock           Advance the guest RTC with timer ticks
  --catalog <name>  Preview orange-on-black or pf-screen-capture in memory
  --compare-catalog <name>   Compare a preview against stock, exit 2 on differences
  --compare <dir>   Compare stock and edited sections, exit 2 on differences
  --diff-dir <new>  Save a local HTML report and highlight changed pixels
  --reference-bmp <file>  Compare the final LCD with a V1.03 capture
  --match-home      Try clock, battery and signal inputs against --reference-bmp
  --receivers <file>  Run a shared simulation on 2–8 temporary radios
  --survey <new>    Exercise every menu, all startup inputs and saved settings
  --baseline <dir>  Compare a survey with a previous survey, exit 2 on changes
  --project <file>  Run a local TOML project
  --compare-project <file>   Compare a project against stock
  --inspect-config <file>    List virtual backup contents without booting
  --diff-config <base> <other>   Compare virtual backups without booting
  --merge-config <base> <donor> --take 012,020-025,message,links --export-config <new>
                     Verify in a disposable guest. Add --replace-channels to allow occupied slots.
  --check-config <file>   Validate a backup on a disposable radio and compare re-export
  --check-config-all <file>   Check inputs 0–15 and both startup paths with --boot
  --import-config <file>  Restore .D75 before actions, replacing virtual settings
  --export-config <new>   Save .D75 after actions via the guest SD menu
  --patched <dir>   Test local replacement sections against a verified stock base
  --profile <dir>   Keep guest settings and SD contents between launches
  --copy-profile <new>  Copy committed settings and SD contents after actions
  --stats           Print final peripheral counters and DSP startup status to stderr
  --png <new-file>  Write the final display as a PNG
  --bmp <new-file>  Assign virtual Mic PF1 before actions and capture the final LCD via the guest
  --pipe            Serve one interactive session over standard input and output
Back closes a list or the grid, and cancels an editor. Use tap:enter for raw ENT at Home.
Hold defaults to 120 guest ticks. Turn uses signed detents.
Omit actions and output files with --pipe. An invalid action ends the session.
Without --boot the emulator starts at application reset.
The default --firmware-dsp runs the loaded DSP alongside the ARM. Use signal to model a carrier.
Use --reply for modeled reports, tone detection and --monitor-* or --timeout for a startup timeout.
The survey and batch backup tools use modeled replies.";

#[derive(Clone, PartialEq, Eq, Debug)]
enum Action {
    Recorded(recorded::Input),
    Expect(expect::Check),
    Chord(PanelKey, PanelKey, u16),
    Text(String),
    PreparePf1,
    Channels(channels::Action),
    Lab(lab::Action),
    Dsp(dsp::Action),
    Press(Key),
    Back,
    Select([u8; 3]),
    Save,
    Cancel,
    Tap(PanelKey),
    Hold(PanelKey, u16),
    Turn(i16),
    Wait(u16),
    DspStatus(u8),
    Samples(u8, u8),
    Signal(u32, u8),
    ClearSignals,
    Scan,
    StopScan,
    Snapshot,
    Rewind,
    Refresh,
    Inspect,
    Uart(u8, Vec<u8>),
    PowerCycle,
    Ptt(PttState),
    Tune(u32),
    Store(u16),
    StorePriority,
    Recall(u16),
    Rename(u16, String),
    Message(String),
    Clear(u16),
    Reload,
    Remount,
    Fm(bool),
    Frame,
}

fn channel(text: &str) -> Result<u16> {
    ensure!(
        (1..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()),
        "expected channel 000–999"
    );
    Ok(text.parse()?)
}

fn draft_text(text: &str) -> Result<String> {
    ensure!(
        text.len() <= 59 && text.bytes().all(|b| b.is_ascii_graphic() || b == b' '),
        "expected at most 59 printable ASCII characters"
    );
    Ok(text.to_owned())
}

fn keypad_text(text: &str) -> Result<String> {
    ensure!(
        text.len() <= 16 && text.bytes().all(|b| b.is_ascii_graphic() || b == b' '),
        "expected at most 16 printable ASCII characters"
    );
    Ok(text.to_owned())
}

fn uart_bytes(value: &str) -> Result<Vec<u8>> {
    ensure!(
        (2..=512).contains(&value.len())
            && value.len().is_multiple_of(2)
            && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected 1 to 256 UART bytes as hexadecimal pairs"
    );
    value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect()
}

impl Action {
    fn validate_dsp(&self, mode: DspMode) -> Result<()> {
        if matches!(self, Self::Ptt(_)) {
            ensure!(mode == DspMode::Firmware, "ptt requires --firmware-dsp");
        }
        if mode == DspMode::Reply {
            return Ok(());
        }
        let name = match self {
            Self::DspStatus(_) => "dsp-status",
            Self::Lab(lab::Action::Aprs(_)) => "aprs",
            Self::Lab(lab::Action::Dstar(_)) => "dstar",
            Self::Lab(lab::Action::Station(_, station)) if station.tone != thd75_emu::Tone::Off => {
                "station with a tone"
            }
            Self::Dsp(dsp::Action::Receive(_, _, input)) => match input {
                dsp::Input::Ctcss(_) => "tone-hz",
                dsp::Input::Dcs(_) => "dcs",
                dsp::Input::Wave(_) => "audio",
            },
            _ => return Ok(()),
        };
        bail!("{name} requires --reply for simulated DSP input")
    }

    fn chord(value: &str) -> Result<Self> {
        let (first, rest) = value
            .split_once(':')
            .context("expected two keys and duration")?;
        let (second, ticks) = rest.split_once(':').context("expected duration")?;
        let (first, second, ticks) = (first.parse()?, second.parse()?, ticks.parse()?);
        ensure!(first != second, "expected two distinct keys");
        Ok(Self::Chord(first, second, ticks))
    }

    // Only explicit arguments can request access to host audio files.
    fn local(name: &str) -> Result<Self> {
        let action = Self::parse(name)?;
        ensure!(
            !matches!(&action, Self::Dsp(a) if a.reads_host()),
            "audio files require a direct CLI argument"
        );
        Ok(action)
    }

    fn parse(name: &str) -> Result<Self> {
        if let Some(item) = recorded::Input::parse(name)? {
            return Ok(Self::Recorded(item));
        }
        if let Some(item) = channels::Action::parse(name) {
            return item.map(Self::Channels);
        }
        if let Some(item) = dsp::Action::parse(name) {
            return item.map(Self::Dsp);
        }
        if let Some(item) = lab::Action::parse(name) {
            return item.map(Self::Lab);
        }
        Self::panel_action(name)
    }

    fn panel_action(name: &str) -> Result<Self> {
        if let Some((op, value)) = name.split_once(':') {
            return Ok(match op {
                "expect" => Self::Expect(expect::Check::parse(value)?),
                "text" => Self::Text(draft_text(value)?),
                "chord" => Self::chord(value)?,
                "select" => {
                    let code: [u8; 3] = value
                        .as_bytes()
                        .try_into()
                        .context("expected a three-character menu code")?;
                    ensure!(
                        matches!(code, [b'1'..=b'9', b'0'..=b'9', b'0'..=b'9' | b'A']),
                        "invalid menu code"
                    );
                    Self::Select(code)
                }
                "dsp-status" => Self::DspStatus(value.parse()?),
                "signal" | "signal-hz" => {
                    let (freq, level) =
                        value.split_once(':').context("expected signal:KHZ:LEVEL")?;
                    let hz = freq
                        .parse::<u32>()?
                        .checked_mul(if op == "signal" { 1000 } else { 1 })
                        .context("frequency out of range")?;
                    ensure!(hz > 0, "expected a nonzero signal frequency");
                    Self::Signal(hz, level.parse()?)
                }
                "samples" => {
                    let (a, b) = value.split_once(':').context("expected samples:A:B")?;
                    Self::Samples(a.parse()?, b.parse()?)
                }
                "uart0" | "uart1" => Self::Uart(u8::from(op == "uart1"), uart_bytes(value)?),
                "ptt" => Self::Ptt(match value {
                    "down" => PttState::Down,
                    "up" => PttState::Up,
                    _ => bail!("expected ptt:down or ptt:up"),
                }),
                "tap" => Self::Tap(value.parse()?),
                "hold" => {
                    let (key, ticks) = value.split_once(':').unwrap_or((value, "120"));
                    Self::Hold(
                        key.parse()?,
                        ticks.parse().context("invalid hold duration")?,
                    )
                }
                "tune" => {
                    let khz = value.parse().context("expected frequency in kHz")?;
                    ensure!((1..=999_999).contains(&khz), "expected 1–999999 kHz");
                    Self::Tune(khz)
                }
                "store" if value == "pri" => Self::StorePriority,
                "store" => Self::Store(channel(value)?),
                "recall" => Self::Recall(channel(value)?),
                "clear" => Self::Clear(channel(value)?),
                "message" => Self::Message(keypad_text(value)?),
                "rename" => {
                    let (number, label) =
                        value.split_once(':').context("expected rename:012:Name")?;
                    Self::Rename(channel(number)?, keypad_text(label)?)
                }
                "turn" => Self::Turn(value.parse().context("invalid detent count")?),
                "wait" => Self::Wait(value.parse().context("invalid tick count")?),
                _ => bail!("unknown action {name:?}"),
            });
        }
        Ok(match name {
            "prepare-pf1" => Self::PreparePf1,
            "menu" => Self::Press(Key::Menu),
            "up" => Self::Press(Key::Up),
            "down" => Self::Press(Key::Down),
            "left" => Self::Press(Key::Left),
            "right" => Self::Press(Key::Right),
            "enter" => Self::Press(Key::Enter),
            "back" => Self::Back,
            "save" => Self::Save,
            "cancel" => Self::Cancel,
            "reload" => Self::Reload,
            "remount" => Self::Remount,
            "fm-on" => Self::Fm(true),
            "fm-off" => Self::Fm(false),
            "frame" => Self::Frame,
            "clear-signals" => Self::ClearSignals,
            "scan" => Self::Scan,
            "stop-scan" => Self::StopScan,
            "snapshot" => Self::Snapshot,
            "rewind" => Self::Rewind,
            "refresh-edits" => Self::Refresh,
            "inspect" => Self::Inspect,
            "dsp-status" => Self::DspStatus(0),
            "power-cycle" => Self::PowerCycle,
            _ => Self::Tap(
                name.parse()
                    .with_context(|| format!("unknown action or duplicate option {name:?}"))?,
            ),
        })
    }

    fn apply(self, radio: &mut Radio, session: &mut Session<'_>) -> Result<()> {
        // Pipe commands and GUI replays bypass scripted option validation.
        self.validate_dsp(radio.dsp_mode())?;
        match self {
            Self::Expect(check) => {
                return check
                    .verify(radio)
                    .with_context(|| format!("assertion failed for {check:?}"));
            }
            Self::Recorded(action) => action.apply(radio),
            Self::Chord(first, second, ticks) => radio.chord(first, second, ticks),
            Self::Text(text) => radio.set_text_draft(&text),
            Self::PreparePf1 => session.prepare_pf1(radio),
            Self::Channels(item) => item.apply(radio),
            Self::Dsp(item) => item.apply(radio),
            Self::Lab(item) => item.apply(radio),
            Self::Frame => Ok(()),
            Self::Reload => radio.reload(),
            Self::Remount => radio.remount(),
            Self::Fm(value) => radio.set_fm_mode(value),
            Self::Press(key) => radio.press(key),
            Self::Select(code) => radio.select_menu(std::str::from_utf8(&code)?),
            Self::Message(text) => radio.set_message_draft(&text),
            Self::Save => radio.save_edit(),
            Self::Cancel => radio.cancel_edit(),
            Self::Tap(key) => radio.tap(key),
            Self::Hold(key, ticks) => radio.hold(key, ticks),
            Self::Turn(steps) => radio.turn(steps),
            Self::Wait(ticks) => radio.advance(ticks),
            Self::DspStatus(value) => radio.dsp_status_value(value),
            Self::Samples(a, b) => radio.receiver_samples(a, b),
            Self::Signal(hz, level) => radio.set_signal(hz, level),
            Self::ClearSignals => radio.clear_signals(),
            Self::Scan => radio.start_scan(),
            Self::StopScan => radio.stop_scan(),
            Self::Snapshot => session.snapshot(radio),
            Self::Rewind => session.rewind(radio),
            Self::Refresh => session.refresh(radio),
            Self::Inspect => session::inspect(radio),
            Self::Uart(port, bytes) => radio.uart_receive(port, &bytes),
            Self::PowerCycle => radio.power_cycle(),
            Self::Ptt(state) => radio.set_ptt(state),
            Self::Tune(khz) => radio.tune(khz),
            Self::StorePriority => radio.store_priority(),
            Self::Store(channel) => radio.store_memory(channel),
            Self::Recall(channel) => radio.recall_memory(channel),
            Self::Rename(channel, name) => radio.rename_memory(channel, &name),
            Self::Clear(channel) => radio.clear_memory(channel),
            Self::Back => match radio.screen()?.state {
                View::Editor => radio.cancel_edit(),
                state => radio.press(back_key(state)?),
            },
        }?;
        radio.save_profile()
    }
}

/// Back closes the grid. Left on the grid selects another icon.
fn back_key(view: View) -> Result<Key> {
    match view {
        View::Home => bail!("back is unavailable at Home"),
        View::Grid => Ok(Key::Menu),
        View::Group | View::Item | View::Panel => Ok(Key::Left),
        View::Editor => bail!("cancel the current editor"),
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Output {
    #[default]
    Frames,
    Menus,
    Pipe,
}

enum Candidate {
    Project(Project),
    Directory(PathBuf),
    Catalog(CatalogPatch),
}

#[derive(Default)]
struct Options {
    project: Option<Project>,
    backups: Option<backups::Task>,
    selection: BackupSelection,
    catalog: Option<CatalogPatch>,
    sd: Option<files::Transfer>,
    boot: Option<PathBuf>,
    boot_input: Option<u8>,
    output: Output,
    profile: Option<PathBuf>,
    copy_profile: Option<PathBuf>,
    patched: Option<PathBuf>,
    stats: bool,
    clock: bool,
    compare: Option<Candidate>,
    diff_dir: Option<PathBuf>,
    survey: Option<PathBuf>,
    receivers: Option<PathBuf>,
    baseline: Option<PathBuf>,
    reference: Option<PathBuf>,
    match_home: bool,
    check_config: Option<PathBuf>,
    import: Option<PathBuf>,
    export: Option<PathBuf>,
    png: Option<PathBuf>,
    bmp: Option<PathBuf>,
    dsp: DspMode,
    actions: Vec<Action>,
}

fn card_path(p: &Path) -> Result<String> {
    let name = p.to_str().context("invalid virtual card path")?;
    ensure!(
        name.starts_with('/'),
        "use an absolute path on the virtual card"
    );
    Ok(name.to_owned())
}

fn boot_input(path: &Path) -> Result<u8> {
    let value = path
        .to_str()
        .context("expected boot input")?
        .parse::<u8>()?;
    ensure!(value <= 15, "expected boot input 0..15");
    Ok(value)
}

fn path_argument(args: &mut impl Iterator<Item = OsString>, name: &str) -> Result<PathBuf> {
    args.next()
        .filter(|p| !p.is_empty() && !p.to_string_lossy().starts_with('-'))
        .map(PathBuf::from)
        .with_context(|| format!("missing path after {name}"))
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut options = Options::default();
    let mut dsp = None;
    while let Some(arg) = args.next() {
        let name = arg.to_str().context("expected a key or option")?;
        let mut path = || path_argument(&mut args, name);
        match name {
            "--receivers" if options.receivers.is_none() => options.receivers = Some(path()?),
            "--survey" if options.survey.is_none() => options.survey = Some(path()?),
            "--baseline" if options.baseline.is_none() => options.baseline = Some(path()?),
            "--reference-bmp" if options.reference.is_none() => options.reference = Some(path()?),
            "--match-home" if !options.match_home => options.match_home = true,
            "--project" if options.project.is_none() => {
                options.project = Some(Project::read(&path()?)?);
            }
            "--compare-project" if options.compare.is_none() => {
                options.compare = Some(Candidate::Project(Project::read(&path()?)?));
            }
            "--check-config-all" if options.backups.is_none() => {
                options.backups = Some(backups::Task::CheckAll(path()?));
            }
            "--inspect-config" if options.backups.is_none() => {
                options.backups = Some(backups::Task::Inspect(path()?));
            }
            "--diff-config" if options.backups.is_none() => {
                options.backups = Some(backups::Task::Diff(path()?, path()?));
            }
            "--merge-config" if options.backups.is_none() => {
                options.backups = Some(backups::Task::Merge(path()?, path()?));
            }
            "--take" => backups::take(
                &mut options.selection,
                path()?.to_str().context("expected a backup selection")?,
            )?,
            "--replace-channels" if !options.selection.replace => options.selection.replace = true,
            "--sd-list" if options.sd.is_none() => {
                options.sd = Some(files::Transfer::List(card_path(&path()?)?));
            }
            "--sd-get" if options.sd.is_none() => {
                options.sd = Some(files::Transfer::Get(card_path(&path()?)?, path()?));
            }
            "--sd-put" if options.sd.is_none() => {
                options.sd = Some(files::Transfer::Put(path()?, card_path(&path()?)?));
            }
            "--boot" if options.boot.is_none() => options.boot = Some(path()?),
            "--boot-input" if options.boot_input.is_none() => {
                options.boot_input = Some(boot_input(&path()?)?);
            }
            "--menus" if options.output == Output::Frames => options.output = Output::Menus,
            "--replay" => session::read_script(&path()?, &mut options.actions)?,
            "--dsp-wav" | "--dsp-wav-normalized" => options
                .actions
                .push(Action::Dsp(dsp::Action::wave(name, &path()?, path()?)?)),
            "--monitor-wav" | "--monitor-dv" | "--monitor-archive" | "--dsp-audio" => {
                options
                    .actions
                    .push(Action::Dsp(dsp::Action::monitor(name, path)?));
            }
            "--profile" if options.profile.is_none() => options.profile = Some(path()?),
            "--copy-profile" if options.copy_profile.is_none() => {
                options.copy_profile = Some(path()?);
            }
            "--patched" if options.patched.is_none() => options.patched = Some(path()?),
            "--clock" if !options.clock => options.clock = true,
            "--compare" if options.compare.is_none() => {
                options.compare = Some(Candidate::Directory(path()?));
            }
            "--catalog" if options.catalog.is_none() => {
                options.catalog = Some(path()?.to_str().context("expected patch name")?.parse()?);
            }
            "--compare-catalog" if options.compare.is_none() => {
                options.compare = Some(Candidate::Catalog(
                    path()?.to_str().context("expected patch name")?.parse()?,
                ));
            }
            "--diff-dir" if options.diff_dir.is_none() => options.diff_dir = Some(path()?),
            "--check-config" if options.check_config.is_none() => {
                options.check_config = Some(path()?);
            }
            "--import-config" if options.import.is_none() => options.import = Some(path()?),
            "--export-config" if options.export.is_none() => options.export = Some(path()?),
            "--stats" if !options.stats => options.stats = true,
            "--png" if options.png.is_none() => options.png = Some(path()?),
            "--bmp" if options.bmp.is_none() => options.bmp = Some(path()?),
            "--reply" if dsp.is_none() => dsp = Some(DspMode::Reply),
            "--firmware-dsp" if dsp.is_none() => dsp = Some(DspMode::Firmware),
            "--timeout" if dsp.is_none() => dsp = Some(DspMode::Timeout),
            "--pipe" if options.output == Output::Frames => options.output = Output::Pipe,
            _ => options.actions.push(Action::parse(name)?),
        }
    }
    // These separate tools have fixed fixtures. Select their peer before
    // validation. Never retry a failed firmware session in another mode.
    if options.survey.is_some() || options.backups.is_some() {
        options.dsp = dsp.unwrap_or(DspMode::Reply);
    } else {
        options.dsp = dsp.unwrap_or_default();
    }
    validate(&options)?;
    Ok(options)
}

impl Options {
    fn require_pf_preview(&self) -> Result<()> {
        ensure!(
            !matches!(&self.compare, Some(Candidate::Project(p)) if p.keys.contains_key("940")),
            "leave project PF1 at Factory before using prepare-pf1"
        );
        ensure!(
            (matches!(
                self.compare,
                Some(Candidate::Catalog(CatalogPatch::ScreenCapture))
            ) || matches!(&self.compare,Some(Candidate::Project(p)) if p.contains(CatalogPatch::ScreenCapture)))
                && self.dsp != DspMode::Timeout,
            "prepare-pf1 requires a PF capture comparison with DSP service"
        );
        Ok(())
    }
}

/// Normalize a path for collision checks without creating or modifying it.
pub(crate) fn normalized_path(path: &Path) -> Result<PathBuf> {
    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    let absolute =
        std::path::absolute(path).with_context(|| format!("resolve path {}", path.display()))?;
    let mut resolved = PathBuf::new();
    let mut components = absolute.components();
    let mut remaining = Vec::new();
    while let Some(component) = components.next() {
        let mut candidate = resolved.clone();
        candidate.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            resolved = candidate;
        } else if let Ok(canonical) = candidate.canonicalize() {
            resolved = canonical;
        } else {
            remaining.push(component);
            remaining.extend(components);
            break;
        }
    }
    let mut normalized = resolved;
    for component in remaining {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && normalized.as_os_str().is_empty() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

/// Whether two paths name the same location after normalization.
pub(crate) fn same_path(first: &Path, second: &Path) -> Result<bool> {
    Ok(normalized_path(first)? == normalized_path(second)?)
}

/// Whether an optional path names the same location as a required path.
pub(crate) fn same_optional(first: Option<&Path>, second: &Path) -> Result<bool> {
    first.map_or(Ok(false), |first| same_path(first, second))
}

fn validate_sd(options: &Options) -> Result<()> {
    if let Some(sd) = &options.sd {
        if let Some(host) = sd.host_output() {
            ensure!(
                !same_optional(options.profile.as_deref(), host)?,
                "output conflicts with profile directory"
            );
        }
        ensure!(
            !matches!(options.sd, Some(files::Transfer::Put(..))) || options.profile.is_some(),
            "--sd-put requires --profile to retain the imported file"
        );
        ensure!(
            options.output == Output::Frames
                && options.compare.is_none()
                && options.png.is_none()
                && options.bmp.is_none()
                && options.check_config.is_none()
                && options.copy_profile.is_none()
                && options.export.is_none()
                && options.import.is_none(),
            "use one SD transfer on a single scripted radio without other exports"
        );
    }
    Ok(())
}

fn validate_check(options: &Options) -> Result<()> {
    if options.check_config.is_some() {
        ensure!(
            options.copy_profile.is_none()
                && options.dsp != DspMode::Timeout
                && options.output != Output::Pipe
                && !options.stats
                && options.output != Output::Menus
                && !options.clock
                && options.actions.is_empty()
                && options.compare.is_none()
                && options.patched.is_none()
                && options.profile.is_none()
                && options.export.is_none()
                && options.import.is_none()
                && options.bmp.is_none()
                && options.png.is_none(),
            "use --check-config on its own with stock firmware, optional --boot and --boot-input"
        );
    }
    Ok(())
}

fn validate(options: &Options) -> Result<()> {
    backups::validate(options)?;
    survey::validate(options)?;
    dsp::validate(options)?;
    ensure!(
        !options.match_home
            || (options.reference.is_some() && options.dsp != DspMode::Timeout && !options.clock),
        "use --match-home with --reference-bmp, DSP service and a frozen clock"
    );
    ensure!(
        options.project.is_none() || options.catalog.is_none(),
        "choose one project or patch"
    );
    ensure!(
        (options.catalog.is_none() && options.project.is_none())
            || (options.patched.is_none()
                && options.compare.is_none()
                && options.check_config.is_none()),
        "choose one firmware preview or comparison"
    );
    validate_sd(options)?;
    if options.actions.contains(&Action::PreparePf1) {
        options.require_pf_preview()?;
    }
    if let Some(target) = &options.copy_profile {
        ensure!(
            options.output != Output::Pipe
                && options.compare.is_none()
                && !same_optional(options.profile.as_deref(), target)?
                && !same_optional(options.export.as_deref(), target)?
                && !same_optional(options.png.as_deref(), target)?
                && !same_optional(options.bmp.as_deref(), target)?,
            "use --copy-profile with a single scripted radio and a new directory"
        );
    }
    validate_check(options)?;
    for item in &options.actions {
        item.validate_dsp(options.dsp)?;
        if matches!(item, Action::Snapshot | Action::Rewind | Action::Refresh) {
            ensure!(
                options.profile.is_none(),
                "execution snapshots and edit refresh require a temporary radio"
            );
        }
        if *item == Action::Refresh {
            ensure!(
                options.patched.is_some(),
                "refresh-edits requires --patched"
            );
        }
    }
    ensure!(
        options.output != Output::Menus || options.compare.is_none(),
        "use --menus with a single scripted radio"
    );
    ensure!(
        options.output != Output::Pipe
            || (options.actions.is_empty() && options.png.is_none() && options.bmp.is_none()),
        "use --pipe without actions or output files"
    );
    if let (Some(png), Some(bmp)) = (&options.png, &options.bmp) {
        ensure!(!same_path(png, bmp)?, "choose different PNG and BMP paths");
    }
    if let Some(profile) = &options.profile {
        ensure!(
            !same_optional(options.png.as_deref(), profile)?
                && !same_optional(options.bmp.as_deref(), profile)?
                && !same_optional(options.export.as_deref(), profile)?,
            "choose a profile path different from output files"
        );
    }
    ensure!(
        options.diff_dir.is_none() || options.compare.is_some() || options.reference.is_some(),
        "--diff-dir requires --compare or --reference-bmp"
    );
    ensure!(
        options.compare.is_none()
            || (options.output != Output::Pipe
                && options.profile.is_none()
                && options.patched.is_none()
                && options.png.is_none()
                && options.bmp.is_none()),
        "use --compare with temporary sessions and no --patched, --pipe, --png or --bmp"
    );
    if options.import.is_some() || options.export.is_some() {
        ensure!(
            options.output != Output::Pipe
                && options.compare.is_none()
                && options.dsp != DspMode::Timeout,
            "use configuration files with a single scripted guest with DSP service"
        );
        if let Some(export) = &options.export {
            ensure!(
                !same_optional(options.png.as_deref(), export)?
                    && !same_optional(options.bmp.as_deref(), export)?,
                "choose different paths for config and screenshots"
            );
        }
    }
    Ok(())
}

fn encode(screen: &Screen) -> Result<Vec<u8>> {
    encode_rgb(&screen.rgb)
}

fn encode_rgb(rgb: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut enc = png::Encoder::new(&mut bytes, WIDTH.try_into()?, HEIGHT.try_into()?);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(rgb)?;
    writer.finish()?;
    Ok(bytes)
}

/// Create each export independently. Cleanup after a failed write is best effort.
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    save_with(path, false, |file| Ok(file.write_all(bytes)?))
}

// Streaming exports can fail in guest execution as well as in file IO.
// Remove only the new file created here, after closing the writer.
fn save_with(
    path: &Path,
    read_back: bool,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    let mut options = File::options();
    let _ = options.read(read_back).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let _ = options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("create new file {}", path.display()))?;
    if let Err(e) = write(&mut file) {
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
        View::Editor => "Editor",
        View::Panel => "Panel",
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
    // Spaces in a memory name are part of the action. Other commands
    // accept the original protocol's optional trailing whitespace.
    let name = command.trim_end_matches(['\r', '\n']);
    if session::preserves_spaces(name) {
        return Action::local(name).map(Some);
    }
    match name.trim_end() {
        "quit" => Ok(None),
        name => Action::local(name).map(Some),
    }
}

/// Flush each complete frame before waiting for the next action. Any error
/// ends the session, including a write failure partway through a frame.
fn serve(
    radio: &mut Radio,
    session: &mut Session<'_>,
    mut input: impl BufRead,
    mut out: impl Write,
) -> Result<()> {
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
        action.apply(radio, session)?;
    }
}

fn open(source: &Path, options: &Options, input: u8) -> Result<Radio> {
    match (options.project.as_ref(), options.catalog) {
        (Some(project), _) => project.open(
            source,
            options.boot.as_deref(),
            options.dsp,
            options.profile.as_deref(),
            input,
        ),
        (_, Some(patch)) => patch.open(
            source,
            options.boot.as_deref(),
            options.dsp,
            options.profile.as_deref(),
            input,
        ),
        _ => Radio::open_with_input(
            source,
            options.boot.as_deref(),
            options.patched.as_deref(),
            options.dsp,
            options.profile.as_deref(),
            input,
        ),
    }
}

/// Check every reopened guest against the first one so a local rebuild
/// cannot silently mix different firmware in the same run.
fn same_build(first: &mut Option<String>, radio: &Radio) -> Result<()> {
    let identity = radio.image_identity();
    if let Some(original) = first {
        ensure!(identity == *original, "firmware changed during the run");
    } else {
        *first = Some(identity);
    }
    Ok(())
}

fn check_outputs(options: &Options) -> Result<()> {
    for path in options
        .png
        .iter()
        .chain(options.bmp.iter())
        .chain(options.export.iter())
        .chain(options.copy_profile.iter())
        .map(PathBuf::as_path)
        .chain(options.sd.as_ref().and_then(files::Transfer::host_output))
    {
        ensure!(
            !path.try_exists()?,
            "output already exists: {}",
            path.display()
        );
    }
    Ok(())
}

/// Run the command line front end using the process arguments.
///
/// # Errors
/// Returns the first argument, file or guest error.
pub fn run() -> Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    let Some(dir) = args.next() else {
        bail!("{USAGE}")
    };
    if dir == "-h" || dir == "--help" {
        println!(
            "{USAGE}\n{}\n{}\n{}",
            channels::USAGE,
            lab::USAGE,
            dsp::USAGE
        );
        return Ok(ExitCode::SUCCESS);
    }
    if dir == "--compare-surveys" {
        let paths = args.map(PathBuf::from).collect::<Vec<_>>();
        let [previous, current, flag, output] = paths.as_slice() else {
            bail!("expected --compare-surveys PREVIOUS CURRENT --diff-dir NEW");
        };
        ensure!(flag.as_os_str() == "--diff-dir", "expected --diff-dir NEW");
        return gallery::compare_saved(previous, current, output);
    }
    ensure!(!dir.to_string_lossy().starts_with('-'), "{USAGE}");
    let options = parse(args)?;
    let source = PathBuf::from(dir);
    if let Some(path) = &options.receivers {
        receivers::run(path, &source, &options)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(folder) = &options.survey {
        return survey::run(&source, &options, folder);
    }
    if let Some(task) = &options.backups {
        return task.run(&source, &options);
    }
    if let Some(edits) = &options.compare {
        return compare::run(&source, edits, &options);
    }
    check_outputs(&options)?;
    let reference = options
        .reference
        .as_deref()
        .map(gallery::capture)
        .transpose()?;
    let mut radio = open(&source, &options, options.boot_input.unwrap_or_default())?;
    radio.set_clock_running(options.clock);
    if let Some(path) = options.import.as_ref().or(options.check_config.as_ref()) {
        let mut data = Vec::new();
        let _ = File::open(path)?
            .take(Radio::CONFIG_SIZE as u64 + 1)
            .read_to_end(&mut data)?;
        if options.check_config.is_some() {
            let result = radio.check_config(&data)?;
            println!(
                "V1.03 virtual restore and restart passed. Memories {}. Re-export identical {}. Changed bytes in header {} and payload {}.",
                result.memory_count,
                result.identical(),
                result.header_changed,
                result.payload_changed
            );
            return Ok(ExitCode::SUCCESS);
        }
        radio.import_config(&data)?;
        radio.save_profile()?;
    }
    let mut session = Session::new(&source, &options);
    if options.output == Output::Pipe {
        serve(
            &mut radio,
            &mut session,
            io::stdin().lock(),
            io::stdout().lock(),
        )?;
    } else {
        script(&mut radio, &options, &mut session)?;
    }
    if let Some(capture) = reference {
        if options.match_home {
            home::fit(&mut radio, &capture)?;
        }
        return gallery::compare_capture(&capture, &radio.screen()?, options.diff_dir.as_deref());
    }
    if options.output == Output::Menus {
        session::menus(&radio)?;
    }
    if options.stats {
        eprintln!("{}", statistics(&radio)?);
    }
    Ok(ExitCode::SUCCESS)
}

fn statistics(radio: &Radio) -> Result<String> {
    Ok(format!(
        "{:?}  RTC {}  {}{}",
        radio.telemetry(),
        radio.rtc_time()?,
        startup_status(radio),
        block_status(radio)
    ))
}

fn startup_status(radio: &Radio) -> String {
    radio.dsp_startup_status().map_or_else(
        || "DSP startup (timeout)  no reply".to_owned(),
        |status| status.to_string(),
    )
}

fn block_status(radio: &Radio) -> String {
    radio
        .dsp_blocks()
        .map_or_else(String::new, |n| format!("  DSP block {n}"))
}

fn script(radio: &mut Radio, options: &Options, session: &mut Session<'_>) -> Result<()> {
    println!(
        "V1.03{}   startup={}   input={}   DSP={}",
        if options.patched.is_some() || options.catalog.is_some() || options.project.is_some() {
            " patched"
        } else {
            ""
        },
        if options.boot.is_some() {
            "boot-program"
        } else {
            "application"
        },
        options.boot_input.unwrap_or_default(),
        match options.dsp {
            DspMode::Reply => "synthetic-reply",
            DspMode::Firmware => "firmware",
            DspMode::Timeout => "timeout",
        }
    );
    if options.bmp.is_some() {
        radio.assign_capture(MicKey::Pf1)?;
        radio.save_profile()?;
    }
    report(radio)?;
    for (index, action) in options.actions.iter().enumerate() {
        action
            .clone()
            .apply(radio, session)
            .with_context(|| format!("step {} ({action:?})", index + 1))?;
        report(radio)?;
    }
    if let Some(transfer) = &options.sd {
        transfer.run(radio)?;
    }
    if let Some(path) = &options.export {
        let config = radio.export_config()?;
        radio.save_profile()?;
        save(path, &config)?;
    }
    if let Some(path) = &options.bmp {
        let bmp = radio.capture(MicKey::Pf1)?;
        radio.save_profile()?;
        save(path, &bmp)?;
    }
    if let Some(path) = &options.png {
        save(path, &encode(&radio.screen()?)?)?;
    }
    if let Some(path) = &options.copy_profile {
        radio.copy_profile(path)?;
    }
    Ok(())
}

fn report(radio: &Radio) -> Result<()> {
    let screen = radio.screen()?;
    let operating = if screen.state == View::Home {
        let band = radio.active_band()?;
        let hz = radio.frequency_hz()?;
        let channel = radio.memory_channel()?.map_or_else(String::new, |n| {
            // A special channel or a name outside the supported character
            // set should still leave the frequency and MR number readable.
            match radio.memory_name(n) {
                Ok(Some(name)) if !name.is_empty() => format!("  MR {n:03} {name:?}"),
                _ => format!("  MR {n:03}"),
            }
        });
        format!("  {band}  {hz} Hz{channel}")
    } else {
        String::new()
    };
    let reception = if radio.signals().is_empty()
        && radio.scan_modes()? == [0; 2]
        && !radio.priority_enabled()?
    {
        String::new()
    } else {
        format!(
            "  RX {:?} Hz  scan {:?}  level {:?}  squelch {:?}",
            radio.receiver_frequencies()?,
            radio.scan_modes()?,
            radio.signal_levels()?,
            radio.squelch_open()?
        )
    };
    println!(
        "{:<6}  {:3}  {}{operating}{reception}{}",
        view_name(screen.state),
        screen.code.as_deref().unwrap_or("-"),
        radio.frame_digest()?,
        block_status(radio)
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
    fn project_pf1_setup_requires_an_unassigned_front_key() -> Result<(), Box<dyn std::error::Error>>
    {
        let message = options(&[
            "--compare-project",
            "../projects/capture.toml",
            "prepare-pf1",
        ])
        .err()
        .context("accepted a second PF1 assignment")?;
        assert!(message.to_string().contains("Factory"), "{message}");
        let _preview = options(&["--compare-project", "../projects/ocean.toml", "prepare-pf1"])?;
        Ok(())
    }

    #[test]
    fn reject_missing_paths_and_conflicts() -> Result<(), Box<dyn std::error::Error>> {
        let _baseline = options(&["--timeout"])?;
        for args in [
            &["--png", "--reply"][..],
            &["--boot"],
            &["--clock", "--clock"],
            &["--menus", "--pipe"],
            &["--sd-list", "/", "--pipe"],
            &["--sd-list", "/", "--sd-list", "/"],
            &["--sd-put", "a", "/file", "--compare", "b"],
            &["--sd-get", "/a", "a", "--check-config", "config"],
            &["--sd-list", "relative"],
            &["--sd-get", "/a"],
            &["--sd-get", "/foo", "saved", "--profile", "saved"],
            &["--sd-put", "local", "/file"],
            &["--copy-profile", "one", "--pipe"],
            &["--copy-profile", "one", "--profile", "one"],
            &["--copy-profile", "one", "--check-config", "config"],
            &["--copy-profile", "one", "--compare", "patched"],
            &["--check-config", "private.d75", "--profile", "demo"],
            &["--check-config", "private.d75", "menu"],
            &["--boot-input", "16"],
            &["--profile", "demo", "snapshot"],
            &["--profile", "demo", "rewind"],
            &["refresh-edits"],
            &["signal:0:255"],
            &["tune:0"],
            &["tune:1000000"],
            &["rename:012:line\tbreak"],
            &["signal-hz:123:256"],
            &["signal:4294968:0"],
            &["--compare", "edits", "--profile", "saved"],
            &["--compare-catalog", "orange-on-black", "--profile", "saved"],
            &["--catalog", "pf-screen-capture", "--patched", "edits"],
            &["--catalog", "orange-on-black", "--compare", "edits"],
            &["--catalog", "unknown"],
            &["prepare-pf1"],
            &["--profile", "saved", "prepare-pf1"],
            &["--compare-catalog", "orange-on-black", "prepare-pf1"],
            &[
                "--compare-catalog",
                "pf-screen-capture",
                "--timeout",
                "prepare-pf1",
            ],
            &["--compare", "edits", "--pipe"],
            &["--compare", "edits", "--patched", "edited"],
            &["--diff-dir", "frames"],
            &["--survey", "out", "--stats"],
            &["--baseline", "missing"],
            &["--survey", "out", "--profile", "saved"],
            &["--survey", "out", "--boot-input", "1"],
            &["--survey", "out", "--receivers", "bench"],
            &["--reference-bmp", "a.bmp", "--pipe"],
            &["--reference-bmp", "a.bmp", "--compare", "edits"],
            &["--match-home"],
            &["--reference-bmp", "a.bmp", "--match-home", "--timeout"],
            &["--reference-bmp", "a.bmp", "--match-home", "--clock"],
            &["--receivers", "bench", "--profile", "saved"],
            &["--import-config", "work.D75", "--timeout"],
            &["--pipe", "--export-config", "work.D75"],
            &["--export-config", "save", "--png", "save"],
            &["samples:0:256"],
            &["uart0:0"],
            &["uart1:0x11"],
            &["uart0:"],
            &["dsp-status:256"],
            &["--profile", "--pipe"],
            &["--patched"],
            &["--profile", "one", "--profile", "two"],
            &["hold:up:65536"],
            &["turn:1.5"],
            &["tap:42"],
            &["select:1#3"],
            &["store:1000"],
            &["rename:1"],
            &["rename:000:0123456789ABCDEFG"],
            &["clear:-1"],
            &["--reply", "--reply"],
            &["--timeout", "--reply"],
            &["--firmware-dsp", "--reply"],
            &["--timeout", "--firmware-dsp"],
            &["--firmware-dsp", "--firmware-dsp"],
            &["--timeout", "--export-config", "test.D75"],
            &["--pipe", "menu"],
            &["--bmp", "test", "--png", "test"],
            &["--png", "test", "--pipe"],
        ] {
            assert!(options(args).is_err(), "unexpectedly accepted {args:?}");
        }
        Ok(())
    }

    #[test]
    fn keypad_message_arguments() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            Action::parse("message:Test 1")?,
            Action::Message("Test 1".to_owned())
        );
        assert!(
            Action::parse("message:01234567890123456").is_err(),
            "long message"
        );
        assert!(Action::parse("message:bad\n").is_err(), "control character");
        Ok(())
    }

    #[test]
    fn firmware_dsp_session_arguments() -> Result<(), Box<dyn std::error::Error>> {
        for args in [
            &[
                "--profile",
                "demo",
                "--patched",
                "theme",
                "tap:up",
                "wait:5",
            ][..],
            &[
                "--compare",
                "edits",
                "signal:144000:128",
                "snapshot",
                "rewind",
            ],
            &[
                "--compare-project",
                "../projects/ocean.toml",
                "clear-signals",
            ],
            &["samples:128:0", "power-input:100:120:0", "uart0:FF"],
        ] {
            assert_eq!(options(args)?.dsp, DspMode::Firmware);
            let mut session = vec!["--firmware-dsp"];
            session.extend_from_slice(args);
            assert_eq!(options(&session)?.dsp, DspMode::Firmware);
        }
        for name in [
            "dsp-status:1",
            "tone-hz:144000000:128:885",
            "dcs:144000000:128:023",
            "audio:144000000:128:test.wav",
            "station:2:144000000:128:c8:Blue Ridge",
            "dstar:A:N0CALL:D75:Audio check",
            "aprs:N0CALL:1:1",
        ] {
            assert!(
                options(&[name]).is_err(),
                "implicit modeled reply for {name}"
            );
            let _allowed = options(&["--reply", name])?;
            let error = options(&[name, "--firmware-dsp"])
                .err()
                .context("accepted a simulated report")?;
            assert!(error.to_string().contains("--reply"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn panel_and_profile_arguments() -> Result<(), Box<dyn std::error::Error>> {
        let input = options(&[
            "--profile",
            "demo",
            "--patched",
            "theme",
            "select:91A",
            "enter",
            "turn:-2",
            "cancel",
            "hold:f",
            "hold:2:200",
            "wait:100",
            "tap:enter",
            "ab",
        ])?;
        assert_eq!(
            options(&["tune:145500", "store:012", "recall:012"])?.actions,
            [Action::Tune(145_500), Action::Store(12), Action::Recall(12)]
        );
        assert_eq!(input.dsp, DspMode::Firmware);
        assert_eq!(options(&["--timeout"])?.dsp, DspMode::Timeout);
        assert_eq!(input.profile, Some("demo".into()));
        assert_eq!(input.patched, Some("theme".into()));
        assert_eq!(
            input.actions,
            [
                Action::Select(*b"91A"),
                Action::Press(Key::Enter),
                Action::Turn(-2),
                Action::Cancel,
                Action::Hold(PanelKey::Function, 120),
                Action::Hold(PanelKey::Digit(2), 200),
                Action::Wait(100),
                Action::Tap(PanelKey::Enter),
                Action::Tap(PanelKey::Ab)
            ]
        );
        Ok(())
    }

    #[test]
    fn insert_replay_in_command_order() -> Result<(), Box<dyn std::error::Error>> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../scenarios/band-scan.txt");
        let args = options(&["frame", "--replay", path, "inspect"])?;
        assert!(matches!(
            args.actions.as_slice(),
            [
                Action::Frame,
                Action::Signal(144_075_000, 128),
                Action::Scan,
                ..,
                Action::StopScan,
                Action::Inspect
            ]
        ));
        assert!(options(&["--profile", "demo", "--replay", path]).is_err());
        Ok(())
    }

    #[test]
    fn peripheral_inputs() -> Result<(), Box<dyn std::error::Error>> {
        let options = options(&[
            "--reply",
            "--clock",
            "--compare",
            "theme",
            "--diff-dir",
            "out",
            "power-cycle",
            "samples:254:0",
            "dsp-status:2",
            "uart1:Ff00",
        ])?;
        assert!(options.clock);
        assert_eq!(
            options.actions,
            [
                Action::PowerCycle,
                Action::Samples(254, 0),
                Action::DspStatus(2),
                Action::Uart(1, vec![255, 0])
            ]
        );
        assert!(uart_bytes(&"ff".repeat(257)).is_err());
        Ok(())
    }

    #[test]
    fn ptt_requires_firmware_dsp() -> Result<(), Box<dyn std::error::Error>> {
        let parsed = options(&["--firmware-dsp", "ptt:down", "ptt:up"])?;
        assert_eq!(
            parsed.actions,
            [Action::Ptt(PttState::Down), Action::Ptt(PttState::Up)]
        );
        assert!(Action::parse("ptt:side").is_err());
        assert!(options(&["--reply", "ptt:down"]).is_err());
        assert!(options(&["--reply", "ptt:up"]).is_err());
        assert!(options(&["--timeout", "ptt:down"]).is_err());
        assert!(options(&["--timeout", "ptt:up"]).is_err());
        Ok(())
    }

    #[test]
    fn output_path_aliases_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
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
            &["--dsp-wav", "hit=32", "a/../out.wav", "--png", "out.wav"],
            &[
                "--dsp-wav",
                "hit=32",
                "out.wav",
                "--dsp-wav",
                "hit=32",
                "./out.wav",
            ],
            &["--png", "out.png", "--bmp", "./out.png"],
            &["--export-config", "out.d75", "--png", "./out.d75"],
            &["--export-config", "out.d75", "--bmp", "./out.d75"],
            &["--copy-profile", "out", "--profile", "./out"],
            &["--copy-profile", "out", "--export-config", "./out"],
            &["--copy-profile", "out", "--png", "./out"],
            &["--copy-profile", "out", "--bmp", "./out"],
            &["--profile", "out", "--png", "./out"],
            &["--profile", "out", "--bmp", "./out"],
            &["--profile", "out", "--export-config", "./out"],
            &["--sd-get", "/foo", "saved", "--profile", "./saved"],
            &["--firmware-dsp", "--dsp-audio", "A", "./in.wav", "in.wav"],
            &[
                "--reply",
                "--monitor-wav",
                "A:144000000:128",
                "./in.wav",
                "in.wav",
            ],
            &[
                "--reply",
                "--monitor-archive",
                "dstar:A:LAB::Test",
                "data.ambe",
                "clip.wav",
                "./data.ambe",
            ],
        ] {
            assert!(options(args).is_err(), "accepted alias {args:?}");
        }
        let _valid = options(&["--profile", "./demo", "--png", "out.png"])?;
        Ok(())
    }

    #[test]
    fn back_obeys_the_current_view() -> Result<(), Box<dyn std::error::Error>> {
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
    fn pipe_consumes_one_bounded_line_at_a_time() -> Result<(), Box<dyn std::error::Error>> {
        let commands = format!("frame{}\nback\nrename:012:A B \r\nquit\n", " ".repeat(58));
        let mut input = commands.as_bytes();
        assert_eq!(read_action(&mut input)?, Some(Action::Frame));
        assert_eq!(read_action(&mut input)?, Some(Action::Back));
        assert_eq!(
            read_action(&mut input)?,
            Some(Action::Rename(12, "A B ".into()))
        );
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
    fn writes_only_new_files() -> Result<(), Box<dyn std::error::Error>> {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = env::temp_dir().join(format!("thd75-emu-{}-{nonce}.png", std::process::id()));
        File::create_new(&path)?.write_all(b"original")?;
        let result = save(&path, b"replacement");
        let contents = std::fs::read(&path);
        std::fs::remove_file(&path)?;
        assert_eq!(
            result
                .err()
                .context("existing export was overwritten")?
                .downcast_ref::<io::Error>()
                .map(io::Error::kind),
            Some(io::ErrorKind::AlreadyExists)
        );
        assert_eq!(contents?, b"original");
        let result = save_with(&path, true, |file| {
            file.write_all(b"partial")?;
            bail!("failed guest step");
        });
        assert!(result.is_err(), "accepted a failed export");
        assert!(!path.try_exists()?, "unfinished output was retained");
        Ok(())
    }
}
