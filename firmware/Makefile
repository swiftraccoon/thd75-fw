# Offline build and audit of the experimental ARM payload.

CARGO         ?= cargo
PYTHON        ?= $(if $(wildcard ../.venv/bin/python),../.venv/bin/python,python3)
RUSTDOCFLAGS  := -D warnings
# Keep build outputs inside this workspace even when CARGO_TARGET_DIR is inherited.
export CARGO_TARGET_DIR := $(CURDIR)/target

RUSTUP         ?= rustup
HOST_TOOLCHAIN ?= 1.99.1
HOST_SYSROOT   = $(shell $(RUSTUP) run $(HOST_TOOLCHAIN) rustc --print sysroot 2>/dev/null)
HOST_ENV       = PATH="$(HOST_SYSROOT)/bin:$$PATH"

TOOLCHAIN      = $(shell $(RUSTUP) show active-toolchain 2>/dev/null | cut -d ' ' -f1)
ARM_SYSROOT    = $(shell $(RUSTUP) run $(TOOLCHAIN) rustc --print sysroot 2>/dev/null)
ARM_ENV        = PATH="$(ARM_SYSROOT)/bin:$$PATH"
LLVM_OBJCOPY   = $(shell $(RUSTUP) run $(TOOLCHAIN) rustc --print target-libdir 2>/dev/null)/../bin/llvm-objcopy

TARGET        := armv5te-none-eabi
TARGET_DIR    := $(CARGO_TARGET_DIR)/$(TARGET)/release
ELF           := $(TARGET_DIR)/dumper
BIN           := $(TARGET_DIR)/dumper.bin

.PHONY: all build bin lint clippy doc fmt fmt-check test host-test audit clean help require-rustup

all: bin  ## build + strip (default target)

require-rustup:
	@command -v $(RUSTUP) >/dev/null 2>&1 || { echo "error: rustup is required for firmware Rust checks" >&2; exit 1; }
	@test -n "$(HOST_SYSROOT)" || { echo "error: Rust toolchain $(HOST_TOOLCHAIN) is not installed" >&2; exit 1; }
	@test -n "$(TOOLCHAIN)" || { echo "error: no active Rust toolchain in firmware/" >&2; exit 1; }
	@test -n "$(ARM_SYSROOT)" || { echo "error: Rust toolchain $(TOOLCHAIN) is not installed" >&2; exit 1; }

build: require-rustup  ## cargo build --release
	$(ARM_ENV) $(CARGO) build --workspace --locked --release

bin: build  ## strip the linked ELF to a flat .bin for inspection
	@if [ ! -x "$(LLVM_OBJCOPY)" ]; then \
	    echo "error: run rustup component add llvm-tools-preview in firmware/" >&2; \
	    exit 1; \
	fi
	"$(LLVM_OBJCOPY)" -O binary $(ELF) $(BIN)
	@printf "%s: %d bytes\n" "$(BIN)" "$$(wc -c < $(BIN))"

clippy: require-rustup  ## strict clippy (deny warnings)
	$(ARM_ENV) $(CARGO) clippy --workspace --locked --release -- -D warnings

doc: require-rustup  ## strict cargo doc (warnings are errors)
	RUSTDOCFLAGS="$(RUSTDOCFLAGS)" $(ARM_ENV) $(CARGO) doc --workspace --locked --no-deps --document-private-items

fmt: require-rustup  ## apply rustfmt with the host toolchain
	cd .. && $(HOST_ENV) $(CARGO) fmt --manifest-path firmware/Cargo.toml --all

fmt-check: require-rustup  ## verify rustfmt with the host toolchain
	cd .. && $(HOST_ENV) $(CARGO) fmt --manifest-path firmware/Cargo.toml --all -- --check

lint: clippy doc fmt-check  ## full lint gate (clippy + doc + fmt-check)
	@echo "lint: OK"

host-test: require-rustup  ## check pure calculations and examples on the build host
	cd .. && $(HOST_ENV) $(CARGO) clippy --manifest-path firmware/Cargo.toml --locked --workspace --tests -- -D warnings
	cd .. && $(HOST_ENV) $(CARGO) test --manifest-path firmware/Cargo.toml --locked --workspace

test: bin host-test  ## run Rust host tests and Python tool regressions
	$(PYTHON) -m unittest discover -v -s tests -p 'test_*.py'

audit: bin  ## post-build safety audit (header/layout, DDR, NOR inventory)
	@$(PYTHON) audit.py

clean: require-rustup  ## cargo clean
	$(ARM_ENV) $(CARGO) clean

help:  ## list targets
	@awk 'BEGIN {FS = ":.*?## "} /^[a-zA-Z0-9_-]+:.*## / {printf "  %-12s %s\n", $$1, $$2}' $(MAKEFILE_LIST)
