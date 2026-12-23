# Run Cargo inside each workspace so rustup and Cargo read its local configuration.
PYTHON ?= $(if $(wildcard .venv/bin/python),.venv/bin/python,python3)
RUSTUP ?= rustup
SHELLCHECK ?= shellcheck
HOST_TOOLCHAIN ?= 1.99.1
HOST_SYSROOT = $(shell $(RUSTUP) run $(HOST_TOOLCHAIN) rustc --print sysroot 2>/dev/null)
HOST_ENV = PATH="$(HOST_SYSROOT)/bin:$$PATH"
EXE := $(if $(filter Windows_NT,$(OS)),.exe,)
EMULATOR_TARGET_DIR := $(CURDIR)/emulator/target
GATE_SRC := scripts/check_gate.rs
GATE_BIN := target/check_gate$(EXE)
GATE_TEST_BIN := target/check_gate_tests$(EXE)
CHECK_LICENSES_BIN := target/check-licenses$(EXE)
CHECK_LICENSES_TEST_BIN := target/check-licenses-tests$(EXE)
DIST_SRC := scripts/check_dist.rs
DIST_BIN := target/check_dist$(EXE)
DIST_TEST_BIN := target/check_dist_tests$(EXE)
AUDIT_DB ?=
AUDIT_DB_ARG = $(if $(AUDIT_DB),--db "$(AUDIT_DB)",)
GATE_LINTS = -D warnings \
	-D elided_lifetimes_in_paths -D let_underscore_drop \
	-D missing_debug_implementations -D missing_docs -D non_ascii_idents \
	-D single_use_lifetimes -D trivial_casts -D trivial_numeric_casts \
	-D unreachable_pub -D unsafe_code -D unused_crate_dependencies \
	-D unused_import_braces -D unused_qualifications -D unused_results \
	-D clippy::all -D clippy::cargo -D clippy::pedantic -D clippy::nursery \
	-D clippy::expect_used -D clippy::indexing_slicing \
	-D clippy::missing_assert_message -D clippy::missing_const_for_fn \
	-D clippy::panic -D clippy::undocumented_unsafe_blocks -D clippy::unwrap_used \
	-D clippy::allow_attributes -D clippy::allow_attributes_without_reason \
	-D clippy::dbg_macro -D clippy::format_push_string -D clippy::infinite_loop \
	-D clippy::mem_forget -D clippy::todo -D clippy::unimplemented \
	-A clippy::module_name_repetitions -A clippy::multiple_crate_versions \
	-A clippy::redundant_pub_crate \
	-D rustdoc::bare_urls -D rustdoc::broken_intra_doc_links \
	-D rustdoc::invalid_codeblock_attributes -D rustdoc::missing_crate_level_docs \
	-D rustdoc::private_intra_doc_links -D rustdoc::unescaped_backticks

.PHONY: help test lint typecheck check check-python check-rust check-emulator check-firmware \
	check-policy check-gate check-scripts gate-lint gate-test gate-fmt check-config \
	check-unsafe check-punctuation check-toml check-locks check-audit check-deny check-machete \
	check-licenses check-emulator-distribution license-lint license-test license-fmt check-dist-script \
	check-shell require-rustup require-shellcheck

help:
	@echo "  check           Run all Python, Rust and policy checks without radio access"
	@echo "  check-python    Run lint, typecheck and test"
	@echo "  check-rust      Check the emulator and bare-metal firmware"
	@echo "  check-emulator  Check the desktop workspace with synthetic inputs"
	@echo "  check-firmware  Check and audit the ARM build and test host calculations"
	@echo "  check-policy    Run script, ShellCheck, unsafe, punctuation, TOML, lock, audit, deny, machete and license checks"
	@echo "  check-gate      Run check-policy and check-rust"
	@echo "  test            Run pytest and the firmware tool tests"
	@echo "  lint            Run Ruff formatting and lint checks"
	@echo "  typecheck       Run strict mypy and Pyright checks"

