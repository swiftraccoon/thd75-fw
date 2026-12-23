# Repository instructions

## Standard

- Follow [RUST_STANDARDS.md](RUST_STANDARDS.md) and [CONTRIBUTING.md](CONTRIBUTING.md).
- Keep contracts in rustdoc and READMEs. State inputs, units, bounds, errors,
  partial state and cleanup behavior.
- Every committed claim must be checked against code, tests or the named
  firmware and interface. Mark unverified behavior as unverified.
- Prose is plain and factual. Avoid hype, marketing, superlatives and filler.

## Toolchains and commands

- The emulator workspace pins Rust 1.99.1 with `clippy`, `rustfmt` and
  `llvm-tools-preview`. Its minimum supported compiler is Rust 1.99.
- The ARM workspace pins `nightly-2026-11-08` with `rust-src`,
  `llvm-tools-preview`, `clippy` and `rustfmt`. Its minimum supported compiler
  is Rust 1.99. Host tests use Rust 1.99.1 from the repository root.
- Pin the toolchain for every Cargo invocation. Prefer the Make targets, which
  prepend the pinned toolchain `bin` directory to `PATH`.
- The gate requires `rustup` with the pinned toolchains, `cargo-nextest`,
  `cargo-audit`, `cargo-deny`, `cargo-machete`, `shellcheck` and `taplo`. A
  missing tool fails the gate.
- Run `make check` on the completed tree. Use `make check-policy`,
  `make check-emulator`, `make check-firmware` or `make check-python` for
  focused work. `./lint.sh` is the full-gate wrapper. `make help` and
  `make check-python` require only Make and Python.
- For a local audit database, set `AUDIT_DB` to its path. The gate runs
  `cargo audit --no-fetch`.

## Rust and manifest policy

- Run Cargo inside the affected workspace. Both lockfiles are tracked. Keep
  intentional dependency changes in the lockfile and verify a fresh resolution.
- Every crate inherits the workspace lint tables. Keep the emulator and
  firmware policies aligned. Both deny Clippy's all, pedantic, nursery and
  cargo groups and require public documentation.
- The emulator forbids unsafe code. The ARM workspace denies it with narrow
  per-item expectations for startup assembly, header placement and volatile
  I/O. Each exception needs `#[expect(..., reason = "...")]` and a documented
  invariant. The unsafe audit in `scripts/check_gate.rs` checks exact paths,
  token counts, symbols and reasons, including conditional `cfg_attr`
  expectations, and rejects any emulator unsafe token.
- Never weaken a lint. Use `#[expect(<lint>, reason = "...")]` instead of
  `#[allow(...)]`. Resolve stale expectations when Clippy reports them.
- Use validated types for user choices, checked conversions at format
  boundaries and fallible access for variable-length inputs. State units and
  bounds of addresses, offsets and lengths.
- Tests return `Result<(), Box<dyn std::error::Error>>` and use `?`.
  `.unwrap()`, `.expect()` and `panic!` are not used in tests.
- Dependency policy lives in `deny.toml`. Duplicate version skips name a whole
  release line and carry a removal trigger. The three emulator crates carry
  `GPL-3.0-only` through per-package exceptions, the firmware crates carry
  `GPL-2.0-or-later`, and the pinned Unicorn packages carry narrow `GPL-2.0`
  exceptions.

## Documentation and review

- One scope statement per module or README section. Do not repeat "does not
  prove" or "does not establish" clauses per item.
- Public rustdoc states error triggers, partial state and cleanup behavior.
  Cover nontrivial APIs with an executable example or a link to a shared
  example.
- Comments explain why an address, byte order, timing assumption or validation
  step matters. Keep the check beside the code it constrains.
- Distinguish observed hardware behavior, static analysis and modeled inputs.
  Record the firmware revision and point to a test or source when a finding
  changes.
- No em dashes (U+2014) in committed prose. Choose punctuation per sentence.
  Never use bulk text replacement on source or prose. Edit each file
  individually.
- Review the diff and run `git diff --check`. Document user-visible changes
  under `CHANGELOG.md` Unreleased.

## File naming

- `AGENTS.md` is the tracked, tool-neutral instruction file.
- `CLAUDE.md` beside it holds only `@AGENTS.md`, the import Claude Code reads.
