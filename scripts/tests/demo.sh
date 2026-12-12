#!/bin/sh
# Tests for tools/demo/scripts/fill-lines.sh and final-screen.sh, and that the committed
# tape names no line numbers and fills against the real shipyard sources.
# Usage: just test-scripts
#        sh scripts/tests/demo.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
demo="$script_dir/../../tools/demo"
fill="$demo/scripts/fill-lines.sh"
final="$demo/scripts/final-screen.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/demo-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
failures=0 cases=0

run() {
    rc=0
    out=$("$@" 2>&1) || rc=$?
}

check() {
    cases=$((cases + 1))
    if eval "$2"; then
        :
    else
        failures=$((failures + 1))
        printf 'FAIL %s: %s\n--- output (rc=%s)\n%s\n---\n' "$1" "$2" "$rc" "$out" >&2
    fi
}

mkdir -p "$work/src"
printf 'fn a() {}\nlet x = 1; // the mark\n    y(); // other: mark  \n' >"$work/src/a.rs"
printf 'dup // twice\ndup // twice\n' >"$work/src/b.rs"

printf '# {{LINE:src/a.rs:not filled in comments}}\nType ":b a.rs:{{LINE:src/a.rs:the mark}}"\nType "{{LINE:src/a.rs:other: mark}} {{LINE:src/a.rs:the mark}}"\n' >"$work/ok.tape"
run sh "$fill" "$work/ok.tape" "$work"
check fills-markers '[ "$rc" = 0 ] && [ "$out" = "# {{LINE:src/a.rs:not filled in comments}}
Type \":b a.rs:2\"
Type \"3 2\"" ]'

printf 'Type "{{LINE:src/a.rs:gone}}"\n' >"$work/missing.tape"
run sh "$fill" "$work/missing.tape" "$work"
check missing-marker-fails '[ "$rc" != 0 ] && case $out in *"no line in src/a.rs"*) true;; *) false;; esac'

printf 'Type "{{LINE:src/b.rs:twice}}"\n' >"$work/dup.tape"
run sh "$fill" "$work/dup.tape" "$work"
check duplicate-marker-fails '[ "$rc" != 0 ] && case $out in *"2 lines in src/b.rs"*) true;; *) false;; esac'

printf 'Type "{{LINE:src/nope.rs:x}}"\n' >"$work/nofile.tape"
run sh "$fill" "$work/nofile.tape" "$work"
check missing-file-fails '[ "$rc" != 0 ] && case $out in *"cannot read"*) true;; *) false;; esac'

printf 'Type "{{LINE:src/a.rs:the mark"\n' >"$work/open.tape"
run sh "$fill" "$work/open.tape" "$work"
check unclosed-fails '[ "$rc" != 0 ] && case $out in *unclosed*) true;; *) false;; esac'

# The committed tape: no line numbers outside placeholders, and every marker resolves.
run grep -nE '(\.rs|:b [^ ]*):[0-9]' "$demo/demo.tape"
check tape-has-no-line-numbers '[ "$rc" = 1 ]'
run sh "$fill" "$demo/demo.tape" "$demo"
check tape-fills '[ "$rc" = 0 ] && ! printf "%s" "$out" | grep -v "^#" | grep -q "{{LINE:"'

rule=$(printf '─%.0s' $(seq 80))
printf '$ ferros launch\n%s\n ferros  shipyard · pid 4242   ■ STOPPED  breakpoint 1   thread 7\n│order  0x16fb0e630│\n%s\n ferros  shipyard · pid 4242   ■ STOPPED  panic   thread 3\n│item  0x100b1e│\n%s\n$ \n%s\n' \
    "$rule" "$rule" "$rule" "$rule" >"$work/demo.txt"
run sh "$final" "$work/demo.txt"
check final-screen-is-last-tui-screen-masked '[ "$rc" = 0 ] && [ "$out" = " ferros  shipyard · pid #####   ■ STOPPED  panic   thread ##
│item  0x########│" ]'

printf '$ hello\n%s\n' "$rule" >"$work/shell.txt"
run sh "$final" "$work/shell.txt"
check final-screen-needs-a-tui-screen '[ "$rc" != 0 ]'

if [ "$failures" -ne 0 ]; then
    echo "demo.sh: $failures of $cases cases failed" >&2
    exit 1
fi
echo "demo.sh: $cases cases passed"
