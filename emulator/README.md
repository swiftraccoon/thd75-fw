# TH-D75 firmware emulator

Run the TH-D75 V1.03 application on a desktop and explore its menus offline.
The firmware handles key presses, draws the 240 × 180 LCD and writes its own
screenshots to a simulated card. No radio, account or network service is
required to run it.

## Start the desktop app

Use an unmodified Kenwood V1.03 updater and the
[extraction tool](../README.md#quickstart). The emulator checks file lengths
and SHA-256 hashes before execution. Firmware files are supplied locally.

Install Rust with rustup, a C toolchain, libclang, CMake and pkg-config.
The [toolchain file](rust-toolchain.toml) selects Rust 1.99.1 for builds
and checks. Ninja is optional. The desktop app uses OpenGL through eframe.
On Linux, install the development packages for X11, Wayland, libxkbcommon
and OpenGL. Run Cargo from this directory so it reads the
[Unicorn build configuration](.cargo/config.toml).

Starting in the repository root, skip the extraction step if the sections
are already present.

```sh
thd75-extract TH-D75_V103_e.exe ./ref/extracted
cd emulator
cargo build --locked --release --workspace
./target/release/thd75-emu-gui ../ref/extracted --reply
```

The first start generates factory settings in memory and then boots with
those settings. Allow a few seconds. Press **M**, **Enter**, **Enter** to
open menu 100. Press **Down** to move to 101.

| Key | Action |
| --- | --- |
| M | Open the menu from Home or close the icon grid |
| Arrows | Select an icon, move up or down a list, or go back with Left inside a list |
| Enter | Open the selected icon or an available group |
| Esc | Go back one level |
| F | Toggle FM Radio Mode from Home using menu 700 |
| R | Unmount and reinsert the virtual SD card from Home |
| F5 | Restart with committed virtual settings and card contents |

Browsing stops at individual settings. To see FM Radio List, press **F**
on Home, then **M**, **Enter**, **Down**, **Enter**. The same controls
are available as buttons.

**Turn FM Radio Mode off before remounting the card.** With FM enabled,
the remount check can stop the session with `remount changed the card or
settings`. Return Home and press **F** to turn FM off, then press **R**.
If the session has already stopped, **Retry** starts a fresh session.

For screenshots, add
`--capture-dir <existing-directory>` at launch. Choose **Assign Mic PF1**
on Home, navigate to a screen and choose **Save BMP**. The guest saves the
assignment through menu 942. Each export gets a new numbered file.
The file names run from `thd75-0001.bmp` through `thd75-9999.bmp`, skipping
existing files. A host write failure leaves the guest running. If guest
execution fails, **Retry** starts a fresh session. Closing the app or retrying
discards virtual settings and the card. Exported files remain.

## Run a script

All examples below start in `emulator/`. For headless use, building just
`cargo build --locked --release -p thd75-emu-cli` is sufficient.
The emulator itself has no Python runtime dependency.

```sh
emu=./target/release/thd75-emu-cli
sections=../ref/extracted
out=$(mktemp -d)

# Browse to 101 and export a host-rendered RGB image.
"$emu" "$sections" --png "$out/101.png" menu enter enter down

# Have the firmware save the SD Card menu as a BMP.
"$emu" "$sections" --bmp "$out/sd-card.bmp" menu up up up enter

# Save FM Radio Mode, restart and open the conditional FM Radio List.
"$emu" "$sections" --reply fm-on reload menu left left left enter down enter
```

The CLI reports the current view, menu code and SHA-256 of the raw RGB565LE
display. `--png` expands each color channel to the full 8-bit range.
`--bmp` assigns Mic PF1 **before** the first action, so the menu initially
highlights Configuration. It reads the resulting file from the guest FAT16
card and checks every pixel against the LCD. Both options refuse to overwrite
files. When both are requested, the BMP is written first and remains if the PNG
fails. The firmware uses left shifts for its BMP color channels, so PNG and BMP
channel values can differ slightly.

Scripted and interactive actions share the same rules. At any view, `frame`
reads the current display and `reload` restarts with committed settings and
the virtual card. The first unavailable action stops the run.

| Current view | Other available actions |
| --- | --- |
| `Home` | `menu`, `fm-on`, `fm-off`, `remount` |
| `Grid` | `up`, `down`, `left`, `right`, `enter` when available, `menu` or `back` to close |
| `Group` | `up`, `down`, `enter` when available, `left` or `back` to return to the grid |
| `Item` | `up`, `down`, `left` or `back` to return to the group |

Use `fm-on` or `fm-off` to change menu 700. The `remount` action unmounts
the card via menu 820 and simulates removal and reinsertion.

### Local subprocess interface

Start one guest with `thd75-emu-cli <sections-dir> --pipe`. Read the first
frame before sending an action. Each response starts with one ASCII line
followed immediately by exactly 129,600 bytes of RGB8, top row first.

```text
LCD1 Group 10- 1 129600
```

The fields after `LCD1` are the view (`Home`, `Grid`, `Group` or `Item`),
menu code (`-` when absent), Enter availability (`0` or `1`) and byte count.
Send `enter` only when the availability field is `1`. Write one action per
line, up to 64 bytes including LF. Read the complete header and payload
before sending the next action. The command `quit` or EOF between commands
closes the session without another frame. An invalid command, including
`back` at Home, ends the session with a diagnostic on stderr and a nonzero
exit status. Discard any partial frame on an I/O error. Omit file export
options and positional actions in this mode.
See the [subprocess test](thd75-emu-cli/tests/pipe.rs) for a working client.

## What runs

- The [Rust library](thd75-emu/src/lib.rs) runs the application on Unicorn's
  ARM926 core. The default entry point is application reset. It uses the
  extracted FIRMWARE, IMAGE_DATA, FONT_DATA, DATA_00E0 and DATA_0160 sections.
  Run `cargo doc --locked -p thd75-emu --no-deps --open` for the Rust API
  and a screenshot example. Use `DspMode` for DSP behavior and `MicKey`
  for the three microphone keys.
- Both front ends accept `--boot <file>` to execute a separately supplied
  128 KiB V1.01.00 Boot Program. This also uses FINAL_ZZZ and CHECKBYTES
  from the extraction. Stage 0 copies 3 MiB. The last 512 KiB are modeled
  as erased flash. See [the image checks](thd75-emu/src/images.rs).
- The default lets the guest's DSP startup timer expire. `--reply` supplies
  a simulated DSP handshake, sample transfers and serial completions.
  Neither mode executes DSP instructions. Peripheral timing and boot inputs
  are modeled. There is no RF, audio, CAT, Bluetooth or hardware flashing
  interface here.
- Local checks cover 213 distinct menu items with the default settings and
  one more, 710, with FM Radio Mode enabled. Seven of the 221 known titles
  have no verified display in this profile. Other hardware configurations
  can expose different menus. A successful run cannot qualify a firmware
  installation or recovery.

## Verification

The ordinary tests use synthetic inputs and require no firmware. From
`emulator/`, run the same formatting, Clippy, test and rustdoc checks as CI.

```sh
make -C .. check-emulator
```

Use absolute paths for firmware tests because Cargo runs tests from each
crate's directory. Set `THD75_BOOT` to a local Boot Program path for the
stage-0 route. Set `THD75_REPLY=1` to run the menu walk with simulated
replies. Unset each variable to return to its default. Several tests run
both DSP modes in either configuration.

```sh
export THD75_SECTIONS="$PWD/../ref/extracted"
cargo test --locked --release --workspace -- --ignored --test-threads=2
cargo run --locked --release -p thd75-emu-gui -- "$THD75_SECTIONS" --reply --check
```

The GUI check exercises keyboard navigation, LCD, restart, FM mode and
card remount without opening a window. It reads command-line options.
The `THD75_BOOT` and `THD75_REPLY` environment variables apply only to the
tests. To run the GUI check through the Boot Program, set `THD75_BOOT` to
its absolute path and pass it explicitly. This also tests clicks and
exports one BMP in a fresh temporary directory.

```sh
capture_dir="$(mktemp -d)"
cargo run --locked --release -p thd75-emu-gui -- "$THD75_SECTIONS" \
  --boot "$THD75_BOOT" --reply --check --capture-dir "$capture_dir"
```
