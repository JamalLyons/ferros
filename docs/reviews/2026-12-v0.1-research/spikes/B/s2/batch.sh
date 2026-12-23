#!/bin/sh
# usage: batch.sh < file of "locals|expr" lines; runs 3 at a time, prints in order
B=$(cd "$(dirname "$0")/.." && pwd); t=$(mktemp -d); n=0
while IFS= read -r l; do n=$((n+1)); printf '%s' "$l" > "$t/$(printf %02d $n).in"; done
ls "$t"/*.in | xargs -P3 -n1 sh -c 'l=$(cat "$1"); '"$B"'/s2/eval.sh "${l%%|*}" "${l#*|}" > "$1.out" 2>&1' _
cat "$t"/*.out | grep -v '^$\|^program end: Some(Exited { code: 0\|^ld -r exit 0\|^rustc exit 0\|^loaded'; rm -rf "$t"
