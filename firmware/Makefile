# Offline build and audit of the experimental ARM payload.

CARGO         ?= cargo
PYTHON        ?= $(if $(wildcard ../.venv/bin/python),../.venv/bin/python,python3)
RUSTDOCFLAGS  := -D warnings

# rustc reports the host library directory. llvm-tools lives alongside it.
LLVM_OBJCOPY  = $(shell rustc --print target-libdir)/../bin/llvm-objcopy
TOOLCHAIN     = $(shell rustup show active-toolchain | cut -d ' ' -f1)

TARGET        := armv5te-none-eabi
TARGET_DIR    := target/$(TARGET)/release
ELF           := $(TARGET_DIR)/dumper
BIN           := $(TARGET_DIR)/dumper.bin

.PHONY: all build bin lint clippy doc fmt fmt-check test host-test audit clean help

all: bin  ## build + strip (default target)

build:  ## cargo build --release
	$(CARGO) build --workspace --locked --release

bin: build  ## strip the linked ELF to a flat .bin for inspection
	@if [ ! -x "$(LLVM_OBJCOPY)" ]; then \
	    echo "error: run rustup component add llvm-tools-preview in firmware/" >&2; \
	    exit 1; \
	fi
	"$(LLVM_OBJCOPY)" -O binary $(ELF) $(BIN)
	@printf "%s: %d bytes\n" "$(BIN)" "$$(wc -c < $(BIN))"

clippy:  ## strict clippy (deny warnings)
	$(CARGO) clippy --workspace --locked --release -- -D warnings

doc:  ## strict cargo doc (warnings are errors)
	RUSTDOCFLAGS="$(RUSTDOCFLAGS)" $(CARGO) doc --workspace --locked --no-deps --document-private-items

fmt:  ## apply rustfmt
	$(CARGO) fmt --all

fmt-check:  ## verify rustfmt would not change anything
	$(CARGO) fmt --all -- --check

lint: clippy doc fmt-check  ## full lint gate (clippy + doc + fmt-check)
	@echo "lint: OK"

# Running from the parent avoids rebuilding core for host tests. Keep the
# firmware toolchain selected even outside its rustup override directory.
host-test:  ## check pure calculations and examples on the build host
	cd .. && $(CARGO) +$(TOOLCHAIN) clippy --manifest-path firmware/Cargo.toml --locked --workspace --tests -- -D warnings
	cd .. && $(CARGO) +$(TOOLCHAIN) test --manifest-path firmware/Cargo.toml --locked --workspace

test: bin host-test  ## run Rust host tests and Python tool regressions
	$(PYTHON) -m unittest discover -v -s tests -p 'test_*.py'

audit: bin  ## post-build safety audit (header/layout, DDR, NOR inventory)
	@$(PYTHON) audit.py

clean:  ## cargo clean
	$(CARGO) clean

help:  ## list targets
	@awk 'BEGIN {FS = ":.*?## "} /^[a-zA-Z0-9_-]+:.*## / {printf "  %-12s %s\n", $$1, $$2}' $(MAKEFILE_LIST)
