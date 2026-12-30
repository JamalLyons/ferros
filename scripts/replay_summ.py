"""replay_summ.py REPLAY.jsonl : totals, medians and disagreements of a replay run."""
import json,statistics as s,collections,sys
R=[json.loads(l) for l in open(sys.argv[1])]; T=['check-ws','check-p','carnage-check','check-p-n','carnage-check-n']
ok=[r for r in R if r['runs']['check-ws']['rc']==0]
print('hunks',len(R),'compile',len(ok),'do not compile alone',len(R)-len(ok))
for t in ('carnage-check','carnage-check-n'):
    print(t,'disagrees with check --workspace on pass/fail:',sum((r['runs'][t]['rc']==0)!=(r['runs']['check-ws']['rc']==0) for r in R),'modes',dict(collections.Counter(r['runs'][t]['mode'] for r in R)))
print('check -p passes where --workspace fails:',sum(r['runs']['check-p']['rc']==0 and r['runs']['check-ws']['rc']!=0 for r in R))
for n,S in (('all',R),('compiling',ok),('not compiling',[r for r in R if r not in ok]),('compiling ferros-core',[r for r in ok if r['crate']=='ferros-core'])):
    if not S: continue
    print('\n',n,len(S))
    for t in T:
        w=[r['runs'][t]['wall'] for r in S]; c=[r['runs'][t]['cpu'] for r in S]; print(f"  {t:16} wall median {s.median(w):.2f} mean {s.mean(w):.2f} total {sum(w):6.1f} | cpu median {s.median(c):.2f} total {sum(c):6.1f} | range {min(w):.2f}-{max(w):.2f}")
for t in ('carnage-check','carnage-check-n'):
    print(t,'faster than check-ws in',sum(r['runs'][t]['wall']<r['runs']['check-ws']['wall']*.95 for r in R),'of',len(R),'; faster than check-p in',sum(r['runs'][t]['wall']<r['runs']['check-p']['wall']*.95 for r in R))
