#!/bin/sh
# The `cargo` that `just mutants` hands to cargo-mutants (through the CARGO environment
# variable). Every command passes straight through to the real cargo
# ($FERROS_MUTANTS_CARGO) except a test run, `cargo nextest run ...` without `--no-run`,
# which this script runs in two stages from the scratch copy cargo-mutants made:
#
#   1. fast: every test outside ferros-tests, plus ferros-tests' `backend_mock` and
#      `unwind_eh_frame` binaries (no real process). A mutant these tests catch fails here,
#      and the real-process tests never start.
#   2. native: the rest of ferros-tests (`native`, `exceptions`, `images`), which launch
#      signed fixture processes.
#
# Before stage 1 it builds the copy's `ferros` and exports FERROS_BIN pointing at a copy
# signed with the debugger entitlement, so the CLI tests do not each build and sign one.
# On macOS each stage runs under `ferros-dev reap --watch --prefix <scratch copy>`: a
# fixture one mutant leaked is killed before the next mutant runs, and the stage exits 86
# (the mutant counts as caught). Exit status: the first failing stage's, else 0.
#
# Environment:
#   FERROS_MUTANTS_CARGO  the real cargo (required)
#   FERROS_MUTANTS_REPO   the worktree `just mutants` ran in, for tools/ferros-dev
#                         (default: this script's repository)
#   FERROS_MUTANTS_REAP   0 to run the stages without `ferros-dev reap --watch`
#                         (default: on, on macOS)
set -eu

cargo=${FERROS_MUTANTS_CARGO:?mutants-cargo: FERROS_MUTANTS_CARGO is not set}

test_run=0
if [ "${1:-}" = nextest ] && [ "${2:-}" = run ]; then
    test_run=1
    for arg in "$@"; do
        [ "$arg" = --no-run ] && test_run=0
    done
fi
# Below, nested tools (nextest, build scripts, tests) see the real cargo.
CARGO=$cargo
export CARGO
[ "$test_run" = 1 ] || exec "$cargo" "$@"

# Tests that launch no real process; stage 2 runs the complement.
fast='not package(ferros-tests) or binary(backend_mock) or binary(unwind_eh_frame)'

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo=${FERROS_MUTANTS_REPO:-$(dirname -- "$script_dir")}
copy=$(pwd -P)

reap=0
if [ "$(uname -s)" = Darwin ] && [ "${FERROS_MUTANTS_REAP:-1}" != 0 ]; then
    reap=1
fi

if [ "$(uname -s)" = Darwin ] && [ -z "${FERROS_BIN:-}" ]; then
    # The copy's ferros, with the mutation in it. `nextest run --no-run` built it already.
    built=$("$cargo" build --quiet --package=ferros --bin=ferros --message-format=json)
    exe=$(printf '%s\n' "$built" | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -n 1)
    [ -n "$exe" ] || { echo "mutants-cargo: cargo reported no ferros executable" >&2; exit 1; }
    cp -f -- "$exe" "$exe-signed"
    codesign --entitlements "$copy/crates/ferros-macos/ferros.entitlements" --force --sign - "$exe-signed" 2>/dev/null \
        || { echo "mutants-cargo: codesign $exe-signed failed" >&2; exit 1; }
    FERROS_BIN="$exe-signed"
    export FERROS_BIN
fi

stage() {
    echo "mutants-cargo: $1 tests"
    shift
    if [ "$reap" = 1 ]; then
        sh "$repo/tools/ferros-dev/run.sh" reap --watch --prefix "$copy" -- "$cargo" "$@"
    else
        "$cargo" "$@"
    fi
}

# Put the filter right after `nextest run`: arguments after a `--` go to the test binaries.
shift 2
stage fast nextest run --no-tests=pass -E "$fast" "$@" || exit $?
stage native nextest run --no-tests=pass -E "not ($fast)" "$@"