require-rustup:
	@command -v $(RUSTUP) >/dev/null 2>&1 || { echo "error: rustup is required for Rust checks" >&2; exit 1; }
	@test -n "$(HOST_SYSROOT)" || { echo "error: Rust toolchain $(HOST_TOOLCHAIN) is not installed" >&2; exit 1; }

require-shellcheck:
	@command -v $(SHELLCHECK) >/dev/null 2>&1 || { echo "error: shellcheck is required for shell script checks" >&2; exit 1; }

check-shell: require-shellcheck
	@test -f lint.sh || { echo "error: lint.sh is missing" >&2; exit 1; }
	@list=$$(mktemp) || exit $$?; \
	trap 'rm -f "$$list"' EXIT HUP INT TERM; \
	git ls-files -z --cached --others --exclude-standard -- '*.sh' > "$$list" || exit $$?; \
	xargs -0 -r $(SHELLCHECK) -- < "$$list"

test:
	$(PYTHON) -m pytest tests/
	PYTHONPATH=firmware $(PYTHON) -m unittest discover -s firmware/tests -p 'test_*.py'

lint:
	$(PYTHON) -m ruff format --check src tests scripts firmware loaders typings
	$(PYTHON) -m ruff check src tests scripts firmware loaders typings

typecheck:
	$(PYTHON) -m mypy
	$(PYTHON) -m pyright --pythonpath $(PYTHON)

check-python: lint typecheck test

check-emulator: require-rustup
	cd emulator && CARGO_TARGET_DIR="$(EMULATOR_TARGET_DIR)" $(HOST_ENV) cargo fmt --all -- --check
	cd emulator && CARGO_TARGET_DIR="$(EMULATOR_TARGET_DIR)" $(HOST_ENV) cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
	cd emulator && CARGO_TARGET_DIR="$(EMULATOR_TARGET_DIR)" $(HOST_ENV) cargo nextest run --workspace --all-targets --all-features --locked
	cd emulator && CARGO_TARGET_DIR="$(EMULATOR_TARGET_DIR)" $(HOST_ENV) cargo test --doc --workspace --all-features --locked
	$(HOST_ENV) rustdoc --edition 2024 --test emulator/thd75-emu-gui/README.md
	cd emulator && CARGO_TARGET_DIR="$(EMULATOR_TARGET_DIR)" RUSTDOCFLAGS="-D warnings" $(HOST_ENV) cargo doc --workspace --no-deps --document-private-items --all-features --locked
	for crate in thd75-emu thd75-emu-cli thd75-emu-gui; do \
		(cd emulator/$$crate && CARGO_TARGET_DIR="$(EMULATOR_TARGET_DIR)" $(HOST_ENV) cargo clippy --all-targets --no-default-features --locked -- -D warnings) || exit 1; \
		(cd emulator/$$crate && CARGO_TARGET_DIR="$(EMULATOR_TARGET_DIR)" $(HOST_ENV) cargo test --no-default-features --locked --all-targets) || exit 1; \
	done

check-firmware: require-rustup
	$(MAKE) -C firmware lint host-test audit PYTHON="$(if $(findstring /,$(PYTHON)),$(abspath $(PYTHON)),$(PYTHON))"

check-rust: require-rustup check-emulator check-firmware

$(GATE_BIN): require-rustup $(GATE_SRC)
	@mkdir -p target
	cd emulator && $(HOST_ENV) clippy-driver --edition 2024 --crate-name check_gate $(GATE_LINTS) ../$(GATE_SRC) -o ../$(GATE_BIN)

$(GATE_TEST_BIN): require-rustup $(GATE_SRC)
	@mkdir -p target
	cd emulator && $(HOST_ENV) clippy-driver --edition 2024 --test --crate-name check_gate $(GATE_LINTS) ../$(GATE_SRC) -o ../$(GATE_TEST_BIN)

gate-lint: $(GATE_BIN)

