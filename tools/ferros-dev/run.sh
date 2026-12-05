#!/bin/sh
# Runs ferros-dev with the given arguments, building it first only when needed:
# the release binary is missing, or a file or directory under Sources/ or
# Package.swift is newer than it. A directory counts so that deleting or renaming
# a source file also rebuilds. Tests/ do not: they are not part of the binary.
#
# Hot path (nothing changed): one `find` that stops at the first newer file, then exec.
# JustFile recipes and hooks call this; it runs from any directory, and the tool sees
# the caller's working directory.
set -eu
pkg=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
bin="$pkg/.build/release/ferros-dev"
if [ ! -x "$bin" ] || [ -n "$(find "$pkg/Sources" "$pkg/Package.swift" -newer "$bin" -print -quit)" ]; then
    echo "ferros-dev: building (swift build -c release)" >&2
    stamp=$(mktemp)
    # swift build reports compile errors on stdout: keep it quiet unless the build fails.
    if ! log=$(swift build -c release --package-path "$pkg" 2>&1); then
        printf '%s\n' "$log" >&2
        rm -f "$stamp"
        exit 1
    fi
    # swift build skips linking when no source's contents changed (a bare touch), so
    # mark the binary current or every later run would rebuild. Use the build's start
    # time: a source saved during the build stays newer and rebuilds next run.
    touch -r "$stamp" "$bin"
    rm -f "$stamp"
fi
exec "$bin" "$@"
