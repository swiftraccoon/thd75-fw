# Firmware development and capture tools

[Project](../README.md) · [Patch catalog](../src/thd75_fw/patches/README.md) ·
[Flashing and recovery](../docs/FLASHING.md)

This directory contains the retained bare-metal Rust dumper, its static audit,
and the Python host capture tool. These are repository-checkout tools; they are
not installed by `pip install thd75-fw`.

| Task | Guide |
| --- | --- |
| Build and audit the Rust payload offline | [Building](#building) and [hardware status](#hardware-status-no-go) below |
| Check or capture low NOR using an existing supported firmware artifact | [Host capture](CAPTURE.md) |
| Build or implement a host for the Azimuth automation overlay | [Azimuth protocol and build reference](RADIO_AUTOMATION.md) |
| Choose a firmware patch or inspect its compatibility | [Patch catalog](../src/thd75_fw/patches/README.md) |

## Rust workspace

The payload targets the TH-D75's OMAP-L138 ARM926EJ-S. Both crates use
`armv5te-none-eabi`, a Rust Tier-3 target. The nightly toolchain pinned in
[`rust-toolchain.toml`](rust-toolchain.toml) provides `rust-src` for
`build-std = ["core"]` and `llvm-tools-preview` for `llvm-objcopy`. The
workspace declares Rust 1.99 as its minimum.

| Crate | Role |
| --- | --- |
| [`dumper-omap`](dumper-omap/) | Defines SoC registers and confines unsafe volatile accesses to two functions in [`registers.rs`](dumper-omap/src/registers.rs). |
| [`dumper`](dumper/) | Streams NOR bytes in safe Rust. Startup assembly and header metadata placement have local lint exceptions. |

## Building

Use a repository checkout with Rust installed through rustup, Make, and Python
3.10 or newer. Put the rustup-managed `cargo` and `rustc` on `PATH` so the
local toolchain pin takes effect. The Makefile uses the repository's
`.venv/bin/python` when present and otherwise uses `python3`. From the root,
run `make check-firmware` for the Rust checks and static audit. To run the
individual steps including the Python capture tests, use the following setup.

```bash
uv sync --locked --group dev
cd firmware
rustup toolchain install --no-self-update  # read the pinned nightly and components
make            # release build + llvm-objcopy → target/.../dumper.bin
make lint       # strict clippy, rustdoc, and rustfmt checks
make test       # Rust host tests, Python audit and capture-tool tests
make audit      # inspect the built ELF and .bin for layout drift
make help       # list targets
```

For descriptor and packet inspection without a serial connection, from the
repository root:

```bash
thd75-flash --dry-run --raw firmware/target/armv5te-none-eabi/release/dumper.bin \
  --flash-addr 0x00200000 --complete-code 0x1DB0
```

## Hardware status: no-go

Do not flash the current `dumper.bin`. Its return transport is a legacy physical
UART backend, and raw hardware writes are disabled by `thd75-flash`.

| Gate | Current evidence |
| --- | --- |
| Data source | Reads the selected EMIFA-mapped NOR window. |
| USB-C transport | No USB controller, PHY, endpoint, descriptor, or CDC initialization exists. |
| UART0 route | Service manual: main MPU ↔ sub MPU. |
| UART1 route | Service manual: GPS AI2. |
| UART2 route | Service manual: Bluetooth HCI, not an external serial dump endpoint. |
| Boot image | The [2026-12-13 observations](CAPTURE.md#capture-evidence) satisfy the static conditions. The radio was already in FLDM programming mode. The inputs at the boot decision, raw I2C0 probe response and custom payload acceptance remain unverified. |

A passing `make audit` proves static layout consistency. It does not establish
that the radio will boot the payload or enumerate USB. Any future native USB
implementation belongs in this payload's transport backend and needs separate
artifact and transport qualification before hardware use.

The Python capture routes use supported stock or patched main firmware and have
their own [prerequisites and evidence](CAPTURE.md). Their status does not clear
the Rust payload for flashing. See the [flashing guide](../docs/FLASHING.md) for
the real-write policy and [stock recovery](../docs/FLASHING.md#stock-recovery).

## Dump regions

If an allowed transport is implemented, the compile-time selection in
[`dumper/src/main.rs`](dumper/src/main.rs) controls the source bytes:

- `LowNorCandidate`: CPU window `0x6000_0000..0x6020_0000` (2 MiB), the
  default low-NOR region excluded from normal main-firmware updates. This region
  has been captured through the separate normal-GM route; see
  [capture evidence](CAPTURE.md#capture-evidence) for known slot boundaries.
- `FullNor`: CPU window `0x6000_0000..0x6200_0000` (32 MiB).
- `Custom { start, len }` selects an absolute CPU address and byte count.
  The stream honors unaligned starts and stops at the end of NOR.

## Architecture and audit limits

The candidate boot-image layout draws on related TH-D74 analysis, but captured
D75 Boot Program V1.01.00 establishes stage-0 semantics. D75-specific byte
positions are verified against official V1.03 update resources: vectors at
`0x00`, FINAL_ZZZ at `0x40`, CHECKBYTES `B0 1D` at `0x62`, metadata/name at
`0x80`, version string at `0xA0`, descriptors at `0xC0` and `0xE0`, erased
padding through `0x1FF`, and code beginning at `0x200`. The shared
[`linker.ld`](linker.ld) places this 512-byte header at the start of the image
and asserts its size. Stage 0 compares the
exact 32-byte FINAL_ZZZ at `0x60200040`; USB1 `0x1E26048` bit0 is required,
while `0x1E26020` bit7 bypasses the I2C probe compare. It reads descriptor
fields `0xC8` and `0xD0`, copies `0x300000` bytes from `0x60200000`
to DDR `0xC0000000`, and branches there; the invalid FLDM path copies `0x40000`
bytes from `0x60020000` to `0xC0000000`. A DDR memory test in `boot_init`
precedes the gate; failure prints `INIT ERROR` and loops. The Boot Program slot
header itself carries `V1.01.00` at `0x40` and code at `0x100`. The second
descriptor, CHECKBYTES, metadata at `0x80`, and version string at `0xA0` are not
consumed by stage 0, and captured FLDM loader stage 1 has no CHECKBYTES
reference or validation.
Custom payload acceptance remains open pending hardware boot and USB-enumeration
verification.

Both crates deny unsafe code. Local `#[expect]` attributes explain the
[volatile register operations](dumper-omap/src/registers.rs),
[startup assembly](dumper/src/start.rs) and
[header metadata placement](dumper/src/header.rs). `NorWord` clamps and aligns
NOR accesses, and `UartRegister` derives fixed UART register addresses below
the NOR window. The post-build scan inventories NOR constants. Determining how
the CPU uses each address still requires instruction review.

See the [format and memory-map reference](../docs/FORMAT.md), the
[prior-work references](../docs/FORMAT.md#references-and-prior-work), and the
[`flash` Python package](../src/thd75_fw/flash/) for the updater protocol.
