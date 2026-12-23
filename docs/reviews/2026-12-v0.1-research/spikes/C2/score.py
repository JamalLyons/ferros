#!/usr/bin/env python3
"""score.py FACTS.json PROGRAM [--caller]: compare marks with hand-written truth at every stop(N) of cases.rs.
--caller: stop inside stop() instead and select frame 1 (tests return-address mapping)."""
import sys,re,json;  from overlay import *
T={ # stop: {(var, n-th declaration): expected}; L live, M moved, U unassigned, P partial, ? maybe
1:{'s':'?'},2:{'cur':'L','i':'L'},3:{'cur':'M','i':'L'},4:{'cur':'L'},5:{'s':'M'},6:{'s':'L'},7:{'s':'?'},
8:{'p':'P'},9:{'m':'P','t':'L'},10:{'m':'P?'},11:{'x':'L'},12:{'x':'L','x#1':'L'},13:{'x':'L','x#1':'L','y':'M','y#1':'L'},
14:{'s':'L'},15:{'s':'M','f':'L'},16:{'f':'M','inner':'L'},17:{'f':'M','inner':'M'},18:{'f':'M','g':'M','s':'M'},
19:{'txt':'L','n':'L','r':'M'},20:{'txt':'M','n':'L','r':'M'},21:{'t':'M','u':'L'},22:{'v':'U'},23:{'v':'L'},24:{'v':'?'},
25:{'a':'L','r':'L'},26:{'s':'M'},27:{'s':'L'},28:{'s':'L','old':'L'},29:{'a':'M','b':'L'},30:{'a':'M','b':'L'}}
def cls(l):
    if l is None: return '-'
    return {'live':'L','partly':'P','not':'U','moved':'M','dropped':'M','maybe':'?','ambiguous':'~'}[l.split()[0]]
facts=json.load(open(sys.argv[1])); prog=sys.argv[2]; caller='--caller' in sys.argv
src=open('cases.rs').read().split('\n'); lines={}
for i,l in enumerate(src,1):
    for m in re.finditer(r'\bstop\((\d+)\)',l): lines.setdefault(i,int(m[1]))
if caller: cmds=['break cases::stop']+['continue','bt','frame 1','locals']*60
else: cmds=[f'break cases.rs:{l}' for l in lines]+['continue','bt','locals']*70
r=session(prog,cmds); fr=None; tot={}; seen=set()
for m in r:
    if m.get('type')=='backtrace': fr=m['data']['frames'][1 if caller else 0] if len(m['data']['frames'])>1 else None
    if m.get('type')!='locals' or not fr or not fr.get('location'): continue
    ln=fr['location']['line']; n=lines.get(ln)
    if n is None or n not in T: continue
    vs=m['data']['variables']; an,why=annotate(facts,fr,vs,after=caller); c={}
    for name,lab,v in an:
        k=c.get(name,0); c[name]=k+1; key=name+(f'#{k}' if k else ''); exp=T[n].get(key)
        if exp is None: continue
        got=cls(lab)
        # 'maybe' or no mark where a definite state is known is imprecise, not wrong; a definite wrong state is a FALSE mark.
        res='ok' if got in exp else 'ambig' if got=='~' else 'no-fact' if got=='-' else 'vague' if got=='?' or (got=='P' and exp=='M') else 'MISSED' if got=='L' else 'FALSE'
        tag=(n,key,exp,got,res,fr['function'])
        if tag not in seen:
            seen.add(tag); tot[res]=tot.get(res,0)+1
            if res!='ok' or '-v' in sys.argv: print(f"stop {n:2} {ln}:{fr['location']['column']} {fr['function'][:40]:40} {key:6} expected {exp:2} got {got} [{lab}] {res}  value={str(v['value'])[:40]}")
print('stops reached',len({t[0] for t in seen}),'of',len(T),'totals',tot)
