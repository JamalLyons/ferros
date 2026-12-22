#!/bin/sh
# Run the shared platform boundary, ferros-core layering and docs invariant checks
# (platform_boundary.rs, core_layers.rs, docs_invariants.rs) on Linux and macOS.
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd "$script_dir/.."

# Boundary tests inspect source text only; they need no debugger entitlement.
FERROS_RUNNER_SKIP=1
export FERROS_RUNNER_SKIP

exec sh scripts/permits.sh "${CARGO:-cargo}" test -p ferros-lints --test platform_boundary --test core_layers --test docs_invariants -- --nocapture
