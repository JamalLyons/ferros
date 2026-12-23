#!/bin/sh
# usage: run.sh <count> <seed>: Ferros's native evaluator against rustc on random expressions
B=$(cd "$(dirname "$0")/.." && pwd); cd "$B/oracle"; python3 gen.py "$1" "$2"
rustc -g --edition 2024 truth.rs -o truth 2>&1 | grep -A6 '^error' | head -20
[ -x truth ] || exit 1; ./truth > truth.txt; rm -f truth
EXPRS="$B/oracle/exprs.txt" perl -e 'alarm shift; exec @ARGV' 40 "$B/bin/spike_call" "$B/debuggee/target/debug/calltarget" native | grep '^N ' > native.txt
python3 - <<'P'
import re
ex=open('exprs.txt').read().split('\n'); tr=dict(l.rstrip('\n').split('\t') for l in open('truth.txt')); nat=[re.sub(r'  \[[^\]]*s\]$','',l.rstrip('\n').split('  =>  ',1)[1]) for l in open('native.txt')]
same=pan=ref=0; bad=[]
for i,(e,n) in enumerate(zip(ex,nat)):
    t=tr.get(str(i))
    if n==t: same+=1
    elif t=='PANIC' and n.startswith('ERR attempt'): pan+=1
    elif n.startswith('ERR'): ref+=1; bad.append(('refused',e,t,n))
    else: bad.append(('WRONG',e,t,n))
print(f'{len(nat)} expressions: {same} same value, {pan} rustc panics and Ferros refuses with the panic, {ref} refused though rustc has a value, {sum(b[0]=="WRONG" for b in bad)} WRONG')
for b in sorted(bad,key=lambda b:(b[0]!='WRONG',len(b[1])))[:12]: print(' ',*b,sep=' | ')
P
