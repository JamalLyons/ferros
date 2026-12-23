#!/bin/sh
# usage: [D=<debuggee crate dir> BIN=<its program> MODFN=<function stopped in>] eval.sh <locals,comma> '<expr>': compile the expression in the user's crate, load the object, run it
B=$(cd "$(dirname "$0")/.." && pwd); o=$(mktemp -d "$B/s2/run.XXXXXX")
echo "--- eval [$1]: $2"; python3 "$B/s2/gen.py" "$o" "$1" "$2"
[ -f "$o/probe.o" ] && OBJ="$o/probe.o" LOCALS="$1" perl -e 'alarm shift; exec @ARGV' 40 "$B/bin/spike_call" "${BIN:-$B/debuggee/target/debug/calltarget}" eval 2>&1 | grep -v '^64.5\|^3 2.16' | cut -c1-600
rm -rf "$o"
