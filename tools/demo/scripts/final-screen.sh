#!/bin/sh
# Prints the last TUI screen of a VHS text recording, with the parts that change from run
# to run masked, for comparison with tools/demo/demo.golden.txt.
#
# Usage: final-screen.sh DEMO_TXT
#
# VHS writes every screen it saw, each followed by a line of 80 `─`. The last screen that
# shows the status bar (`■ STOPPED`) is the final TUI screen, before the shell comes back.
# Masked: the pid, hexadecimal addresses (ASLR), and thread numbers (rayon's scheduling
# decides which worker prices order 1042). Everything else, the pane layout included, has
# to match.
set -eu

if [ "$#" -ne 1 ]; then
    echo "usage: final-screen.sh DEMO_TXT" >&2
    exit 2
fi
[ -f "$1" ] || { echo "final-screen: no recording at $1" >&2; exit 1; }

rule=$(printf '─%.0s' $(seq 80))
screen=$(awk -v rule="$rule" '
$0 == rule {
    if (screen ~ /■ STOPPED/) last = screen
    screen = ""
    next
}
{ screen = screen $0 "\n" }
END {
    if (screen ~ /■ STOPPED/) last = screen
    if (last == "") {
        print "final-screen: no TUI screen (■ STOPPED) in " FILENAME > "/dev/stderr"
        exit 1
    }
    printf "%s", last
}
' "$1")
printf '%s\n' "$screen" | sed -E \
    -e 's/(pid )[0-9]+/\1#####/g' \
    -e 's/0x[0-9a-f]+/0x########/g' \
    -e 's/(thread )[0-9]+/\1##/g'
