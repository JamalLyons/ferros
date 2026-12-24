#!/bin/sh
# Builds crates/ferros-test-affected when needed and runs it with the given arguments.
# Not `cargo run`: that would pass its CARGO_* variables on to the builds the tool starts.
set -eu
cd "$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)"
sh scripts/permits.sh cargo build --quiet -p ferros-test-affected
exec "${CARGO_TARGET_DIR:-target}/debug/ferros-test-affected" "$@"
