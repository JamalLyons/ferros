# hp.sh LABEL CARNAGE_BIN TOOLCHAIN SRC : hot-patch pass, fail, repair on a fixture copy
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"; L=$1; C=$2; usetc $3; export PATH=$EV/root/drv/bin:$PATH CARNAGE_HOT_RUNNER_WAIT_SECS=120 $5
W="$EV/ws/hp-$L"; [ -n "$L" ] || exit 2; rm -rf "$W"; mkdir -p "$W"; cp -R "$4/." "$W/"; rm -rf "$W/target"; cd "$W" || exit 2; F=crates/bench-core/src/lib.rs
perl -0pi -e "s/base\.wrapping_add\([^;]*\)\n/base.wrapping_add(1)\n/" $F
show() { python3 -I -c "
import json,sys
t=sys.stdin.read().strip().splitlines()
try:
  d=json.loads(t[-1]); print('$L',{k:(round(d[k],1) if isinstance(d[k],float) else d[k]) for k in ('mode','elapsed_ms','fallback_reason','ok')}, 'run',len(d['tests_run']),'fail',len(d['tests_failed']))
except Exception: print('$L','NO REPORT',t[-1:])"; }
$C daemon -w . > $EV/logs/hp-$L.log 2>&1 & sleep 4
$C test --json -w . 2>/dev/null| show; $C status -w . | head -1 | cut -c1-150
perl -0pi -e "s/base\.wrapping_add\([^;]*\)\n/base.wrapping_add(1 + 1 - 1)\n/" $F; $C test --json -w . 2>/dev/null| show
perl -0pi -e "s/base\.wrapping_add\([^;]*\)\n/base.wrapping_add(2)\n/" $F; $C test --json -w . 2>/dev/null| show; echo "$L exit"
perl -0pi -e "s/base\.wrapping_add\([^;]*\)\n/base.wrapping_add(1)\n/" $F; $C test --json -w . 2>/dev/null| show
$C stop -w . 2>/dev/null; grep -E 'fatal|disabled|ready' $EV/logs/hp-$L.log