gate-test: $(GATE_TEST_BIN)
	$(GATE_TEST_BIN)

gate-fmt: require-rustup
	$(HOST_ENV) rustfmt --edition 2024 --config skip_children=true --check $(GATE_SRC)

$(CHECK_LICENSES_BIN): require-rustup scripts/check_licenses.rs
	@mkdir -p target
	cd emulator && $(HOST_ENV) clippy-driver --edition 2024 --crate-name check_licenses $(GATE_LINTS) ../scripts/check_licenses.rs -o ../$(CHECK_LICENSES_BIN)

$(CHECK_LICENSES_TEST_BIN): require-rustup scripts/check_licenses.rs
	@mkdir -p target
	cd emulator && $(HOST_ENV) clippy-driver --edition 2024 --test --crate-name check_licenses $(GATE_LINTS) ../scripts/check_licenses.rs -o ../$(CHECK_LICENSES_TEST_BIN)

license-lint: $(CHECK_LICENSES_BIN)

license-test: $(CHECK_LICENSES_TEST_BIN)
	$(CHECK_LICENSES_TEST_BIN)

license-fmt: require-rustup
	$(HOST_ENV) rustfmt --edition 2024 --config skip_children=true --check scripts/check_licenses.rs

check-licenses: $(CHECK_LICENSES_BIN)
	$(HOST_ENV) $(CHECK_LICENSES_BIN) source .

check-emulator-distribution: $(CHECK_LICENSES_BIN)
	$(HOST_ENV) $(CHECK_LICENSES_BIN) distribution .

check-scripts: gate-lint gate-test gate-fmt license-lint license-test license-fmt check-dist-script

$(DIST_BIN): require-rustup $(DIST_SRC)
	@mkdir -p target
	cd emulator && $(HOST_ENV) clippy-driver --edition 2024 --crate-name check_dist $(GATE_LINTS) ../$(DIST_SRC) -o ../$(DIST_BIN)

$(DIST_TEST_BIN): require-rustup $(DIST_SRC)
	@mkdir -p target
	cd emulator && $(HOST_ENV) clippy-driver --edition 2024 --test --crate-name check_dist $(GATE_LINTS) ../$(DIST_SRC) -o ../$(DIST_TEST_BIN)

check-dist-script: $(DIST_BIN) $(DIST_TEST_BIN)
	$(DIST_TEST_BIN)
	$(HOST_ENV) rustfmt --edition 2024 --config skip_children=true --check $(DIST_SRC)

check-config: $(GATE_BIN)
	$(GATE_BIN) config

check-unsafe: $(GATE_BIN)
	$(GATE_BIN) unsafe

check-punctuation: $(GATE_BIN)
	$(GATE_BIN) punctuation

check-toml: $(GATE_BIN)
	$(GATE_BIN) toml

check-locks: $(GATE_BIN) $(CHECK_LICENSES_BIN)
	CHECK_LICENSES_BIN="$(abspath $(CHECK_LICENSES_BIN))" $(HOST_ENV) $(GATE_BIN) locks

check-audit: require-rustup
	$(HOST_ENV) cargo audit --no-fetch --deny warnings $(AUDIT_DB_ARG) --file emulator/Cargo.lock
	$(HOST_ENV) cargo audit --no-fetch --deny warnings $(AUDIT_DB_ARG) --file firmware/Cargo.lock

check-deny: require-rustup
	$(HOST_ENV) cargo deny --locked --config deny.toml --manifest-path emulator/Cargo.toml check
	$(HOST_ENV) cargo deny --locked --config deny.toml --manifest-path firmware/Cargo.toml check

check-machete: require-rustup
	$(HOST_ENV) cargo machete --skip-target-dir .

check-policy: require-rustup check-scripts check-config check-unsafe check-punctuation check-toml check-locks check-audit check-deny check-machete check-licenses check-shell

check-gate: check-policy check-rust
check: check-python check-gate
