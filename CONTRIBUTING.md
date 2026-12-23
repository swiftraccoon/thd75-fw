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
| `make check-emulator` | Formatting, all-target and all-feature Clippy, nextest, doctests including the GUI README, private-item rustdoc and isolated per-crate checks for the library, CLI and GUI |
| `make check-firmware` | ARM formatting, Clippy, private-item rustdoc, host tests, cross-build and [static image audit](firmware/README.md#architecture-and-audit-limits) |
| `make check-policy` | Script lint and tests, ShellCheck, toolchain and MSRV pins, unsafe boundary, punctuation, repo-wide Taplo, locked and fresh lockfiles, audit, deny, machete and license checks |
| `make check-rust` | Both Rust workspaces |
| `make check-gate` | `check-policy` and `check-rust` |
| `make check` | All of the above |

`make help` and `make check-python` require only Make and Python. Rust targets
check for `rustup` and the pinned toolchain and fail with a clear error when
missing. `./lint.sh` runs `make check`. The gate requires `cargo-nextest`,
`cargo-audit`, `cargo-deny`, `cargo-machete`, `shellcheck` and `taplo`. A
missing tool fails the gate. `cargo audit` always runs with `--no-fetch`. Set
`AUDIT_DB` to a local advisory database path when the default database is not
populated. For an offline run, set `CARGO_NET_OFFLINE=true` and use a populated
Cargo cache. The policy gate reads files from `git ls-files -z --cached
--others --exclude-standard`, so ignored local files are excluded.

The [CI workflow](.github/workflows/ci.yml) checks the Python version matrix,
runs the emulator checks on Ubuntu, macOS and Windows, runs isolated per-crate
checks on all three platforms, checks the emulator MSRV, runs the standards
gate and builds the ARM firmware. For changes to emulation, the
[stock checks](emulator/README.md#verification) exercise real V1.03
instructions with modeled peripherals. For full-size Python integration tests,
follow the [test notes](docs/USAGE.md#development-tests). These checks require
no connection to a radio.

## Rust

Run Cargo inside the affected workspace. The [emulator](emulator/rust-toolchain.toml)
pins Rust 1.99.1 with `clippy`, `rustfmt` and `llvm-tools-preview` for
development while declaring Rust 1.99 as its minimum supported compiler. The
[ARM workspace](firmware/rust-toolchain.toml) pins `nightly-2026-11-08` with
`rust-src`, `llvm-tools-preview`, `clippy` and `rustfmt` to rebuild `core` for
`armv5te-none-eabi`. Its declared minimum is Rust 1.99. Host tests use Rust
1.99.1 from the repository root without the ARM target configuration. They
exercise pure logic and synthetic streams without accessing hardware registers.
Hardware examples compile with `no_run`. The emulator check also runs the GUI
README doctest with rustdoc because `cargo test --doc` skips binary crates.

Pin the toolchain for every Cargo invocation. The Make targets prepend the
pinned toolchain `bin` directory to `PATH` so another installed Cargo or Clippy
cannot override the workspace toolchain. The ARM Makefile uses its active
nightly toolchain for the ARM build and Rust 1.99.1 for host tests.

Follow [RUST_STANDARDS.md](RUST_STANDARDS.md) and [AGENTS.md](AGENTS.md), which
adopt the Rust Style Guide, applicable Rust API Guidelines and selected Google
additions. Use validated types for user choices, checked conversions at format
boundaries and fallible access for variable-length inputs. State the units and
bounds of addresses, offsets and lengths. Keep ownership of session state
explicit. Commit both Cargo lockfiles with intentional dependency changes.
Review new direct dependencies, their enabled features, native requirements and
effect on the minimum supported compiler.

Every crate inherits the lint tables in its workspace manifest. Keep the
[emulator](emulator/Cargo.toml) and [firmware](firmware/Cargo.toml) policies
aligned. Both deny Clippy's all, pedantic, nursery and cargo groups and require
public documentation. The emulator forbids unsafe code. The ARM workspace
denies it with narrowly scoped exceptions for startup assembly, header
placement and volatile I/O. Explain each exception with
`#[expect(..., reason = "...")]` and document the invariant at each unsafe
operation. Resolve stale expectations when Clippy reports them. The unsafe
audit in `scripts/check_gate.rs` checks exact ARM paths, token counts, symbols
and reasons, including conditional `cfg_attr` expectations, and rejects
unlisted uses, stale allowlist entries and any emulator unsafe token.

Dependency policy lives in [deny.toml](deny.toml). Duplicate version skips name
a whole release line and carry a removal trigger. The three emulator crates
carry `GPL-3.0-only` through per-package license exceptions and the firmware
crates carry `GPL-2.0-or-later`. `make check-licenses` verifies the pinned
Unicorn packages, project licenses and `publish = false` flags. `make
check-emulator-distribution` reports the linked-emulator distribution block and
exits non-zero while it is unresolved. The gate resolves a fresh lockfile in a
temporary workspace built from versioned manifests and entry files, then checks
audit, deny, sources, bans and license policy against it without changing the
tracked lockfiles.

Tests return `Result<(), Box<dyn std::error::Error>>` and use `?`.
`.unwrap()`, `.expect()` and `panic!` are not used in tests. Use validated
constructors and meaningful assertions.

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
- Keep one scope statement per module or README section. Do not repeat
  "does not prove" or "does not establish" clauses per item.
- No em dashes (U+2014) in committed prose. Choose punctuation per sentence.
  Do not mechanically replace with hyphens. Never use bulk text replacement on
  source or prose. Read each file and edit it individually.
- Preserve the exact source tree used for a qualification trace. Even
  comment changes can affect the [source fingerprint](docs/FLASHING.md#share-a-qualification-result-without-the-trace).
- Review the diff and run `git diff --check`. Document user-visible changes
  under [Unreleased](CHANGELOG.md#unreleased) and state which optional
  checks ran. A passing offline audit cannot qualify an installation.
- Commit locally as work completes. Never push until instructed. Sign every
  commit. Use Conventional Commits with a type and optional scope, followed by
  a lowercase description, for example `feat(emulator): add receiver audio
  routing`, `refactor(firmware): consolidate boot metadata` or `chore: pin the
  Rust toolchains`. Group related implementation, tests and documentation into
  one commit per independently reviewable area, and keep unrelated topics
  separate. Stage explicit paths, do not add `Co-Authored-By` lines and do not
  reference gitignored paths such as extracted sections or recovery images.

## CI

The workflow runs these jobs:

- `emulator` checks formatting, all-target and all-feature Clippy, nextest,
  doctests including the GUI README, and private-item rustdoc on Ubuntu, macOS
  and Windows.
- `emulator-isolated` runs Clippy and tests for each emulator crate from its own
  directory with `--no-default-features` on Ubuntu, macOS and Windows.
- `emulator-msrv` checks emulator targets and firmware host targets on Rust
  1.99.
- `gate` runs `make check-policy`, including script lint and tests, ShellCheck,
  the unsafe and punctuation audits, repo-wide Taplo, locked and fresh lockfile
  checks, audit, deny, machete and license checks. CI fetches dependencies
  before the gate.
- `firmware` builds the ARM workspace with `nightly-2026-11-08`, runs host
  tests with Rust 1.99.1 and runs the static image audit.
- `package` builds the wheel and sdist, runs twine and the same pure-Python
  distribution guard as release.
- `lint`, `typecheck`, `test` and `coverage` cover the Python package and
  firmware tool tests.

A green local gate does not prove a fresh lockfile or remote CI. Run
`make check-policy` after dependency changes and verify the remote checks after
pushing.
