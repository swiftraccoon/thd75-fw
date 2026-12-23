# thd75-emu-gui

Native desktop front end for `thd75-emu`. It opens the original V1.03
updater or extracted sections, shows the 240 × 180 LCD and front panel,
and runs the ARM and DSP together. Use temporary or named virtual radios,
guided sessions, replay files, comparisons, display projects, audio and
screenshots.

## Run

From `emulator/`, run the app with a local updater or extracted sections.

```sh
cargo run --locked --release -p thd75-emu-gui -- "$THD75_SECTIONS"
```

With no arguments, the app opens Setup and lets you browse for the
updater or sections. Pass `--help` for the full option summary. The
[emulator guide](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md)
covers setup, guides, controls, audio, display projects, screenshots and
verification.

## Headless check

The `--check` flag runs the same navigation, editing, display, restart,
FM mode and card remount checks without opening a window.

```sh
cargo run --locked --release -p thd75-emu-gui -- "$THD75_SECTIONS" --check
```

Add `--demo first-steps` to run a guided session or `--replay <file>`
to play a local action file. With `--check`, `--capture-dir <directory>`
requires an empty directory and writes one BMP plus a replay when
`--record` is selected.

## Library

The desktop app uses the [`Radio`](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/lib.rs)
API from `thd75-emu`. The
[`thd75-emu` README](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/README.md)
documents opening a radio, tuning and keying the transmitter.

```no_run
use std::process::Command;

# fn main() -> std::io::Result<()> {
let status = Command::new("thd75-emu-gui")
    .args(["stock", "--demo", "first-steps"])
    .status()?;
assert!(status.success());
# Ok(())
# }
```
