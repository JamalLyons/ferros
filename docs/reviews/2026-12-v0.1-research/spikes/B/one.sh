#!/bin/sh
# usage: one.sh <debuggee> <scenario>   (40 s guard, log in logs/)
B=$(cd "$(dirname "$0")" && pwd)
perl -e 'alarm shift; exec @ARGV' 40 "$B/bin/spike_call" "$1" "$2" > "$B/logs/$2.log" 2>&1; echo "exit=$?" >> "$B/logs/$2.log"
