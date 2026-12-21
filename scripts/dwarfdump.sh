#!/bin/sh
# Runs `xcrun llvm-dwarfdump` on a built ferros-tests fixture.
#
# TARGET is a fixture name (`values_basic` or `ferros-fixture-values_basic`), a fixture
# library name (`libshared_lib`, `libshared_lib.dylib`), a binary or library path, or a
# `.dSYM` bundle path. Remaining arguments go to llvm-dwarfdump.
#
# Linked binaries keep only a debug map to their object files; the DWARF is in the
# `.dSYM` bundle written next to the binary. This script dumps the bundle's DWARF file
# when one exists, and otherwise dumps the binary with a note on stderr.
#
# Where fixtures are found (directories from `cargo metadata`, parsed with jq):
# - Cargo bin targets: `<target>/debug/ferros-fixture-<name>`.
# - build.rs outputs (`values_packed`, `inlined_calls`, `shared_lib`, `dlopen_lib`, `async_dylib`):
#   `<build>/debug/build/ferros-tests*/…/out/ferros-fixture-<name>`. A fixture that ships a
#   library (`out/<name>/lib*.dylib`, as `shared_lib`, `dlopen_lib` and `async_dylib` do) dumps the binary
#   and that library together; `lib<name>` dumps the library alone.
# - With `--toolchain TC` (or FERROS_FIXTURE_TOOLCHAIN=TC), the value fixtures build.rs
#   compiled with that rustup toolchain: `out/fixture-toolchain/<key>/ferros-fixture-<name>`,
#   picked by the rustc release recorded in their DWARF.
# When several build directories hold a match, the newest wins.
#
# Usage: scripts/dwarfdump.sh [--toolchain TC] TARGET [llvm-dwarfdump args...]

set -eu

usage="usage: scripts/dwarfdump.sh [--toolchain TC] TARGET [llvm-dwarfdump args...]"
toolchain=${FERROS_FIXTURE_TOOLCHAIN:-}
case ${1:-} in
    --toolchain)
        [ "$#" -ge 2 ] || { echo "$usage" >&2; exit 2; }
        toolchain=$2
        shift 2
        ;;
    --toolchain=*)
        toolchain=${1#--toolchain=}
        shift
        ;;
esac
if [ "$#" -lt 1 ]; then
    echo "$usage" >&2
    exit 2
fi
target=$1
shift

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd -- "$script_dir/.."

build_hint="build it with: ${toolchain:+FERROS_FIXTURE_TOOLCHAIN=$toolchain }cargo build -p ferros-fixtures && ${toolchain:+FERROS_FIXTURE_TOOLCHAIN=$toolchain }cargo nextest run -p ferros-tests --no-run"

# newest_of PATH...: the most recently modified existing file among PATHs, or nothing.
newest_of() {
    newest=
    for candidate in "$@"; do
        [ -f "$candidate" ] || continue
        if [ -z "$newest" ] || [ "$candidate" -nt "$newest" ]; then
            newest=$candidate
        fi
    done
    printf '%s' "$newest"
}

# dwarf_of BINARY: the DWARF file of BINARY's `.dSYM` (named after the crate, not the
# binary, so list the directory), or BINARY itself with a note on stderr.
dwarf_of() {
    case $1 in
        *.dSYM | *.dSYM/)
            dsym=${1%/}
            dwarf=$(find "$dsym/Contents/Resources/DWARF/" -type f 2>/dev/null | head -n 1)
            if [ -z "$dwarf" ]; then
                echo "dwarfdump: no DWARF file inside $dsym" >&2
                exit 1
            fi
            ;;
        *)
            dwarf=$(find "$1.dSYM/Contents/Resources/DWARF/" -type f 2>/dev/null | head -n 1)
            if [ -z "$dwarf" ]; then
                echo "dwarfdump: no .dSYM next to $1; dumping it directly, which may hold only a debug map (run dsymutil on it)" >&2
                dwarf=$1
            fi
            ;;
    esac
    printf '%s' "$dwarf"
}

# producer_release FILE: `1.92.0 (ded5c06cf 2025-12-08)` from the rustc producer string in
# FILE's DWARF, or nothing.
producer_release() {
    grep -a -o -m 1 'rustc version [0-9][^)]*)' "$1" 2>/dev/null | head -n 1 | sed 's/^rustc version //'
}

