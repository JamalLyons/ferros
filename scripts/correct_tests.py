"""Known test-breaking Ferros changes: does carnage test report the failures the sample records?"""
import sys,os,json,subprocess,collections; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); import bench; from correct import *
R=T['carnage']; rows=[]
for k in ('mutations','kinds'):
    for l in open(f"{EV}/ferros/crates/ferros-test-affected/sample/{k}.jsonl"):
        d=json.loads(l); by=collections.defaultdict(set)
        for f in d['failed']:
            b,_,t=f.partition(' '); by[b].add(t)
        rows.append((d,by))
def applies(d): return subprocess.run(['git','apply','--check','--unidiff-zero','--recount','-'],cwd=R,input=d['diff'],text=True,capture_output=True).returncode==0
subprocess.run(['git','checkout','-q','--','crates'],cwd=R)
pick=[]
def want(pred,n,lab):
    c=0
    for d,by in rows:
        if c==n: break
        if pred(d,by) and d['name'] not in [p[1]['name'] for p in pick] and applies(d): pick.append((lab,d,by)); c+=1
src=lambda d: d['diff'].split('+++ b/')[1].split('\n')[0]
want(lambda d,b:'ferros-core' in b and 'ferros-core/src' in src(d) and len(b['ferros-core'])<8,3,'own crate')
want(lambda d,b:'ferros::bin/ferros' in b and 'ferros-core/src' in src(d),2,'core edit, ferros test')
want(lambda d,b:'ferros::bin/ferros' in b and 'ferros-core/src' not in src(d),1,'own bin')
for c,x in (('ferros-core',''),('ferros',' -- --test-threads=1')):
    r=carn(R,S,f'carnage test --json -p {c} -w .{x}'); print('baseline',c,r['mode'],r['ok'],r['ran'],r['failed'])
for lab,d,by in pick:
    subprocess.run(['git','apply','--unidiff-zero','--recount','-'],cwd=R,input=d['diff'],text=True,check=True)
    g=carn(R,S); print(f"\n[{lab}] {d['name'][:110]}\n   check: {g['mode']} ok={g['ok']}  recorded failures: { {k:len(v) for k,v in by.items()} }")
    for c,key,x in (('ferros-core','ferros-core',''),('ferros','ferros::bin/ferros',' -- --test-threads=1')):
        if key not in by and not (c=='ferros-core' and 'core edit' in lab): continue
        r=carn(R,S,f'carnage test --json -p {c} -w .{x}'); got={f.split(' ')[0] for f in (r['failed'] or [])}; exp=by.get(key,set())
        print(f"   test -p {c}: {r['mode']} ok={r['ok']} ran={r['ran']} expected={len(exp)} reported={len(got)} missing={sorted(exp-got)[:3]} extra={sorted(got-exp)[:3]}",flush=True)
    subprocess.run(['git','checkout','-q','--','crates'],cwd=R)
