#!/bin/sh
# Picks the Rust toolchain every `just` recipe builds and tests with (#1511). The justfile runs
# this when it loads and exports the result, so cargo, rustc and every program they start
# get the same toolchain, whatever comes first in the user's PATH (a Homebrew `rust`, whose
# cargo and rustc ignore rust-toolchain.toml, for example).
#
#   sh scripts/toolchain.sh path   the PATH to export: the toolchain's bin folder first
#   sh scripts/toolchain.sh name   the RUSTUP_TOOLCHAIN to export
#
# The toolchain is FERROS_TOOLCHAIN when set (any rustup toolchain name), else the channel of
# rust-toolchain.toml. It is found with `rustup which`; nothing is ever installed. `path`
# prints one `toolchain:` line on stderr when the toolchain used is not the pinned one: an
# override, no rustup, or the toolchain is not installed. The last two leave PATH as it is
# and RUSTUP_TOOLCHAIN as inherited. With CI set nothing changes: CI installs the pinned
# toolchain itself. FERROS_TOOLCHAIN_NOTED (exported by the justfile) silences the line in
# nested `just` runs.

set -eu

mode=${1:-}
case "$mode" in
    path | name) ;;
    *)
        echo "usage: scripts/toolchain.sh path|name" >&2
        exit 2
        ;;
esac
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)

notice() {
    if [ "$mode" = path ] && [ -z "${FERROS_TOOLCHAIN_NOTED:-}" ]; then
        echo "toolchain: $*" >&2
    fi
}

# PATH without DIR, so a nested `just` does not add the folder again.
path_without() {
    rest="" old_ifs=$IFS
    IFS=:
    set -f
    for entry in $PATH; do
        if [ "$entry" != "$1" ]; then
            rest="${rest:+$rest:}$entry"
        fi
    done
    set +f
    IFS=$old_ifs
    printf '%s' "$rest"
}

# emit BIN NAME: the result for this mode; an empty BIN keeps PATH and RUSTUP_TOOLCHAIN.
emit() {
    if [ -z "$1" ]; then
        if [ "$mode" = path ]; then printf '%s\n' "$PATH"; else printf '%s\n' "${RUSTUP_TOOLCHAIN:-}"; fi
    elif [ "$mode" = path ]; then
        rest=$(path_without "$1")
        printf '%s\n' "$1${rest:+:$rest}"
    else
        printf '%s\n' "$2"
    fi
    exit 0
}

# What runs when the PATH is left alone, for the notice.
path_cargo() {
    if found=$(command -v cargo 2>/dev/null); then
        printf '%s (%s)' "$found" "$(RUSTUP_AUTO_INSTALL=0 cargo --version 2>/dev/null || echo "version unknown")"
    else
        printf 'no cargo'
    fi
}

if [ -n "${CI:-}" ]; then
    emit "" ""
fi

pinned=$(sed -n 's/^channel *= *"\([^"]*\)".*$/\1/p' "$root/rust-toolchain.toml")
if [ -z "$pinned" ]; then
    echo "toolchain: no channel in $root/rust-toolchain.toml" >&2
    exit 1
fi
want=${FERROS_TOOLCHAIN:-$pinned}

if ! command -v rustup >/dev/null 2>&1; then
    notice "no rustup, so not the pinned Rust $pinned; using $(path_cargo) from PATH"
    emit "" ""
fi
if ! cargo=$(RUSTUP_AUTO_INSTALL=0 rustup which --toolchain "$want" cargo 2>/dev/null) || [ -z "$cargo" ]; then
    if [ "$want" = "$pinned" ]; then
        notice "the pinned Rust $pinned is not installed (just install-rust); using $(path_cargo) from PATH"
    else
        notice "FERROS_TOOLCHAIN=$want is not installed (rustup toolchain install $want); using $(path_cargo) from PATH"
    fi
    emit "" ""
fi
if [ "$want" != "$pinned" ]; then
    notice "FERROS_TOOLCHAIN=$want: using $cargo, not the pinned Rust $pinned"
fi
emit "$(dirname -- "$cargo")" "$want"
