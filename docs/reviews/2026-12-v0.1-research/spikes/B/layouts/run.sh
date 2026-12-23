#!/bin/sh
# usage: run.sh <toolchain>: DWARF layout of fmt::Formatter and fmt::Arguments for that rustc
cd "$(dirname "$0")"; t=$1; mkdir -p out
rustup run $t rustc -g --edition 2021 -Csplit-debuginfo=off -Csave-temps=no --emit=obj -o out/$t.o probe.rs 2>/dev/null || { echo "$t build failed"; exit; }
dump() { dwarfdump --debug-info --name "$1" --show-children out/$t.o | awk '/DW_TAG_structure_type|DW_TAG_member/{k=$2} /DW_AT_name/{n=$0; sub(/.*\("/,"",n); sub(/"\).*/,"",n)} /DW_AT_byte_size/{if(k=="DW_TAG_structure_type"&&!s){s=$2}} /DW_AT_data_member_location/{o=$2; gsub(/[()]/,"",o); printf "%s@%s ", n, o} END{print "size" s}'; }
echo "$t Formatter: $(dump Formatter)"
echo "$t FormattingOptions: $(dump FormattingOptions)"
echo "$t Arguments: $(dump Arguments)"
