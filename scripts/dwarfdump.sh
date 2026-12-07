#!/bin/sh
# Runs `xcrun llvm-dwarfdump` on a built ferros-tests fixture.
#
# TARGET is a fixture name (`values_basic` or `ferros-fixture-values_basic`), a
# binary path, or a `.dSYM` bundle path. Remaining arguments go to llvm-dwarfdump.
#
# Linked binaries keep only a debug map to their object files; the DWARF is in the
# `.dSYM` bundle that Cargo writes next to the binary. This script dumps the bundle's
# DWARF file when one exists, and otherwise dumps the binary with a note on stderr.
# Fixtures are Cargo bin targets under the target directory (from `cargo metadata`);
# `values_packed`, `inlined_calls` and `shared_lib` are built by build.rs into Cargo's build-script OUT_DIR instead.
#
# Usage: scripts/dwarfdump.sh TARGET [llvm-dwarfdump args...]

set -eu

if [ "$#" -lt 1 ]; then
    echo "usage: scripts/dwarfdump.sh TARGET [llvm-dwarfdump args...]" >&2
    exit 2
fi
target=$1
shift

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd -- "$script_dir/.."

build_hint="build it with: cargo test -p ferros-tests --no-run"

if [ -e "$target" ]; then
    bin=$target
else
    name=${target#ferros-fixture-}
    exe="ferros-fixture-$name"
    target_dir=$(cargo metadata --format-version 1 --no-deps |
        sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
    if [ -z "$target_dir" ]; then
        echo "dwarfdump: cannot resolve the Cargo target directory" >&2
        exit 1
    fi
    bin=
    if [ -f "$target_dir/debug/$exe" ]; then
        bin=$target_dir/debug/$exe
    else
        # Build-script outputs: newest match wins (one directory per build fingerprint).
        for candidate in "$target_dir"/debug/build/ferros-tests-*/out/"$exe" \
            "$target_dir"/debug/build/ferros-tests/*/out/"$exe"; do
            [ -f "$candidate" ] || continue
            if [ -z "$bin" ] || [ "$candidate" -nt "$bin" ]; then
                bin=$candidate
            fi
        done
    fi
    if [ -z "$bin" ]; then
        echo "dwarfdump: fixture '$name' is not built ($exe not found under $target_dir/debug); $build_hint" >&2
        exit 1
    fi
fi

# Prefer the dSYM's DWARF file: it holds the debug info the binary only maps to.
case $bin in
    *.dSYM | *.dSYM/)
        dsym=${bin%/}
        bin=$(find "$dsym/Contents/Resources/DWARF/" -type f 2>/dev/null | head -n 1)
        if [ -z "$bin" ]; then
            echo "dwarfdump: no DWARF file inside $dsym" >&2
            exit 1
        fi
        ;;
    *)
        # The DWARF file inside is named after the crate, not the binary, so list the directory.
        dwarf=$(find "$bin.dSYM/Contents/Resources/DWARF/" -type f 2>/dev/null | head -n 1)
        if [ -n "$dwarf" ]; then
            bin=$dwarf
        else
            echo "dwarfdump: no .dSYM next to $bin; dumping the binary, which may hold only a debug map (run dsymutil on it)" >&2
        fi
        ;;
esac

exec xcrun llvm-dwarfdump "$@" "$bin"
