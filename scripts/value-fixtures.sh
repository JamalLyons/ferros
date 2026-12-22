#!/bin/sh
# Builds the value fixtures (crates/ferros-tests/fixtures/values_*.rs, the debuggees of the
# formatter tests) with another rustup toolchain, for `just test-values`. Prints the
# directory they are in; tests use it when FERROS_FIXTURE_TOOLCHAIN_DIR names it.
#
# Nothing here is an input of a Cargo target, so switching toolchains recompiles no test
# binary. The build goes to `<target>/fixture-toolchains/<release>-<hash>/`, where the hash
# covers the compiler's `rustc -vV`, this script, the workspace path, every fixture source
# and the native objects linked in: equal inputs reuse the directory, others get their own.
# No other directory is removed before `cargo clean`. A build appears under its final name
# only when complete, so a concurrent or interrupted run never leaves a partial one there.
# `rustc-release` in it holds the compiler's release; its mtime is when the inputs were last
# checked (`crates/ferros-tests/src/toolchain_dir.rs` reads both).
#
# `values_packed` is left out: it tests the pinned rustc's compilation-unit layout (#415),
# not the formatters, and build.rs builds it.
#
# Usage: scripts/value-fixtures.sh TOOLCHAIN     (such as 1.92, 1.100.1 or stable)

set -eu

if [ "$#" -ne 1 ] || [ -z "$1" ]; then
    echo "usage: scripts/value-fixtures.sh TOOLCHAIN" >&2
    exit 2
fi
toolchain=$1

if [ "$(uname -s)-$(uname -m)" != Darwin-arm64 ]; then
    echo "value-fixtures: fixtures are built only on arm64 macOS" >&2
    exit 1
fi

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
script="$script_dir/$(basename -- "$0")"
# Cargo compiles workspace members from the workspace root with a root-relative source path,
# which then names the compilation unit in the DWARF. Do the same.
cd -- "$script_dir/.."
workspace=$(pwd -P)
package=crates/ferros-tests

if ! rustc=$(rustup which --toolchain "$toolchain" rustc); then
    echo "value-fixtures: toolchain '$toolchain' is not installed (rustup toolchain install $toolchain --profile minimal)" >&2
    exit 1
fi
verbose=$("$rustc" -vV)
release=$(printf '%s\n' "$verbose" | sed -n 's/^release: //p')
minor=$(printf '%s\n' "$release" | sed -n 's/^1\.\([0-9][0-9]*\).*/\1/p')
# The fixtures use edition 2024, which Rust 1.85 introduced.
if [ -z "$minor" ] || [ "$minor" -lt 85 ]; then
    echo "value-fixtures: rustc ${release:-(no release)} cannot build the edition 2024 fixtures (1.85 or newer needed)" >&2
    exit 1
fi

names=
for source in "$package"/fixtures/values_*.rs; do
    name=$(basename -- "$source" .rs)
    [ "$name" = values_packed ] || names="$names $name"
done

root=${CARGO_TARGET_DIR:-target}/fixture-toolchains
mkdir -p "$root"
root=$(CDPATH='' cd -- "$root" && pwd -P)
building=$(mktemp -d "$root/.building.XXXXXXXX")
# Compilers still running after a signal would write into the directory while it is removed.
trap 'wait; rm -rf "$building"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

# Native objects, named after the fixture each is linked into. Compiled as
# crates/ferros-tests/fixtures/build.rs compiles them for the pinned toolchain.
(
    cd -- "$package"
    cc -arch arm64 -c fixtures/asm/values_misc.s -o "$building/values_misc.o"
    cc -arch arm64 -c -g -O2 fixtures/c/values_registers.c -o "$building/values_basic.o"
)

# `shasum` lists each file's hash and name.
hash=$(
    {
        printf '%s\n%s\n' "$verbose" "$workspace"
        shasum -a 256 <"$script"
        # shellcheck disable=SC2046,SC2086 # fixture names hold no spaces
        (cd -- "$package/fixtures" && shasum -a 256 $(printf '%s.rs ' $names))
        (cd -- "$building" && shasum -a 256 -- *.o)
    } | shasum -a 256 | cut -c 1-16
)
directory=$root/$release-$hash

if [ -f "$directory/rustc-release" ]; then
    touch "$directory/rustc-release"
    echo "value-fixtures: reused the build with rustc $release ($toolchain)" >&2
    printf '%s\n' "$directory"
    exit 0
fi

# The `dispatch2` items the value fixtures use. Cargo's `dispatch2` is compiled by the pinned
# toolchain, and another `rustc` cannot link its rlib, so link this stand-in with the same
# `extern` declaration. Edition 2021 keeps the `unsafe` keyword out of the source.
cat >"$building/dispatch2.rs" <<'RUST'
#![no_std]
use core::ffi::c_void;
use core::ptr::NonNull;
extern "C" {
    pub fn dispatch_get_specific(key: NonNull<c_void>) -> *mut c_void;
}
RUST
"$rustc" --edition=2021 --crate-type=rlib --crate-name=dispatch2 --cap-lints=warn \
    "$building/dispatch2.rs" -o "$building/libdispatch2.rlib" >&2

# compile NAME: what Cargo passes for a fixture binary in the dev profile of
# `ferros-fixtures`. That profile compiles incrementally, which splits a crate into many
# codegen units, so do that too: both builds then have the same shape of debug info. Lints
# differ between releases, and a new warning must not fail an old build.
compile() {
    object=
    [ ! -f "$building/$1.o" ] || object=-Clink-arg=$building/$1.o
    "$rustc" "--crate-name=ferros_fixture_$1" --edition=2024 --crate-type=bin \
        -Copt-level=0 -Cdebuginfo=2 -Csplit-debuginfo=packed -Cembed-bitcode=no --cap-lints=warn \
        "-Cincremental=$building/incremental/$1" --extern "dispatch2=$building/libdispatch2.rlib" \
        ${object:+"$object"} "$package/fixtures/$1.rs" -o "$building/ferros-fixture-$1" \
        >"$building/$1.log" 2>&1
}
pids=
for name in $names; do
    compile "$name" &
    pids="$pids $!"
done
failed=
for name in $names; do
    pid=${pids# }
    pid=${pid%% *}
    pids=${pids# "$pid"}
    if ! wait "$pid"; then
        failed="$failed $name"
        cat "$building/$name.log" >&2
    fi
done
if [ -n "$failed" ]; then
    echo "value-fixtures: rustc $release ($toolchain) failed to build:$failed" >&2
    exit 1
fi

rm -rf "$building/incremental" "$building"/*.log
printf '%s\n' "$release" >"$building/rustc-release"
# A concurrent run may have finished the same build: keep that one.
if [ ! -d "$directory" ]; then
    mv "$building" "$directory"
fi
echo "value-fixtures: built with rustc $release ($toolchain)" >&2
printf '%s\n' "$directory"
