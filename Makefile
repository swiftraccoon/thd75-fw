# Run Cargo inside each workspace so rustup and Cargo read its local configuration.
PYTHON ?= $(if $(wildcard .venv/bin/python),.venv/bin/python,python3)

.PHONY: help test lint typecheck check check-python check-rust check-emulator check-firmware

help:
	@echo "  check           Run all Python and Rust checks without radio access"
	@echo "  check-python    Run lint, typecheck and test"
	@echo "  check-rust      Check the emulator and bare-metal firmware"
	@echo "  check-emulator  Check the desktop workspace with synthetic inputs"
	@echo "  check-firmware  Check and audit the ARM build and test host calculations"
	@echo "  test            Run pytest and the firmware tool tests"
	@echo "  lint            Run Ruff formatting and lint checks"
	@echo "  typecheck       Run strict mypy and Pyright checks"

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

check-emulator:
	cd emulator && cargo fmt --all -- --check
	cd emulator && cargo clippy --workspace --all-targets --locked -- -D warnings
	cd emulator && cargo test --workspace --locked
	cd emulator && RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked --document-private-items

check-firmware:
	$(MAKE) -C firmware lint host-test audit PYTHON="$(if $(findstring /,$(PYTHON)),$(abspath $(PYTHON)),$(PYTHON))"

check-rust: check-emulator check-firmware
check: check-python check-rust
