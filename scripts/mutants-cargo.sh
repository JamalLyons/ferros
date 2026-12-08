#!/bin/sh
# `$CARGO` for cargo-mutants under `just mutants` (see .cargo/mutants.toml).
#
# cargo-mutants runs `$CARGO nextest run ...` in its scratch copy of the tree for each
# mutant. This script passes every other cargo command through unchanged and splits the
# test command into two stages, so a mutant the unit tests catch costs no fixture launch:
#
#   1. Unit tests of every package except ferros-tests, plus the ferros-tests binaries
#      that launch nothing (backend_mock, unwind_eh_frame) and its library tests, with
#      FERROS_RUNNER_SKIP=1 (no entitlement needed). A failure ends the run here.
#   2. The real-process tests (native, exceptions, images). First `ferros` is built in
#      the copy and one signed copy of it is exported as FERROS_BIN, so the tests that
#      drive the CLI test the mutated binary without each running cargo and codesign.
#      When FERROS_MUTANTS_DEV is set (macOS), nextest runs under
#      `ferros-dev reap --watch --prefix <copy>/`, which kills fixtures this mutant leaked
#      and exits 86 when there were any.
#
# Exit status: the failing stage's (nextest: 100 tests failed, 101 build failed), 86 for
# leaked fixtures, else 0.
#
# Environment:
#   FERROS_MUTANTS_CARGO  the real cargo (required; `just mutants` sets it)
#   FERROS_MUTANTS_DEV    tools/ferros-dev/run.sh of the original worktree (optional;
#                         the copy has no built ferros-dev)
#   FERROS_MUTANTS_LOG    when set, each stage appends one line `stage <n>` to this file
#                         (scripts/tests/mutants-cargo.sh)

set -eu

cargo=${FERROS_MUTANTS_CARGO:?FERROS_MUTANTS_CARGO is not set; run through just mutants}

# Anything but a test run (`nextest run` without `--no-run`) passes through.
if [ "${1:-}" != nextest ] || [ "${2:-}" != run ]; then
    exec "$cargo" "$@"
fi
for arg in "$@"; do
    [ "$arg" = --no-run ] && exec "$cargo" "$@"
done

# Insert the filter right after `nextest run`: arguments after a `--` go to the test binaries.
shift 2

# Stage 1 selects these tests; stage 2 selects the rest.
fast='not package(ferros-tests) | not kind(test) | binary(backend_mock) | binary(unwind_eh_frame)'

log() {
    [ -z "${FERROS_MUTANTS_LOG:-}" ] || printf '%s\n' "$1" >>"$FERROS_MUTANTS_LOG"
}

log "stage 1"
echo "mutants-cargo: stage 1: unit and mock tests" >&2
FERROS_RUNNER_SKIP=1 "$cargo" nextest run --no-tests=pass -E "$fast" "$@" || exit $?

log "stage 2"
echo "mutants-cargo: stage 2: real-process tests" >&2
if [ "$(uname -s)" = Darwin ] && [ -z "${FERROS_BIN:-}" ]; then
    json=$("$cargo" build --quiet --package=ferros --bin=ferros --message-format=json) || exit 101
    exe=$(printf '%s\n' "$json" | grep '"kind":\["bin"\]' | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -n 1)
    [ -n "$exe" ] || { echo "mutants-cargo: cargo reported no ferros executable" >&2; exit 101; }
    cp -f -- "$exe" "$exe-signed"
    codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - "$exe-signed" 2>/dev/null \
        || { echo "mutants-cargo: codesign $exe-signed failed" >&2; exit 101; }
    FERROS_BIN="$exe-signed"
    export FERROS_BIN
fi
if [ -n "${FERROS_MUTANTS_DEV:-}" ]; then
    exec sh "$FERROS_MUTANTS_DEV" reap --watch --prefix "$(pwd -P)/" -- \
        "$cargo" nextest run --no-tests=pass -E "not ($fast)" "$@"
fi
exec "$cargo" nextest run --no-tests=pass -E "not ($fast)" "$@"
