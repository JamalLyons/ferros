#!/usr/bin/env python3
"""precision.py GOLD CAND ROOT: quality of the only mark a user must be able to trust, 'moved/dropped at line N'."""
import sys,collections; sys.argv,a=[sys.argv[0]]+sys.argv[1:4],sys.argv
src=open(__file__.replace('precision','compare')).read().split("t=collections.Counter()")[0]; exec(src)
c=collections.Counter(); bad=[]
nd={}
for q in glob.glob(g+'/*.json'):
    for f in json.load(open(q))['functions']:
        fl=os.path.relpath(f['file'],root) if os.path.isabs(f['file']) else f['file']
        for v in f['vars']: nd[(fl,v[0],v[1])]=v[4]
for p in set(G)&set(K):
    for v,cs in K[p].items():
        gs=G[p].get(v)
        if gs is None or gs[0]=='ambiguous': continue
        cm=cs[0]=='uninit' and (cs[1] or cs[2]); gm=gs[0]=='uninit' and (gs[1] or gs[2])
        if cm: c['cand moved'] +=1; c['cand moved, gold '+gs[0]]+=1; c['same line']+=int(cs[1:2]==gs[1:2])
        if cm and nd.get((p[0],)+v): c['drop-glue types only: cand moved, gold '+gs[0]]+=1
        if cm and gs[0]!='uninit': bad.append((p,v,cs[:4],gs[:4]))
        if gm: c['gold moved']+=1; c['gold moved, cand '+cs[0]]+=1
        if cs[0]=='maybe' and cs[1]: c['cand maybe-moved, gold '+gs[0]]+=1
        if cs[0]=='partial': c['cand partial, gold '+gs[0]]+=1
gm=sum(1 for p in G for v,s in G[p].items() if s[0]=='uninit' and (s[1] or s[2]))
print('gold moved marks overall',gm); 
for k,v in sorted(c.items()): print('  ',k,v)
for b in bad[:12]: print('   BAD',b, open(os.path.join(root,b[0][0])).read().split('\n')[b[0][1]-1].strip()[:80])
