# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
under a `0.x` minor-version-as-breaking-change policy until `1.0.0`.

## [Unreleased]

### Added

- The [Rust emulator](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md) supports menu editing, all 22
  keypad switches, held keys, the rotary encoder, A/B tuning and memory
  channels. The GUI and CLI can share a saved virtual radio with
  `--profile` and test edited V1.03 sections with `--patched`.
- The desktop app opens the original V1.03 updater or an extracted folder,
  manages named virtual radios and advances guest time while idle.
  **F7** pauses automatic ticks. **F6** cycles power through the firmware
  shutdown path to retain tuning on both bands.
- Virtual radios can exchange settings and channels via V1.03's own
  `.D75` backup and restore menus. The CLI offers `--export-config` and
  `--import-config`. Use `--check-config` to restore and re-export on a
  disposable virtual radio and compare the bytes without opening a profile.
- Simulated carriers drive the firmware's A/B squelch, band and memory
  scans, resume settings and Priority Scan. The desktop **Tools** dialog
  shows the receiver inputs and lets you add or remove signals.
- Search the guest's 221 menu titles in **Tools → Menus** or list them
  with `--menus`. The emulator supports checklist, group name, clock and
  audio edits. Use `--boot-input` to explore different factory menu sets.
- The desktop keypad now shows secondary functions. **Keys** customizes
  shortcuts and the speed control accelerates idle time up to 8×.
- **Tools → Profiles → Save a copy** and CLI `--copy-profile` create an
  independent copy of a temporary or saved radio, including SD files.
- Inspect guest state, rewind a temporary radio and reload edited sections.
  English menu title changes can take effect while the firmware runs.
  CLI `--replay` reads action files such as the included
  [band scan](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/scenarios/band-scan.txt) and
  [priority scan](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/scenarios/priority.txt).
- The emulator models the calendar, receiver readiness and meter inputs,
  runtime DSP mailbox traffic, UARTs and settings-sector rotation.
  The CLI reports peripheral activity with `--stats`.
- CLI `--compare` replays a script on stock and edited firmware and reports
  changes at each step. `--diff-dir` saves PNG pairs when the LCD changes.
- The desktop compares two temporary radios side by side, highlights
  changed pixels and rewinds both guests together. Both frontends
  preview `orange-on-black` and `pf-screen-capture` in memory.
- **Tools → Memories** manages channels, scan lockouts, linked groups
  and 50 program scan ranges. The desktop also supports a draggable
  dial and adjustable keypad width. [Panel controls](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/PANEL.md)
  include timed holds, paired switches and drafts for 13 text editors.
