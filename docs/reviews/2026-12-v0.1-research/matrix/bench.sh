#!/bin/sh
# bench.sh BIN 'break-spec' [args...]: first stop, cold (own empty cache) / warm, and LLDB. Prints real s and peak RSS MB.
B=$1; S=$2; L=$3; shift 3
C=$(mktemp -d); T=${LIMIT:-100}
m(){ n=$1; shift; /usr/bin/time -l perl -e 'alarm shift; exec @ARGV' $T "$@" >$C/$n.out 2>$C/$n.err </dev/null; awk -v n=$n '/ real /{r=$1}/maximum resident/{m=$1}/peak memory/{p=$1}END{printf "%-14s %6.2fs rss %5.0fMB\n",n,r,m/1048576}' $C/$n.err; }
export XDG_CACHE_HOME=$C/cache; mkdir -p $C/cache
m ferros-launch  ferros launch --no-tui -c registers "$B" -- "$@"
m ferros-cold    ferros launch --no-tui -c "break $S" -c continue -c bt -c locals "$B" -- "$@"
m ferros-warm    ferros launch --no-tui -c "break $S" -c continue -c bt -c locals "$B" -- "$@"
m ferros-warm5n  ferros launch --no-tui -c "break $S" -c continue -c next -c next -c next -c next -c next "$B" -- "$@"
unset XDG_CACHE_HOME
m lldb           /usr/bin/lldb -b -o "$L" -o run -o bt -o 'frame variable' -- "$B" "$@"
/usr/bin/grep -hE "^stopped|^error|not |^  [a-z_:<]+ at" $C/ferros-warm.out $C/ferros-warm.err | head -4 | cut -c1-200; /usr/bin/grep -m1 'stop reason' $C/lldb.out | cut -c1-150
du -sh $C/cache | cut -f1; echo "logs $C"