if [ -e "$target" ]; then
    dwarf=$(dwarf_of "$target")
    exec xcrun llvm-dwarfdump "$@" "$dwarf"
fi

if ! command -v jq >/dev/null 2>&1; then
    echo "dwarfdump: jq is required to read cargo metadata (brew install jq)" >&2
    exit 1
fi
metadata=$(cargo metadata --format-version 1 --no-deps)
target_dir=$(printf '%s' "$metadata" | jq -r '.target_directory // empty')
# Cargo's build directory (`build.build-dir`) defaults to the target directory.
build_dir=$(printf '%s' "$metadata" | jq -r '.build_directory // .target_directory // empty')
if [ -z "$target_dir" ] || [ -z "$build_dir" ]; then
    echo "dwarfdump: cannot resolve the Cargo target directory from cargo metadata" >&2
    exit 1
fi
# build.rs output directories, flat (`ferros-tests-<hash>`) and nested (`ferros-tests/<hash>`).
out_globs="$build_dir/debug/build/ferros-tests-*/out $build_dir/debug/build/ferros-tests/*/out"

# newest_in_out RELATIVE...: the newest `<out>/RELATIVE` over every build.rs output directory.
newest_in_out() {
    newest=
    for out in $out_globs; do
        for relative in "$@"; do
            candidate=$out/$relative
            [ -f "$candidate" ] || continue
            if [ -z "$newest" ] || [ "$candidate" -nt "$newest" ]; then
                newest=$candidate
            fi
        done
    done
    printf '%s' "$newest"
}

case $target in
    lib*)
        # A fixture library: `libshared_lib` or `libshared_lib.dylib`.
        lib=${target%.dylib}.dylib
        name=${lib#lib}
        name=${name%.dylib}
        found=$(newest_in_out "$name/$lib" "$lib")
        if [ -z "$found" ]; then
            echo "dwarfdump: fixture library '$lib' is not built (not found under $build_dir/debug/build/ferros-tests*/out); $build_hint" >&2
            exit 1
        fi
        dwarf=$(dwarf_of "$found")
        exec xcrun llvm-dwarfdump "$@" "$dwarf"
        ;;
esac

name=${target#ferros-fixture-}
exe="ferros-fixture-$name"
bin=
if [ -n "$toolchain" ]; then
    if ! command -v rustup >/dev/null 2>&1; then
        echo "dwarfdump: --toolchain needs rustup" >&2
        exit 1
    fi
    want=$(rustup run "$toolchain" rustc -V 2>/dev/null | sed -n 's/^rustc \([^ ]* ([^)]*)\).*/\1/p') || want=
    if [ -z "$want" ]; then
        echo "dwarfdump: rustup toolchain '$toolchain' is not installed (rustup toolchain install $toolchain --profile minimal)" >&2
        exit 1
    fi
    for out in $out_globs; do
        for candidate in "$out"/fixture-toolchain/*/"$exe"; do
            [ -f "$candidate" ] || continue
            [ "$(producer_release "$(dwarf_of "$candidate" 2>/dev/null)")" = "$want" ] || continue
            if [ -z "$bin" ] || [ "$candidate" -nt "$bin" ]; then
                bin=$candidate
            fi
        done
    done
    if [ -z "$bin" ]; then
        echo "dwarfdump: fixture '$name' has no build with rustc $want (toolchain $toolchain) under $build_dir/debug/build/ferros-tests*/out/fixture-toolchain; $build_hint" >&2
        exit 1
    fi
else
    bin=$(newest_of "$target_dir/debug/$exe" "$(newest_in_out "$exe")")
    if [ -z "$bin" ]; then
        echo "dwarfdump: fixture '$name' is not built ($exe not found under $target_dir/debug or $build_dir/debug/build/ferros-tests*/out); $build_hint" >&2
        exit 1
    fi
fi

dwarf=$(dwarf_of "$bin")
# A build.rs fixture that ships a library (`out/<name>/lib*.dylib`) dumps it as well.
lib=$(newest_of "$(dirname -- "$bin")/$name"/lib*.dylib)
if [ -n "$lib" ] && [ -z "$toolchain" ]; then
    exec xcrun llvm-dwarfdump "$@" "$dwarf" "$(dwarf_of "$lib")"
fi
exec xcrun llvm-dwarfdump "$@" "$dwarf"
