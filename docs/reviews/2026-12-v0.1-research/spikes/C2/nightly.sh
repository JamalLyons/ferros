#!/bin/bash
# usage: nightly.sh OUTDIR file.rs...   (check-only pass, no codegen)
N=~/.rustup/toolchains/nightly-2026-12-22-aarch64-apple-darwin
out=$1; shift
for f in "$@"; do DYLD_LIBRARY_PATH=$N/lib FACTS_TIME=1 FACTS_OUT=$out ~/ferros-v01-research/spikes/C2/facts-nightly/target/release/facts-nightly --edition 2024 --sysroot $N --emit=metadata --out-dir /tmp/c2meta -Awarnings $f; done
