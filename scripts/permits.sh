#!/bin/sh
# Runs a command that compiles or runs tests with a share of the machine: its cargo takes
# compile permits from one pool that all worktrees on this Mac share, and nextest runs fewer
# tests at once while other worktrees are active (`ferros-dev jobserver`; CONTRIBUTING.md,
# "Compile permits"). The command replaces this shell, so its pid and exit status are its own.
#
# Runs the command unchanged off macOS, in CI, with FERROS_PERMITS=0, and when the pool cannot
# be set up.
# Usage: sh scripts/permits.sh COMMAND [ARGS...]

set -eu

if [ "$#" -eq 0 ]; then
    echo "usage: scripts/permits.sh COMMAND [ARGS...]" >&2
    exit 2
fi
if [ "${FERROS_PERMITS:-1}" != 0 ] && [ -z "${CI:-}" ] && [ "$(uname -s)" = Darwin ]; then
    root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
    if exports=$(sh "$root/tools/ferros-dev/run.sh" jobserver ensure --client "$$" --worktree "$root"); then
        eval "$exports"
    else
        echo "permits: running without the shared compile permits" >&2
    fi
fi
exec "$@"
