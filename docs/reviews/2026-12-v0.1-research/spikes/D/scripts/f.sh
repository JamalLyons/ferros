#!/bin/sh
# f.sh <variant> <scenario> <command>...: one batch session in the VM, 30 s guard
v=$1; s=$2; shift 2; c=""
for x in "$@"; do c="$c --command '$x'"; done
tart exec ferros-v01-linux sh -c "cd /home/admin/w/$v && $ENVV timeout -k 2 30 ../ferros launch --no-tui $c ./demo ${s:+-- $s} 2>&1; echo \"[exit \$?]\""
