#!/bin/sh
# usage: run.sh <debuggee> <scenario>...   runs scenarios in parallel (max 4)
B=$(cd "$(dirname "$0")" && pwd); bin=$1; shift
printf '%s\n' "$@" | xargs -P4 -n1 "$B/one.sh" "$bin"
for s in "$@"; do echo "=== $s"; cut -c1-420 "$B/logs/$s.log"; done
