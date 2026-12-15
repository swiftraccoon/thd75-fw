# Contributing

Keep the project usable offline. Supply stock firmware locally for integration
tests. Exclude updater files, extracted sections, saved frames, device logs
and private notes from commits. Report firmware versions, expected behavior
and reproducible checks with synthetic inputs where possible.

## Local checks

Use Python 3.10 or newer, uv, Make and the rustup proxies on your PATH.
Install the [native emulator dependencies](emulator/README.md#start-the-desktop-app)
before the full build. Run these commands from the repository root.

```sh
uv sync --locked --group dev
make check
```

| Command | Coverage |
| --- | --- |
| `make check-python` | Ruff formatting and lint, strict mypy and Pyright, pytest, firmware tool tests |
| `make check-emulator` | Formatting, all-target Clippy, synthetic tests, doctests and private-item rustdoc for the library, CLI and GUI |
| `make check-firmware` | ARM formatting, Clippy, private-item rustdoc, host tests, cross-build and [static image audit](firmware/README.md#architecture-and-audit-limits) |
| `make check-rust` | Both Rust workspaces |
| `make check` | All of the above |

The [CI workflow](.github/workflows/ci.yml) also checks the Python version
matrix and compiles all emulator targets on the minimum supported Rust
version. For changes to emulation, the [stock checks](emulator/README.md#verification)
exercise real V1.03 instructions with modeled peripherals. For full-size
Python integration tests, follow the [test notes](docs/USAGE.md#development-tests).
These checks require no connection to a radio.

## Rust

Run Cargo inside the affected workspace. The [emulator](emulator/rust-toolchain.toml)
pins Rust 1.99.1 for development while supporting Rust 1.95. The
[ARM workspace](firmware/rust-toolchain.toml) pins a nightly toolchain
to rebuild `core` for `armv5te-none-eabi`. Host tests use that same nightly
without the ARM target configuration. They exercise pure logic and
synthetic streams without accessing hardware registers. Hardware examples
compile with `no_run`.

Follow the Rust Style Guide and applicable Rust API Guidelines. Use
validated types for user choices, checked conversions at format boundaries
and fallible access for variable-length inputs. State the units and bounds
of addresses, offsets and lengths. Keep ownership of session state explicit.
Commit both Cargo lockfiles with intentional dependency changes. Review
new direct dependencies, their enabled features, native requirements and
effect on the minimum supported compiler.

Every crate inherits the lint tables in its workspace manifest. Keep the
[emulator](emulator/Cargo.toml) and [firmware](firmware/Cargo.toml) policies
aligned. Both deny Clippy's all, pedantic, nursery and cargo groups and
require public documentation. The emulator forbids unsafe code. The ARM
workspace denies it with narrowly scoped exceptions for startup assembly,
linker placement, the entry symbol and volatile I/O. Explain each exception
with `#[expect(..., reason = "...")]` and document the invariant at each
unsafe operation. Resolve stale expectations when Clippy reports them.

## Documentation and review

- Explain inputs, outputs, state changes and failure conditions in public
  rustdoc and Python docstrings. State what persists after partial progress,
  including files, settings or protocol state. Cover nontrivial APIs with
  an executable example or a link to a shared example.
- Use comments to explain why an address, byte order, timing assumption or
  validation step matters. Keep the check beside the code it constrains.
  For Python, retain strict annotations and document any local lint exception.
- Distinguish observed hardware behavior, static analysis and modeled inputs.
  Record the firmware revision and point to a test or source when a finding
  changes. Update the existing topic guide and any conflicting examples.
- Preserve the exact source tree used for a qualification trace. Even
  comment changes can affect the [source fingerprint](docs/FLASHING.md#share-a-qualification-result-without-the-trace).
- Review the diff and run `git diff --check`. Document user-visible changes
  under [Unreleased](CHANGELOG.md#unreleased) and state which optional
  checks ran. A passing offline audit cannot qualify an installation.
