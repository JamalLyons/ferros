#!/bin/bash
# ra.sh CRATE_DIR OUT.json [args]; toolchain with rust-src required (RUSTUP_TOOLCHAIN)
export PATH=/opt/homebrew/opt/rustup/bin:$PATH; export RUSTUP_TOOLCHAIN=${TC:-nightly-2026-12-22}
~/ferros-v01-research/spikes/C2/facts-ra/target/release/facts-ra "$@"
