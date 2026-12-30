. "$(dirname "${BASH_SOURCE[0]}")/env.sh"; W=$1; usetc $2; [ "$3" = d ] && export PATH=$EV/root/drv/bin:$PATH
export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER=/usr/bin/env FERROS_RUNNER_SKIP=1 INSTA_UPDATE=no
cd $EV/ws/$W; git checkout -q -- crates
nohup carnage daemon -w . > $EV/logs/probe-$W.log 2>&1 &
until carnage status -w . --json 2>/dev/null | grep -q pid; do sleep 0.3; done; carnage status -w . | head -3
ed() { python3 -I -c "
import sys; sys.path.insert(0,'$H'); import bench; bench.edit('$1',$2,['$EV/ws/$W'])"; }
n=1000
for k in priv pub mcp bin testonly trait api; do n=$((n+1)); ed $k $n; echo "== check $k"; carnage check --json -w . 2>/dev/null | python3 -I $H/show.py; done
for p in ferros-core ferros-mcp ferros; do echo "== test -p $p baseline"; carnage test --json -p $p -w . 2>/dev/null | python3 -I $H/show.py; done
for k in priv pub mcp bin testonly; do n=$((n+1)); ed $k $n; case $k in mcp) p=ferros-mcp;; bin) p=ferros;; *) p=ferros-core;; esac; echo "== test -p $p after $k"; carnage test --json -p $p -w . 2>/dev/null | python3 -I $H/show.py; done
carnage status -w . --json; grep -v '^ ' $EV/logs/probe-$W.log | head -20