- **Tools → SD card** and `--sd-list`, `--sd-get` and `--sd-put` browse
  and transfer individual files. Imports remount the virtual card.
  [Menu 812](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md#import-a-repeater-list) imports repeater
  lists and retains the guest's DR selections across restarts.
- [Tools → Lab](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/LAB.md) schedules named stations and GPS routes,
  supplies battery samples and models CTCSS and DCS detection. Simulated
  APRS positions reach the firmware's popup and Station List.
- [Display projects](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/PROJECTS.md) combine PF screen capture
  with custom colors, icon previews and English titles. Both frontends
  open TOML recipes and compare them against stock V1.03.
- [GUI recordings](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md#record-and-verify-a-session) save
  replay scripts with checks for the LCD, tuning and storage. CLI
  `expect:` actions stop at the first unexpected result.
- [Virtual backup tools](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md#compare-and-combine-virtual-backups)
  preview and compare two V1.03 backups. Select channels, group links
  and the startup message to copy. A disposable guest verifies the merge.
- **Learn** offers guided playback with step, pause, restart, back and
  manual takeover. Both front ends share the replay grammar and checks.
- [Virtual receivers](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md#run-several-receivers) can share
  scheduled stations and decoded APRS or D-STAR reports. The firmware
  handles moving stations, messages, acknowledgments, objects, weather,
  telemetry and DIRECT call displays.
- [Display projects](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/PROJECTS.md) support startup graphics,
  positioned logos, icon replacement, editable ASCII glyphs, virtual PF
  assignments, guest startup previews and local patch manifest export.
- [Regression reports](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/SURVEY.md) cover 221 menu titles, 16
  startup inputs, power cycles and peripheral checks. Compare a saved
  baseline, an edited build or a V1.03 BMP in local HTML with pixel masks.
- [Run the DSP alongside the ARM](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#run-the-dsp-in-a-radio-session)
  through tuning, scans, power cycles and [band B mode changes](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#cycle-the-receive-modes).
  The two processors keep running beyond 1,000 audio blocks.
- [Tools → Audio](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#listen-to-a-receive-test) connects up to
  two local stations to the firmware receiver. Try FM, CTCSS, DCS,
  AM, LSB, USB and CW or loop a mono 48 kHz PCM16 WAV. Adjust the
  receive equalizer, band B filters, CW pitch and CW reverse from the
  keypad. Speaker output is opt-in. **Listen for 2 s** buffers playback
  on slower hosts. The CLI exports the running receiver with `--dsp-audio`.
- Menu 102 selects the USB output source (AF, IF or Detect) in single-band B
  operation. AF and Detect follow squelch, IF is carrier-independent, and the
  setting persists through power cycle, reload and profile reopen in
  `DspMode::Timeout` and cold boot in `DspMode::Firmware` and `DspMode::Reply`.
  The guest IF output is a low-level baseband residual.
- [Press and release PTT](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#key-the-transmitter) from the
  CLI or Rust API to exercise the firmware's transmit setup offline.
  `Radio::set_ptt` takes `PttState::Down` or `PttState::Up` and documents
  its preconditions and partial state. Microphone modulation remains unverified.
- The [receiver tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#run-the-dsp-in-a-radio-session)
  cover narrow FM, mixed FM and AM, scanning and sustained dual reception.
- [Compare two receive WAVs](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/CALIBRATION.md) offline to measure
  delay, gain and filter response. The example requires regular WAV files
  and documents its exit statuses.
- **Tools → Lab** and CLI `--stats` show the active DSP startup status.
  Stock V1.03 reaches Home with the AMBE ready bit clear. Its updater
  omits the separate digital voice resource.
- [DSP diagnostics](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#run-the-startup-handshake) trace the
  DDR worker, device setup, alternating DMA buffers and startup audio calls.
  Run `dsp-handshake` or choose **Tools → Execution → DSP handshake** to
  follow three DSP messages and twelve ARM commands through Home in a
  disposable guest. The report includes acknowledgments from both
  processors, the AMBE check, settings writes and twelve tagged audio
  frames after Home. [`dsp-stream`](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#follow-the-next-twelve-frames)
  compares the selected audio source with a separate loopback run while
  the first message waits for the ARM. [`dsp-receive`](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#trace-the-receive-channels)
  compares both channels with and without Monitor, follows the ARM and
  DSP through retuning, then checks the serial audio response to a
  band A impulse before, during and after carrier loss.
- [Step a temporary DSP receiver](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#step-the-dsp-receiver)
  in the GUI. Drop or restore the carrier and inject impulses while
  both processors keep running. Compare serial output across builds
  with `dsp-continuous` or script your own sequence with `dsp-run`.
  Export the serial samples with `--dsp-wav` or listen to a scaled
  copy with `--dsp-wav-normalized`.
- In `--reply` mode, simulated status, tone, APRS and D-STAR events use
  header routines from the DSP image. The emulator supplies payloads and timing.
  Test CTCSS and DCS with generated signals or local WAV files. Set
  the calendar and supply raw battery, thermistor and DC inputs.
- [Recording monitors](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#monitor-a-recording) export a
  WAV with silence wherever the modeled receiver closes. D-STAR calls
  use externally decoded PCM and can include archived short messages.
- [Menu 301 and 302](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#record-with-menus-301-and-302)
  record the guest's 16 kHz mono PCM16 WAV on either band from a
  `--dsp-audio` input such as generated tones. Export the file from the
  virtual card with `--sd-list` and `--sd-get`. Only complete 1 s buffers
  are kept. Menu 300 lists and plays the file. The first recorded chunk
  is overwritten, so the first playback second has no first tone and is
  near-silence rather than exact zeros.
- Generated [D-STAR GMSK headers](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#recreate-the-d-star-header-demo)
  show `DIRECT` callsigns on both bands for valid PFCS, correct one
  flipped encoded symbol and stay on Home for damaged PFCS. Audio is
  silent and no decoded voice is claimed.
- The [Bell 202 APRS demo](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#recreate-the-bell-202-aprs-demo)
  decodes generated frames through the guest DSP, rejects damaged FCS and
  wraps the 4096-byte ring on the 81st 51-byte frame. The 9600 bps path
  writes the decoded payload, separator and idle-line bytes to the source
  ring, but the guest does not yet accept the frame. The cause remains
  unknown.
- [Backup checks](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md#find-a-compatible-virtual-startup-input)
  show likely startup inputs. `--check-config-all` runs menu 810 on all
  16 inputs and can compare the two startup paths.
- `--match-home` fits the guest clock, battery and signal levels to a
  local Home BMP and prints reproducible actions. A simulated UART2
  peer lets the firmware draw its connection indicator.

### Changed

- Ordinary GUI, CLI and `Radio::start` sessions now execute DSP firmware
  by default. Select `--reply` for simulated reports or `--timeout` for
  the startup timeout. Built-in lessons select the DSP mode they need.
- The local LCD stream adds `Editor` and `Panel` views and reports Enter
  availability on items.
- The experimental ARM dumper confines volatile access to aligned NOR words
  and fixed UART registers, consolidates its boot metadata into one
  linker-checked block, and requires Rust 1.99. The ARM workspace pins
  `nightly-2026-11-08`.
- Wording and formatting edits changed the flasher source fingerprint.
  [Validate historical traces](docs/FLASHING.md#share-a-qualification-result-without-the-trace)
  with the sources that recorded them. For traces from an unmodified
  0.3.2 release, use the `v0.3.2` tag.

### Fixed

- Scripted channel naming and Pri storage now handle the alternate text
  mode and channel list on startup inputs 9, 11, 13 and 15.
- A frozen calendar now survives an in-session restart.
- Cancelling a supported text edit now preserves unsaved tuning, pending
  signal events and the current execution snapshot across the cancellation.
- Changing a channel name now uses menu 200. The previous shortcut could
  overwrite a stored frequency with the current VFO tuning.
- Remounting the virtual SD card with FM Radio Mode enabled now waits
  for the firmware's deferred settings write before checking the remount.
- Corrected the Windows snapshot memory-region check and directory setup in
  the CLI gallery and tests.

## [0.3.2] - 2026-12-15

### Added

- The [Rust firmware emulator](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md)
  runs stock V1.03 offline using local firmware files, simulated peripherals
  and storage. Build the desktop menu browser or headless CLI from source.
  The PyPI package remains pure Python.
- [`thd75-extract --layout`](docs/USAGE.md#inspect-the-layout-without-extracting-files)
  reports section lengths and overlapping file ranges without writing files.
  An exact stock V1.03 resource match also shows the main image's runtime
  copy and the 512 KiB outside the extracted file.
- The [qualification validator](docs/FLASHING.md#share-a-qualification-result-without-the-trace)
  accepts `--summary` to show validated counts or a fixed failure category
  without including the trace path or payload.
- A checkout-only stage-0 probe compares installed bytes using FLDM SETUP.
  [Measurements from 2026-12-13](https://github.com/swiftraccoon/thd75-fw/blob/main/firmware/CAPTURE.md#capture-evidence)
  cover the boot markers, USB1 registers and primary copy descriptor after
  boot. The register values at the boot decision and the I2C response
  remain unverified.
- The [format reference](docs/FORMAT.md) documents Boot Program selection
  and copy behavior, menu and PF descriptors, RTOS tasks and queues,
  framebuffer composition and font glyphs.

### Changed

- Extended the supported Python versions through 3.15 and refreshed the
  dependency lockfile and CI tools. The minimum remains Python 3.10.
- Added GPL-3.0-only SPDX headers to the Python sources and type stubs.
  The license is unchanged. Local and CI lint checks now cover the stubs.
- Updated section descriptions, loader messages and the format reference
  to reflect the captured D75 Boot Program V1.01.00. Low NOR remains
  protected and the supported hardware workflows are unchanged.
- `make check` now checks Python, the Rust emulator and the experimental
  ARM payload. Use `make check-python` for the Python-only workflow.
- Both Rust workspaces enforce stricter lint and documentation rules.
  Custom UART rates in the experimental payload now take a `NonZeroU32`.

### Fixed

- `thd75-extract --verify` rejects aliased output and reference files before
  writing. Leftover files can no longer satisfy a comparison.
- The experimental dumper honors unaligned custom start addresses and
  computes the UART divisor without overflowing for large custom rates.
- Corrected task numbering, PF assignment details and the documentation
  of optional patch hashes.

## [0.3.1] - 2026-09-24

### Changed

- Shortened the project README to installation, a quickstart, the CLI overview,
  and documentation links. Moved the full legal notice to
  [its own page](docs/LEGAL.md).
- Added a [patch catalog guide](src/thd75_fw/patches/README.md),
  [flashing and recovery guide](docs/FLASHING.md),
  [patch manifest reference](docs/PATCH_FORMAT.md), and
  [capture-tool guide](https://github.com/swiftraccoon/thd75-fw/blob/main/firmware/CAPTURE.md).
  Each workflow now has one home;
  the usage, firmware, automation, and loader guides link to those references.
- Included the new package documentation in source distributions and updated
  the package description to cover patching, themes, and flashing. Firmware
  tooling continues to require a repository checkout.

### Fixed

- Completed the documented patch-build chains, updated recognized KEX metadata
  fields, and corrected stale capture-status and CLI-count wording.
- Distinguished Azimuth artifact status from predecessor qualification and
  identified external live-qualification tooling as a separate prerequisite.

This release changes documentation and package metadata; firmware patches and
runtime behavior are unchanged.

## [0.3.0] - 2026-09-24

### Added

- `thd75-theme` CLI and `thd75_fw.theme` package: derive a display theme patch
  from the stock FIRMWARE and IMAGE_DATA sections. Catalog entry
  `orange-on-black` re-skins menu 906's "White" option as deep orange
  (255,140,0) on black: White palette set, White text palette, 127 icon
  twins, two digit palettes inverted in place, label "Orange", and the
  IMAGE_DATA header version bumped to 1.00.02.01 so the loader writes the section.
  `build_theme` takes its naming and table settings as `ThemeOptions`, and
  `render_patch_toml` takes a `PatchTomlContent`.
- Patch TOML: `section` on changes and contexts, `[sections.<NAME>]` hash
  pins, `version` to assign a block's `$VA`, and equal-length hex
  `expect`/`value` runs that pin their window.
- `kex.section_image`, `kex.patch_kex_stack`, `kex.patch_resource_stack`;
  `thd75-patch` and `thd75-repack` accept repeated `--patch`, print the
  rendered KEX SHA-256 (patch) or the patched updater SHA-256 (repack), and
  summarise large patches per section. In a stack, only the first stage's
  `source_updater_sha256` is checked against the official updater; later
  stages pin the exe chain that built them and are reported as not checked.
- `thd75-flash` CLI: native cross-platform flasher for `.KEX` firmware
  images. Speaks the Kenwood FLDM serial protocol the official .NET
  updater uses, so a Windows VM is no longer required. Supports
  `--probe-only` (unlock handshake only, with no NOR-write verb) and
  `--probe-target` (unlock + ENTER + target identification, also with no
  NOR-write verb) for staged hardware bring-up. `--dry-run` performs
  image/plan validation entirely offline and never opens a serial device. Prints the
  official pre-flash checklist (battery, [PTT]+[1] programming-mode
  entry, USB cable) and the post-flash Full Reset reminder. Real writes keep
  pyserial's read timeout fixed instead of reassigning it before every ACK;
  on macOS that setter repeatedly invoked `IOSSIOSPEED` at the custom
  576000-baud rate, and holding the deadline brought the hardware-qualified
  V18 flash to 19.3 seconds while preserving direct-open, write/`tcdrain`,
  and exact-read ordering.
- `thd75_fw.flash` library: `FlashSession` orchestrator,
  `SegmentDescriptor` (the 14-field per-segment payload), `Verb` /
  `AckCode` / `NakSubcode` / `UnframedResponse` for the typed wire
  protocol, `Probe` / `HandshakeResult` for the encrypted-unlock
  exchange, `FlashError` / `FlashOutcome` / `TargetInfo` for typed
  results, and `FlashSessionOptions` / `FlashRunOptions` /
  `FlatImageOptions` for session, run and raw-image settings. Sans-io discipline: every layer except `serial_io.py` is
  pure and unit-testable; `pyserial` is the only I/O dependency. Rich-
  based progress UI lives in `thd75_fw.flash_ui`.
- Artifact-specific `--acknowledge-service-9r-write` safety gate for the exact
  experimental service-9r KEX. It is independent of `--yes` and cannot be used
  with stock/unpinned KEX, dry-run, raw, probe, or SETUP modes. Its attestation
  covers only the ordered pre-write prerequisites; the patched small-read and
  bounds check follows the write, and `9r-dump` repeats that gate before any
  full reads.
- Exact hash-pinned `normal-gm-nor-read-usb-recover` V18 artifact for the
  TH-D75 V1.03 USB mass-storage path. It corrects the advertised SD geometry,
  preserves storage ownership through the asynchronous USB handoff, services
  host reads with bounded stock CMD17 operations, and exposes fail-closed live
  telemetry. The tested TH-D75A/card/macOS combination automatically
  enumerated and passed 93 read operations over 2,604 sectors without a
  firmware failure or recovery.
- Catalog patches `normal-gm-ddr-read` and `normal-gm-nor-read`: turn the
  normal-mode CAT command `GM` into a bounded DDR or NOR reader, both
  hardware-qualified on TH-D75 V1.03, and the experimental
  `service-9r-nor-read` manifest with its dedicated write gate.
- Catalog patch `normal-gm-nor-read-usb-recover-azimuth`: the closed-loop
  Azimuth automation overlay (identity `V1.03.AZM`, ABI-3) on the exact
  V18 USB-storage recovery firmware; built deterministically by
  `scripts/build_radio_automation.py` and described in
  `firmware/RADIO_AUTOMATION.md`.
- The AZM firmware with the orange theme (`normal-gm-nor-read`,
  `normal-gm-nor-read-usb-recover`, `normal-gm-nor-read-usb-recover-azimuth`,
  `orange-on-black`) renders KEX SHA-256 `c9a42fabbb5accd6da0a459e0238b4e79ce13ce1126127d738e9c317f4487ce2` and is admitted to
  `thd75-flash` real writes as "TH-D75 V1.03.AZM Azimuth automation + orange-on-black"
  under the normal-GM fast plan. Hardware-confirmed on the TH-D75 on
  2026-09-24: FIRMWARE, IMAGE_DATA and both overlays wrote and verified
  through the fast plan, and the Orange option renders as designed; the
  log and wire trace are retained privately under `dist/`.
- `firmware/` low-NOR capture toolkit: the audited `capture_dump.py` receiver,
  the static `audit.py` checks, and the retained Rust dumper workspace (not
  cleared for flashing). These trees are not part of the distributed package.
- `docs/USAGE.md` documents stock-firmware recovery from a pinned plaintext
  KEX rendered from the official updater.
- Reverse-engineering scope for the flasher: the FLDM ("FldmLoader") serial
  protocol used to flash firmware: 11 verbs
  (`30 31 33 40 42 43 44 45 50 a0 a3`),
  `ab ab 00 [len:u32] [verb] [data] [cksum]` frame format with 8-bit
  additive checksum, XOR encryption derived per-session from the handshake
  exchange, and the 14-field SegmentDescriptor that maps directly to KEX-file
  `$`-tagged metadata. Protocol structure cross-referenced against community
  RE docs for related Kenwood handhelds; D75-specific deltas (magic word
  `"Thd75tw"`, XOR-key derivation formula) verified against the .NET updater
  decompilation. Subsequent D75 V1.03 hardware work established the 17-byte
  `TargetInfo` payload, a cleartext `FPROMOD` update path, and the stock entry
  sequence without `SELECT_TARGET`; model-specific boot-image semantics remain
  unresolved until the low D75 NOR is captured.

### Changed

- `patch_kex` and `patch_resource` patch every KEX block a change names,
  recomputing that block's `$CA`. FIRMWARE-only patches render unchanged.
- New runtime dependencies `pyserial` and `rich`, and two new console scripts
  (`thd75-flash`, `thd75-theme`). Under the `0.x` policy this is a minor bump.
- `serial_cipher.verify_round_trip` raises `AssertionError` explicitly, so the
  round-trip check also runs under `python -O`.
- Development: ruff runs every rule, mypy runs `--strict` with every optional
  error code and bans explicit `Any`, and pyright runs strict with every
  optional check; each exemption is documented in `pyproject.toml`. CI checks
  formatting, lint and types across `src`, `tests`, `scripts`, `firmware` and
  `loaders` with pinned tool versions, and runs the firmware tool tests.

### Fixed

- `thd75-extract --verify` without `--section` no longer reports PASS when the
  reference directory is missing or holds no `*.bin` files; verification now
  fails when there is nothing to compare.

## [0.2.0] - 2026-05-19

### Added

- `thd75-patch` CLI: builds a patched plaintext `.KEX` firmware file from
  the updater `.exe` by applying a user-selected patch
  (`--patch <name-or-path>`). Fixes the affected Intel HEX record
  checksums and recomputes the firmware block's `$CA` checksum.
  Pre-validates input paths before printing `[N/M]` progress, so a
  missing input fails cleanly without confusing half-progress output.
- `thd75-repack` CLI: builds a patched copy of the updater `.exe` itself.
  The same `--patch` selection mechanism is applied to the embedded
  firmware resource, re-ciphered, and spliced back in place as a
  same-length, in-place edit, so the patched updater flashes exactly
  like the official one. Pre-validates input paths.
- `thd75-list-patches` CLI: prints every patch in the built-in catalog
  (name, target firmware, byte changes, full RE rationale). Stdout is
  the real output (operators may pipe through `grep` / `head`); a
  `BrokenPipeError` from a closed downstream pipe is handled as a
  successful exit. Catalog read failures produce a clean error message.
- Patches-as-plug-ins library API: `thd75_fw.patch` exposes `ByteChange`,
  `Patch`, `PatchVerificationError`, `parse_patch`, `load_patch`, and
  `iter_catalog`. Patch files are TOML; the engine verifies every
  declared `expect` byte against the firmware before writing, so a
  patch written for V1.03 cannot silently mangle a different byte on
  V1.05. Construction-time validation rejects:
  - `ByteChange` with `bool` fields (TOML `true`/`false` would otherwise
    silently mean `1`/`0`), out-of-range bytes, negative offsets, and
    no-op changes (`expect == value`).
  - `Patch` with whitespace-only `name`/`description`, empty
    `target_firmware`, no `changes`, or duplicate offsets across
    `changes` (the engine's dict-by-offset dedup would otherwise
    silently drop the first of two changes with the same offset).
  - TOML documents with unknown top-level or per-change fields (typos
    like `targets_firmware` or `expects` were previously silently
    dropped); per-change errors include the `changes[N]:` index.
  `PatchVerificationError` carries structured `offset` / `expected` /
  `actual` attributes (keyword-only constructor) so callers can react
  to a mismatch programmatically without parsing the message string.
  `load_patch` distinguishes a path-looking argument that doesn't exist
  (e.g. `./typo.toml`, names containing `/` or `\`) from a catalog
  miss with separate error messages, and rejects duplicate `name`
  declarations across catalog files. `iter_catalog` yields patches
  sorted by their parsed `name`.
- `thd75_fw.kex` library module: decrypts the updater's embedded
  firmware resource to its plaintext `.KEX` form, applies a `Patch`,
  recomputes the affected Intel HEX record checksums and the firmware
  block's `$CA` checksum, and re-ciphers a patched copy back to the
  updater's on-disk format. Surfaces `intel_hex.parse(...).errors`
  rather than computing `$CA` over a silently-truncated image (the
  previous would-be brick-risk failure mode is now loud). Refuses when
  `$CS + $CL > len(image)`, because Python slicing would otherwise truncate
  the checksummed region silently. Preserves the original `$CA=`
  line's hex digit width so the same-length splice into the updater
  `.exe` stays exact. Metadata-parse failures name the offending field
  (`$SA=`/`$CS=`/`$CL=`/`$CA=`) rather than raising a bare `int()`
  `ValueError`.
- `intel_hex` module gains five new public exports (in addition to the
  v0.1.0 surface of `ParseResult` / `RecordType` / `parse`):
  - `patch_image`: applies byte changes to a packed Intel HEX stream,
    verifying every `expect` byte before writing and recomputing the
    affected records' checksums. Defensive duplicate-offset rejection
    at this layer complements the construction-time check in
    `Patch.__post_init__`.
  - `iter_records`: walks a packed Intel HEX stream and yields a
    `Record` per record, tracking the extended-linear base address.
    Raises `ValueError` on a truncated record rather than silently
    stopping, symmetric with `parse()`, which surfaces truncation
    via `ParseResult.errors`.
  - `to_text_lines`: re-emits a packed stream as textual
    `:LLAAAATT...CC` lines (the form a plaintext `.KEX` uses).
  - `record_checksum`: computes the two's-complement checksum byte
    of a record payload, the invariant the radio's record loader
    relies on.
  - `Record`: frozen dataclass yielded by `iter_records`.
- Built-in catalog under `thd75_fw/patches/` shipping one seed entry,
  `pf-screen-capture`, which widens the front-panel PF-key decoders'
  lookup-table scan so the front-panel PF1/PF2 keys can be assigned
  Screen Capture (stock firmware allows that function only on the
  microphone PF keys).
- `file_cipher.encrypt_line`: new public function and `__all__` entry,
  the inverse of `decrypt_line`, needed for re-ciphering a patched
  resource line-by-line in `kex.patch_resource`.
- `docs/USAGE.md`: full per-CLI examples, the patch TOML schema, and
  Python library usage. Relocated from the README to keep the project
  landing page focused on the pitch, install, and section catalog.
- Hypothesis-based property tests in `tests/test_patch_properties.py`
  covering the `patch_image` length-preservation, targeted-change,
  record-checksum, and double-apply-trips-verification invariants.
- `tomli` runtime dependency on Python &lt; 3.11 (stdlib `tomllib` on
  3.11+).

### Changed

- README's `## Usage` section relocated to `docs/USAGE.md` to keep the
  README focused; the README retains a CLI overview table and a
  one-line example.
- `docs/FORMAT.md` section-catalog prose rewritten to distinguish
  *flash-relative offsets* (e.g. `0x00200000`, which is what the table
  actually contains) from *runtime physical addresses* (`0x60000000 + offset`),
  preventing patch authors from using the wrong address space.
- Source-distribution build policy tightened. `pyproject.toml`'s new
  `[tool.hatch.build.targets.sdist]` whitelists `src/`, `tests/`,
  `docs/FORMAT.md`, `docs/USAGE.md`, `loaders/`, and a handful of root
  files; cache/editor/local content (`.vscode/`, `.hypothesis/`,
  `dist/`, internal planning notes, local `*.exe` / `*.KEX` outputs)
  is now kept out of published artifacts. Sdist size dropped from
  ~81 MB to ~97 KB.
- `pyrightconfig.json` adds an `executionEnvironments` entry that
  disables `reportPrivateUsage` inside `tests/` only, so tests can
  exercise underscore-prefixed internals without weakening strictness
  for `src/`.

### Removed

- `resource.load(exe_path)` no longer auto-discovers a sibling
  `THD75_Updater_E.Resources.TH-D75_Firm_E.txt` next to the requested
  `.exe`. That shortcut, a documented v0.1.0 behavior (the docstring
  read *"Checks for a sibling ILSpy-extracted file first, then falls
  back to scanning the PE binary"*), was a firmware-version footgun:
  a stale sibling from a prior extraction would silently override the
  requested updater, and the function's documented `FileNotFoundError`
  contract was violated when the sibling existed but `exe_path` did
  not. Pre-extracted resources must now be passed explicitly through
  the CLI's `--resource` flag. **This documented-behavior removal is
  the breaking change that motivates the 0.1 → 0.2 minor bump under
  the project's 0.x-minor-as-breaking policy.**

### Fixed

- `intel_hex.parse` now verifies every record's stored checksum byte
  against the recomputed value. Previously the parser read the checksum
  byte but never checked it; a corrupt original record would slip
  through and any downstream recomputation (e.g. after a patch) would
  silently mask the original corruption with a fresh-but-wrong
  checksum.
- `intel_hex.parse` now flags streams that contain data records but no
  End-Of-File marker, even when the stream ends cleanly at a record
  boundary with no trailing bytes. The radio's record loader relies on
  EOF; its absence is a truncation signal.
- `voice.load` validates monotonically non-decreasing cumulative
  offsets. Previously, a decreasing offset silently produced a prompt
  with negative size, negative duration, and empty data.
- `voice.load` validates that the index table ends at or before the
  documented audio-base offset. Previously, a header claiming an
  excessive entry count could overflow the table into the audio region
  and silently shadow the first audio bytes.
- `serial_cipher.encrypt`, `decrypt`, and `verify_round_trip` validate
  that `0 ≤ key ≤ 255` and reject `bool`. Previously, `key=-1` silently
  produced wrong roundtrips (Python's negative-int semantics propagate
  through the cipher), and `key=300` raised an opaque `IndexError` from
  inside the decrypt loop when the `rev[xored]` lookup overflowed.
- `thd75-serial-cipher --key` argument validates the 0..255 range at
  argparse time, producing a clean `argument --key: invalid value`
  line instead of a runtime error.
- CLI error handling for the v0.1.0 commands (`thd75-extract`,
  `thd75-extract-voice`, `thd75-extract-images`,
  `thd75-serial-cipher`) broadened from `FileNotFoundError` only to
  all `OSError` subclasses: `PermissionError`, `IsADirectoryError`,
  and `BrokenPipeError` now produce clean stderr messages with
  appropriate exit codes instead of Python tracebacks.
- The "Other tools in this package:" enumerations in `thd75-extract`,
  `thd75-extract-voice`, `thd75-extract-images`, and
  `thd75-serial-cipher` updated to list all seven shipped commands
  (previously stale at the v0.1.0 set of four).

## [0.1.0] - 2026-05-06

### Added

- `thd75-extract` CLI: extracts the 7 firmware sections from the official
  Kenwood TH-D75 updater `.exe` (FIRMWARE, IMAGE_DATA, DATA_00E0, DATA_0160,
  FONT_DATA, CHECKBYTES, FINAL_ZZZ).
- `thd75-extract-voice` CLI: extracts the 749-prompt voice database as 8 kHz
  mono WAV files (327 English, 356 Japanese, 66 Chinese).
- `thd75-extract-images` CLI: extracts 862 PNG images from the IMAGE_DATA
  section.
- `thd75-serial-cipher` CLI: encrypt/decrypt/selftest subcommands for the
  USB serial transfer cipher used during firmware updates.
- Library API: `thd75_fw.serial_cipher`, `thd75_fw.file_cipher`,
  `thd75_fw.intel_hex`, `thd75_fw.sections`, `thd75_fw.voice`,
  `thd75_fw.images`, `thd75_fw.resource`. All modules ship with `py.typed`;
  pyright/mypy strict clean.
- Two independent ciphers, implemented from scratch from decompiled
  `THD75_Updater_E.exe` v1.03.000: a file-storage cipher (rolling-key XOR
  + alternating inversion, key=39, step=39, continuous across all lines,
  producing Intel HEX records) and a serial-transfer cipher (256-byte
  substitution + XOR + 3-bit rotation, key=0x75, passthrough at key=0).
- 256-byte substitution table validated as a permutation at construction.
- Round-trip self-test (`thd75-serial-cipher selftest`) covering all 256
  byte values.
- GitHub Actions release workflow using PyPI trusted publishing (OIDC).
- `loaders/ida_thd75.py` and `loaders/ghidra_thd75.py`: drop-in setup
  scripts for IDA Pro and Ghidra that auto-configure ARM processor, segment
  permissions, exception-vector annotations, and rebase to the flash
  address parsed from the filename.
- `docs/FORMAT.md`: consolidated reference for cipher algorithms, section
  layout, OMAP-L138 memory map, and voice/image database structures.

[Unreleased]: https://github.com/swiftraccoon/thd75-fw/compare/v0.3.2...HEAD
[0.3.2]: https://github.com/swiftraccoon/thd75-fw/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/swiftraccoon/thd75-fw/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/swiftraccoon/thd75-fw/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/swiftraccoon/thd75-fw/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/swiftraccoon/thd75-fw/releases/tag/v0.1.0
