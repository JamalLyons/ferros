#!/bin/bash
# Hot patching on carnage's own fixture (REPORT.md section 2 and 8): does it run, and does a failing test survive?
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"
F=crates/bench-core/src/lib.rs; S=$EV/ws/bw3; M=$EV/ws/mod
[ -d "$EV/carnage/fixtures/bench-ws" ] || { echo "run setup.sh first"; exit 2; }
rm -rf "$S" "$M"; mkdir -p "$S"
echo "## fixture as shipped: the nested macro blocks hot patching"
bash "$H/hp.sh" as-shipped "$EV/root/bin/carnage" "$EVAL_STABLE" "$EV/carnage/fixtures/bench-ws" CARNAGE_X=1
cp -R "$EV/carnage/fixtures/bench-ws/." "$S/"
perl -0pi -e 's/make_record!\((\d+), ("\w+"), (\d+), (\d+)\)/Record { id: $1, label: $2.into(), weight: $3, bonus: $4 }/g' "$S/$F"
echo "## macro calls replaced by struct literals: baseline, passing edit, failing edit, repair"
bash "$H/hp.sh" stablehost-stablews "$EV/root/bin/carnage" "$EVAL_STABLE" "$S" CARNAGE_X=1
bash "$H/hp.sh" stablehost-nightlyws-nocranelift "$EV/root/bin/carnage" "$EVAL_NIGHTLY" "$S" CARNAGE_NO_CRANELIFT=1
bash "$H/hp.sh" stablehost-nightlyws "$EV/root/bin/carnage" "$EVAL_NIGHTLY" "$S" CARNAGE_X=1
bash "$H/hp.sh" nightlyhost-nightlyws "$EV/root-nightly/bin/carnage" "$EVAL_NIGHTLY" "$S" CARNAGE_X=1
echo "## same function moved out of lib.rs"
cp -R "$S" "$M"; rm -rf "$M/target"; cd "$M" || exit 2
python3 -I - <<'P'
import re
p='crates/bench-core/src/lib.rs'; s=open(p).read(); s=re.sub(r'base\.wrapping_add\([^;]*\)\n','base.wrapping_add(1)\n',s); m=re.search(r'((?:///[^\n]*\n|#\[[^\n]*\n)*)fn compute_score_inner\(.*?\n\}\n',s,re.S)
open('crates/bench-core/src/score.rs','w').write('pub(crate) '+m[0][len(m[1]):]); s=s[:m.start()]+'mod score;\nuse score::compute_score_inner;\n'+s[m.end():]; open(p,'w').write(s)
P
usetc "$EVAL_STABLE"; export CARNAGE_HOT_RUNNER_WAIT_SECS=120
nohup carnage daemon -w . > "$EV/logs/mod.log" 2>&1 & sleep 3
t() { carnage test --json -w . 2>/dev/null | python3 -I "$H/show.py" | cut -c1-330; }
t; perl -pi -e 's/wrapping_add\(1\)/wrapping_add(1 + 1 - 1)/' crates/bench-core/src/score.rs; t; carnage stop -w .
