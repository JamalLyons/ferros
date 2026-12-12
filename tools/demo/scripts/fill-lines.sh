#!/bin/sh
# Fills the line numbers into a VHS tape.
#
# Usage: fill-lines.sh TAPE ROOT > FILLED
#
# Each `{{LINE:<file>:<marker>}}` in TAPE becomes the number of the one line in ROOT/<file>
# that ends with the comment `// <marker>`. The file and the marker may not contain `}`;
# the marker may contain spaces and `:` (the file is everything up to the first `:`).
# Comment lines (`#` first) are copied as they are. A missing file, a marker found on no
# line or on more than one, or an unclosed placeholder is an error, so the tape never runs
# with a stale or guessed line.
set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: fill-lines.sh TAPE ROOT" >&2
    exit 2
fi
tape=$1
root=$2
[ -f "$tape" ] || { echo "fill-lines: no tape at $tape" >&2; exit 1; }

awk -v root="$root" '
function fail(message) {
    print "fill-lines: " FILENAME ":" FNR ": " message > "/dev/stderr"
    failed = 1
    exit 1
}
# The line in root/file that ends with `// marker` (trailing spaces ignored).
function marker_line(file, marker,    path, key, tail, n, found, count, text) {
    key = file SUBSEP marker
    if (key in cache) return cache[key]
    path = root "/" file
    if ((getline text < path) < 0) fail("cannot read " path)
    count = 0; n = 1
    do {
        sub(/[ \t]+$/, "", text)
        tail = "// " marker
        if (length(text) >= length(tail) && substr(text, length(text) - length(tail) + 1) == tail) {
            count++; found = n
        }
        n++
    } while ((getline text < path) > 0)
    close(path)
    if (count == 0) fail("no line in " file " ends with \"// " marker "\"")
    if (count > 1) fail(count " lines in " file " end with \"// " marker "\"")
    cache[key] = found
    return found
}
/^[ \t]*#/ { print; next }
{
    out = ""
    rest = $0
    while ((start = index(rest, "{{LINE:")) > 0) {
        stop = index(substr(rest, start), "}}")
        if (stop == 0) fail("unclosed {{LINE: placeholder")
        body = substr(rest, start + 7, stop - 8)
        colon = index(body, ":")
        if (colon == 0) fail("placeholder {{LINE:" body "}} needs <file>:<marker>")
        file = substr(body, 1, colon - 1)
        marker = substr(body, colon + 1)
        if (file == "" || marker == "") fail("placeholder {{LINE:" body "}} needs <file>:<marker>")
        out = out substr(rest, 1, start - 1) marker_line(file, marker)
        rest = substr(rest, start + stop + 1)
    }
    print out rest
}
END { if (failed) exit 1 }
' "$tape"
