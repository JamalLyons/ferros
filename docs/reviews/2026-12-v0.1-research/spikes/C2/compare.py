#!/usr/bin/env python3
"""compare.py GOLD_DIR|FILE CANDIDATE.json ROOT : per (file,line,col,variable) agreement with the compiler's dataflow."""
import json,sys,os,glob,collections
g,c,root=sys.argv[1:4]; verbose='-v' in sys.argv
def load(paths):
    m={}
    for p in paths:
        for f in json.load(open(p))['functions']:
            fl=os.path.relpath(f['file'],root) if os.path.isabs(f['file']) else f['file']
            for l,col,b,a in f['points']:
                # key without the function: closures and functions never share a position
                e=m.setdefault((fl,l,col),{})
                for i,v in enumerate(f['vars']): e[(v[0],v[1])]=b.get(str(i),['live'])
    return m
G=load(glob.glob(g+'/*.json') if os.path.isdir(g) else [g]); K=load([c])
t=collections.Counter(); ex=collections.defaultdict(list)
common=set(G)&set(K)
for p in common:
    for v,cs in K[p].items():
        gs=G[p].get(v)
        if gs is None: t['variable unknown to gold']+=1; continue
        k,q=cs[0],gs[0]
        if q=='ambiguous': r='gold ambiguous'
        elif k==q: r='agree '+('live' if k=='live' else 'marked')
        elif k=='ambiguous': r='candidate ambiguous (no mark shown)'
        elif k=='uninit' and q=='live': r='FALSE MARK: live shown as moved/unassigned'
        elif k=='uninit': r=f'overclaim: {q} shown as moved'
        elif k in('maybe','partial') and q=='live': r=f'false hedge: live shown as {k}'
        elif k=='live': r=f'MISSED: {q} shown as live'
        else: r=f'imprecise {q}->{k}'
        t[r]+=1
        if len(ex[r])<400: ex[r].append((p,v,cs,gs))
print(f'gold positions {len(G)}, candidate positions {len(K)}, common {len(common)} ({100*len(common)/max(1,len(G)):.0f}% of gold)')
n=sum(t.values())
for r,k in t.most_common(): print(f'  {k:8} {100*k/n:6.3f}%  {r}')
if verbose:
    for r in ex:
        if r[0].isupper() or r.startswith(('over','false')):
            print('\n##',r)
            seen=set()
            for p,v,cs,gs in ex[r]:
                if (p[0],v) in seen: continue
                seen.add((p[0],v)); 
                if len(seen)>6: break
                try: s=open(os.path.join(root,p[0])).read().split('\n')[p[1]-1].strip()[:90]
                except Exception: s='?'
                print(' ',f'{p[0]}:{p[1]}:{p[2]}',v,'cand',cs[:3],'gold',gs[:3],'|',s)
