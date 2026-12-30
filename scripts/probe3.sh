. "$(dirname "${BASH_SOURCE[0]}")/env.sh"; W=$1; usetc $2; [ "$3" = d ] && export PATH=$EV/root/drv/bin:$PATH; shift 3
export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER=/usr/bin/env FERROS_RUNNER_SKIP=1 INSTA_UPDATE=no
cd $EV/ws/$W; git checkout -q -- crates
carnage status -w . --json 2>/dev/null | grep -q pid || { nohup carnage daemon -w . > $EV/logs/probe3-$W.log 2>&1 & until carnage status -w . --json 2>/dev/null | grep -q pid; do sleep .3; done; }
for c in "$@"; do
 f=$(python3 -I - $c <<'P'
import re,sys,glob
c=sys.argv[1]
for f in sorted(glob.glob(f'crates/{c}/src/**/*.rs',recursive=True)):
    if 'test' in f or f.endswith(('lib.rs','main.rs','ffi.rs','/bin/')): continue
    s=open(f).read(); m=re.search(r'\n(#\[[^\n]*\n)?((pub(\(\w+\))? )?fn (\w+)\([^{;<]*\n?\{\n)',s)
    if m and not m.group(1) and 'impl ' not in m.group(2):
        open(f,'w').write(s[:m.end()]+'    std::hint::black_box(7u32);\n'+s[m.end():]) if len(sys.argv)>2 else None
        print(f,m.end()); break
P
); set -- $f; F=$1; O=$2
 echo "== $c baseline ($F)"; carnage test --json -p $c -w . 2>/dev/null | python3 -I $H/show.py | cut -c1-520
 python3 -I -c "
s=open('$F').read(); open('$F','w').write(s[:$O]+'    std::hint::black_box(7u32);\n'+s[$O:])"
 echo "-- $c after body edit"; carnage test --json -p $c -w . 2>/dev/null | python3 -I $H/show.py | cut -c1-520
 git checkout -q -- $F
done
