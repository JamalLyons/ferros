#!/bin/bash
# run.sh PHASE... : one phase of the evaluation, with the trees in the state REPORT.md used.
# Phases: check stock tests recheck replay correct cover gate hot repro integration; or stop.
# Timed phases run serially and refuse to start while anything else builds. QUICK=1 does one run of each
# (and 3 replay hunks) to see that the harness works; its numbers mean nothing.
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"; set -uo pipefail
[ -d "$EV/ws/fn" ] || { echo "run.sh: run setup.sh first (EV=$EV)"; exit 2; }
R=$EV/results; L=$EV/logs; CK=check-ws,check-p,carnage-check,check-ws-n,check-p-n,carnage-check-n
n() { [ -n "${QUICK:-}" ] && echo 1 || echo "$1"; }
bench() { python3 "$H/bench.py" "$R/$1.jsonl" "$(n "$2")" "$3" "$4" 2>&1 | tee -a "$L/$1.txt"; }
summ() { python3 -I "$H/summ.py" "$R/$1.jsonl"; }
stop() { # only daemons and drivers that work inside $EV
    for p in $(pgrep -f 'carnage(-driver| daemon)'); do case "$(lsof -a -p "$p" -d cwd -Fn 2>/dev/null | grep '^n')" in "n$(cd "$EV" && pwd -P)"/*) kill "$p";; esac; done; }
# state FC CARNAGE: which branch cargo's tree and carnage's trees are on, then fresh daemons
state() {
    stop; sleep 1; git -C "$EV/ws/fc" checkout -qf "$1"; for d in fs fn; do git -C "$EV/ws/$d" checkout -qf "$2"; done
    bash "$H/daemons.sh"; }
baseline() { # untimed: carnage selects tests only after a green run of the crate
    python3 - "$@" <<'P'
import os,sys; sys.path.insert(0,os.environ['H']); import bench
for c in sys.argv[1:]:
    for t in ('carnage-test-p','carnage-test-p-n'):
        r=bench.run(t,c); print('baseline',c,t,r.get('mode'),r['rc'],r['tests'],r.get('failed'))
P
}
[ $# -gt 0 ] || { sed -n '2,5p' "$0"; exit 2; }
for phase; do echo "=== $phase"; case $phase in
check) state workaround workaround
    bench check 6 priv,pub $CK; bench check 5 method,mcp,bin,testonly,trait,api $CK; summ check
    bench check-trait2 6 trait check-ws,check-p,carnage-check,carnage-check-n; summ check-trait2;;
stock) state stock stock; bench check-stock 5 priv,mcp check-ws,check-p,carnage-check,carnage-check-n; summ check-stock;;
tests) state stock workaround; baseline ferros-core ferros-mcp ferros ferros-test-affected
    # build what test-affected needs before timing it
    python3 -c "
import os,sys; sys.path.insert(0,os.environ['H']); import bench
bench.edit('priv',5,[bench.T['cargo']]); r=bench.run('affected','ferros-core'); bench.revert([bench.T['cargo']]); print('test-affected warm-up',r['rc'],r['tests'],r.get('tail','')[-300:])"
    bench test 3 pub,mcp cargo-test-p,nextest-p,affected,carnage-test-p,cargo-test-p-n,carnage-test-p-n; summ test
    bench test2 3 testonly,trait,bin cargo-test-p,nextest-p,affected,carnage-test-p,carnage-test-p-n; summ test2
    bench test-ta 5 ta cargo-test-p,nextest-p,carnage-test-p,cargo-test-p-n,carnage-test-p-n; summ test-ta;;
recheck) state stock workaround; bench recheck 8 priv2 check-p,carnage-check,check-p-n,carnage-check-n; summ recheck;;
replay) state stock workaround; h=40; [ -z "${QUICK:-}" ] || h=3
    python3 "$H/replay.py" "$R/replay.jsonl" $h 2>&1 | tee -a "$L/replay.txt"; python3 -I "$H/replay_summ.py" "$R/replay.jsonl" | tee "$R/replay-summary.txt";;
correct) state stock workaround; python3 "$H/correct.py" 2>&1 | tee "$L/correct.txt"
    [ -n "${QUICK:-}" ] || python3 "$H/correct_tests.py" 2>&1 | tee "$L/correct-tests.txt";;
cover) state stock workaround; python3 "$H/cover.py";;
gate) rm -rf "$EV/gatestat"; cp -R "$H/gatestat" "$EV/gatestat"
    (usetc "$EVAL_STABLE"; cd "$EV/gatestat" && CARGO_TARGET_DIR=$EV/build/gatestat cargo build -q --release) &&
        "$EV/build/gatestat/release/gatestat" "$EV/ferros" "${SINCE:-2026-12-10 19:50:00 -0500}" | tee "$R/gatestat.txt"
    python3 -I "$H/impl_scan.py" "$EV/ferros";;
hot) bash "$H/hot.sh" 2>&1 | tee "$L/hot.txt";;
repro) rm -rf "$EV/ws/repro-run"; bash "$H/repro.sh" run "$EV/root" 2>&1 | tee "$L/repro.txt";;
integration) state stock workaround; (usetc "$EVAL_STABLE"; cd "$EV/ws/fs" && cargo build -q -p ferros-fixtures && carnage test --json -p ferros-tests -w . > "$L/integ.json" 2> "$L/integ.err"
    python3 -I "$H/show.py" < "$L/integ.json" | cut -c1-1500; sh tools/ferros-dev/run.sh reap --prefix "$PWD/target/" | tail -3);;
stop) stop;;
*) echo "run.sh: no phase $phase"; exit 2;;
esac; done
stop
