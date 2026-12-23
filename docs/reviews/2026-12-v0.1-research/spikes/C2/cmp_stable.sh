#!/bin/bash
# cmp_stable.sh crate : stable MIR+LLVM facts vs compiler dataflow
C=~/ferros-v01-research/spikes/C2; k=$1; m=$(find $C/targets/rg-mir-ll -name "$k-*.mir" -o -name "$k.mir" | /usr/bin/head -1); l=${m%.mir}.ll
/usr/bin/time -p python3 $C/facts_stable.py $m $l > /tmp/st-$k.json 2>/tmp/st-$k.err; g=$(find $C/out/ripgrep/gold -name "$k-*" | /usr/bin/head -1)
python3 - $k <<'P'
import json,sys
k=sys.argv[1]; d=json.load(open(f'/tmp/st-{k}.json')); print(k,len(d['functions']),'functions')
# this producer has no declaration lines: drop them on both sides by comparing names only when unique
json.dump(d,open(f'/tmp/st-{k}.json','w'))
P
python3 - $g /tmp/st-$k.json <<'P'
import json,sys,collections
def load(p):
    m={}
    for f in json.load(open(p))['functions']:
        names=collections.Counter(v[0] for v in f['vars'])
        for l,c,b,a in f['points']:
            e=m.setdefault((f['file'].split('crates/')[-1],l,c),{})
            for i,v in enumerate(f['vars']):
                if names[v[0]]==1: e[v[0]]=b.get(str(i),['live'])
    return m
G,K=load(sys.argv[1]),load(sys.argv[2]); c=collections.Counter()
for p in set(G)&set(K):
    for v,x in K[p].items():
        y=G[p].get(v)
        if y is None or y[0]=='ambiguous': continue
        if x[0]=='uninit' and x[1]: c['moved mark, gold '+y[0]]+=1
        if y[0]=='uninit' and y[1]: c['gold moved, cand '+x[0]]+=1
print('  common positions',len(set(G)&set(K)),'of gold',len(G),dict(c))
P
/usr/bin/grep real /tmp/st-$k.err
