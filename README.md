# thd75-fw

[![CI](https://github.com/swiftraccoon/thd75-fw/actions/workflows/ci.yml/badge.svg)](https://github.com/swiftraccoon/thd75-fw/actions/workflows/ci.yml)
[![codecov](https://codecov.io/gh/swiftraccoon/thd75-fw/graph/badge.svg?token=M7EJ9BQ8CG)](https://codecov.io/gh/swiftraccoon/thd75-fw)
[![Python 3.10+](https://img.shields.io/badge/python-3.10+-blue.svg)](https://www.python.org/downloads/)
[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](https://www.gnu.org/licenses/gpl-3.0)
[![Typed](https://img.shields.io/badge/typed-pyright%20strict-brightgreen.svg)](https://github.com/microsoft/pyright)

Run the **Kenwood TH-D75** firmware on your desktop or use the Python tools
to extract, inspect, patch and flash it.

- **[Rust firmware emulator][emulator]** runs V1.03 offline. Tune a virtual
  radio, scan for simulated signals, edit channels, browse the virtual SD
  card or compare stock and edited firmware side by side.
- **[Python tools][usage]** include nine commands and a typed library for
  working with updater files, building display themes and flashing over USB.

Supply your own official V1.03 updater from Kenwood. Firmware is not bundled.

## Run the emulator

<p align="center">
  <a href="https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/PROJECTS.md#try-the-ocean-example">
    <img src="https://raw.githubusercontent.com/swiftraccoon/thd75-fw/main/docs/images/emulator.png" width="480" alt="TH-D75 desktop emulator with a virtual keypad, tuning dial and Ocean sunset artwork">
  </a><br>
  <em>Front panel preview with the Ocean startup artwork</em>
</p>

Install the [build dependencies][emulator], then run from the repository root.

```sh
cd emulator
cargo run --locked --release -p thd75-emu-gui
```

Drop `TH-D75_V103_e.exe` or an extracted folder onto **Setup**. Choose
**Learn → First steps → Open guide** for a tour, or **Start radio** to
explore on your own. See the [emulator guide][emulator] for controls,
saved radios and firmware comparisons.

## Install

Requires Python 3.10 or later. Tested on 3.10 through 3.15.
Use a maintained Python release for new installations.

```bash
pip install thd75-fw
```

Or install all nine CLIs with uv:

```bash
uv tool install thd75-fw
```

For a Python project, use `uv add thd75-fw`.

The PyPI package contains only the Python tools and requires no Rust toolchain.

## Quickstart

Extract the updater's firmware and data sections:

```bash
thd75-extract TH-D75_V103_e.exe ./extracted/
```

The output includes the main ARM firmware, display images, voice prompts,
fonts, and DSP data. See the [section reference][formats] for filenames and
layouts, and the [usage guide][usage] for extracting images and audio.

To inspect section sizes and overlaps without creating files, run
`thd75-extract TH-D75_V103_e.exe --layout`.

To try extraction without installing the tools:

```bash
uvx --from thd75-fw thd75-extract TH-D75_V103_e.exe ./extracted/
```

## Tools

| CLI | Purpose |
| --- | --- |
| `thd75-extract` | Extract firmware sections from the updater |
| `thd75-extract-images` | Extract display images as PNG |
| `thd75-extract-voice` | Extract voice prompts as WAV |
| `thd75-list-patches` | Inspect the built-in patch catalog |
| `thd75-patch` | Apply patches and produce a plaintext KEX |
| `thd75-repack` | Apply patches to a copy of the updater EXE |
| `thd75-theme` | Generate a display-theme patch |
| `thd75-flash` | Inspect a KEX offline or flash an admitted image over USB |
| `thd75-serial-cipher` | Encrypt/decrypt individual serial packets |

Use `COMMAND --help` for options. The [patch catalog][patches] explains each
patch, its required base, compatible stacks, and flashing availability.

**Flashing can leave the radio unusable.** Retain a verified stock recovery
image and read the [flashing and recovery guide][flashing] before a hardware
write. The native flasher admits only specific audited images; generating a
patch does not automatically make its output eligible for native flashing.

## Documentation

| Task | Guide |
| --- | --- |
| Use the CLIs or Python library | [Usage][usage] |
| Choose a patch or build a supported stack | [Patch catalog][patches] |
| Flash, recover stock firmware, or qualify a flash | [Flashing and recovery][flashing] |
| Write a patch manifest | [Patch format][patch-format] |
| Understand ciphers, containers, and section layouts | [Format reference][formats] |
| Load extracted binaries in IDA or Ghidra | [Loader setup][loaders] |
| Run V1.03 offline, edit settings and test local patches | [Rust firmware emulator][emulator] |
| Work with capture tools or experimental firmware | [Firmware workspace][firmware] |
| Inspect the Azimuth automation ABI | [Automation reference][automation] |
| See release changes | [Changelog][changelog] |

The tools in `firmware/` and `scripts/` also require a repository checkout.

## Development

Install uv, Make, rustup and the [emulator build dependencies][emulator].
From the repository root, run the complete local checks.

```bash
uv sync --locked --group dev
make check
```

For a focused edit, run `make check-python`, `make check-emulator` or
`make check-firmware`. The [contributor guide][contributing] explains
the engineering standards and how the two Rust toolchains are selected.
See the [test notes][usage-tests] for optional local firmware checks.

## Credits and license

Built on [DD4CR's TH-D74 research](https://github.com/cr/thd74) and informed by
[OpenWood's flasher work](https://github.com/linux4life798/openwood). Related-model
research is distinguished from TH-D75 observations in the technical docs.

[GPL-3.0][license]. This project is not affiliated with or endorsed by
JVCKENWOOD. See the [legal and interoperability notice][legal] for the full
notice and warranty terms.

[usage]: https://github.com/swiftraccoon/thd75-fw/blob/main/docs/USAGE.md
[contributing]: https://github.com/swiftraccoon/thd75-fw/blob/main/CONTRIBUTING.md
[usage-tests]: https://github.com/swiftraccoon/thd75-fw/blob/main/docs/USAGE.md#development-tests
[patches]: https://github.com/swiftraccoon/thd75-fw/blob/main/src/thd75_fw/patches/README.md
[flashing]: https://github.com/swiftraccoon/thd75-fw/blob/main/docs/FLASHING.md
[patch-format]: https://github.com/swiftraccoon/thd75-fw/blob/main/docs/PATCH_FORMAT.md
[formats]: https://github.com/swiftraccoon/thd75-fw/blob/main/docs/FORMAT.md
[loaders]: https://github.com/swiftraccoon/thd75-fw/blob/main/loaders/README.md
[emulator]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md
[firmware]: https://github.com/swiftraccoon/thd75-fw/blob/main/firmware/README.md
[automation]: https://github.com/swiftraccoon/thd75-fw/blob/main/firmware/RADIO_AUTOMATION.md
[changelog]: https://github.com/swiftraccoon/thd75-fw/blob/main/CHANGELOG.md
[license]: https://github.com/swiftraccoon/thd75-fw/blob/main/LICENSE
[legal]: https://github.com/swiftraccoon/thd75-fw/blob/main/docs/LEGAL.md
