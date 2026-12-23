#!/bin/bash
# selfcheck.sh TOOLCHAIN : build the value probe with that toolchain, let Ferros print it, compare with the pinned toolchain's output
export PATH=/opt/homebrew/opt/rustup/bin:$PATH; H=~/ferros-v01-research/spikes/C2/shapes; F=${FERROS:-/opt/homebrew/bin/ferros}
one(){ d=$(mktemp -d); rustup run $1 rustc --edition 2024 -g -Csplit-debuginfo=unpacked -o $d/values ~/ferros-v01-research/matrix/values/values.rs -Awarnings || exit 1
 L=$(/usr/bin/grep -n '// STOP' ~/ferros-v01-research/matrix/values/values.rs | cut -d: -f1)
 $F launch --no-tui --json -c "break values.rs:$L" -c continue -c locals $d/values > $H/sc-$1.json; }
one $1
python3 - $H/sc-1.100.0.json $H/sc-$1.json $1 <<'P'
import json,sys,re
def L(f):
    for l in open(f):
        try: m=json.loads(l)
        except ValueError: continue
        if m.get('type')=='locals': return {v['name']:v['value'] if v['available'] else '<unavailable>' for v in m['data']['variables']}
n=lambda s:re.sub(r'0x[0-9a-f]+','ADDR',s)
a,b=L(sys.argv[1]),L(sys.argv[2]); bad=[k for k in a if n(a[k])!=n(b.get(k,'<gone>'))]
print(f'{sys.argv[3]}: {len(a)} kinds, {len(bad)} print differently'); [print('  ',k,'|',a[k][:50],'|',b.get(k,'<gone>')[:90]) for k in bad[:6]]
P
