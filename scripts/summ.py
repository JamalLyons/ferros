import json,sys,statistics as s,collections
g=collections.OrderedDict()
for l in open(sys.argv[1]):
    d=json.loads(l)
    if d['i']==0: continue
    g.setdefault((d['edit'],d['tool']),[]).append(d)
print('| edit | tool | n | wall median (range) s | CPU s | peak MB | outside gate+rustc+run s | exec s | mode | tests | rc |\n|---|---|--:|---|--:|--:|--:|--:|---|--:|---|')
for (e,t),r in g.items():
    w=[x['wall'] for x in r]; m=s.median
    un=[x['elapsed_ms']-x['gate_ms']-x['rustc_ms']-(x.get('run_ms') or 0) for x in r if x.get('elapsed_ms')]
    ex=[x['exec_s'] for x in r if x.get('exec_s')]
    print(f"| {e} | {t} | {len(r)} | {m(w):.2f} ({min(w):.2f}-{max(w):.2f}) | {m(x['cpu'] for x in r):.2f} | {m(x['peak_mb'] for x in r):.0f} | {m(un)/1000 if un else 0:.2f} | {m(ex) if ex else 0:.2f} | {'/'.join(sorted({x.get('mode') or '-' for x in r}))} | {'/'.join(map(str,sorted({x.get('tests',0) for x in r})))} | {'/'.join(map(str,sorted({x['rc'] for x in r})))}{'' if all(x.get('work',True) for x in r) else ' NOWORK'} |")
