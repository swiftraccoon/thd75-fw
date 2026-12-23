#!/bin/sh
# Full workspace gate. Run from the repository root or any subdirectory.
set -eu
cd "$(dirname "$0")"
exec make check "$@"
