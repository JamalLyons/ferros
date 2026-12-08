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
needs_build() {
    [ ! -x "$bin" ] || [ -n "$(find "$pkg/Sources" "$pkg/Package.swift" -newer "$bin" -print -quit)" ]
}

if needs_build; then
    mkdir -p "$pkg/.build"
    lock="$pkg/.build/.build-lock"
    stamp=""
    locked=0
    cleanup() {
        [ -n "$stamp" ] && rm -f -- "$stamp"
        if [ "$locked" -eq 1 ]; then
            rm -rf -- "$lock"
            locked=0
        fi
    }
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP

    while ! mkdir "$lock" 2>/dev/null; do
        holder=""
        if [ -f "$lock/pid" ]; then
            holder=$(cat "$lock/pid" 2>/dev/null || true)
        fi
        if [ -n "$holder" ] && ! kill -0 "$holder" 2>/dev/null; then
            if [ "$(cat "$lock/pid" 2>/dev/null || true)" = "$holder" ]; then
                rm -rf -- "$lock"
            fi
            continue
        fi
        sleep 0.1
    done
    locked=1
    printf '%s\n' "$$" > "$lock/pid"

    # Re-check under the lock: a concurrent caller may have finished building while we waited.
    if needs_build; then
        echo "ferros-dev: building (swift build -c release)" >&2
        stamp=$(mktemp)
        # swift build reports compile errors on stdout: keep it quiet unless the build fails.
        if ! log=$(swift build -c release --package-path "$pkg" 2>&1); then
            printf '%s\n' "$log" >&2
            exit 1
        fi
        # swift build skips linking when no source's contents changed (a bare touch), so
        # mark the binary current or every later run would rebuild. Use the build's start
        # time: a source saved during the build stays newer and rebuilds next run.
        touch -r "$stamp" "$bin"
    fi

    cleanup
    trap - EXIT INT TERM HUP
fi
exec "$bin" "$@"
