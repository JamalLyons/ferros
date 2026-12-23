#!/usr/bin/env python3
"""Connect a facts sidecar to a live Ferros session.
overlay.py FACTS.json PROGRAM SRCFILE LINE... : stop at each line, print locals with move marks.
Uses only `ferros --json` (frame file/line/column) and the sidecar."""
import json,subprocess,sys,os
F=os.environ.get('FERROS','/opt/homebrew/bin/ferros')
def session(prog,cmds,t=120):
    a=[F,'launch','--no-tui','--json']
    for c in cmds: a+=['-c',c]
    p=subprocess.run(a+[prog],capture_output=True,text=True,timeout=t)
    out=[]
    for l in p.stdout.splitlines():
        try: out.append(json.loads(l))
        except ValueError: pass
    return out
def find_fn(facts,line,base):
    c=[f for f in facts['functions'] if os.path.basename(f['file'])==base and f['lines'][0]<=line<=f['lines'][1]]
    return c
def lookup(facts,base,line,col,after=False,skip=()):
    """returns (fn, {varindex: state}) or (None, reason)"""
    c=[f for f in find_fn(facts,line,base) if any(p[0]==line and p[1]==col for p in f['points'])]
    if not c: return None,'no fact for this position'
    c.sort(key=lambda f:f['lines'][1]-f['lines'][0])
    c=[f for f in c if f['lines']==c[0]['lines']]
    if len(c)>1: return None,'position is ambiguous between functions'
    f=c[0]; p=[p for p in f['points'] if p[0]==line and p[1]==col][0]
    b,a=p[2],p[3]
    if not after: return f,b
    m={}
    for k in set(a)|set(b):
        x,y=b.get(k),a.get(k)
        if x==y: m[k]=x
        else:
            z=[s for s in (x,y) if s]
            m[k]=['ambiguous']+[sorted({i for s in z for i in s[n]}) for n in (1,2,3)]
    return f,m
def label(st):
    if st is None: return 'live'
    k,mv,dr,parts=st[:4]
    at=lambda v:'line '+'/'.join(map(str,v))
    if k=='ambiguous': return 'ambiguous'
    if k=='uninit': return ('dropped at '+at(dr) if dr and not mv else 'moved at '+at(mv) if mv else 'not assigned')
    if k=='partial': return 'partly moved ('+', '.join(parts)+') at '+at(mv)
    return 'maybe moved at '+at(mv) if mv or dr else 'maybe not assigned'
def match_vars(fn,names):
    """debugger variable list (declaration order) -> sidecar index, by name then order of declaration"""
    by={}
    for i,v in enumerate(fn['vars']): by.setdefault(v[0],[]).append(i)
    n={}; r=[]
    for x in names:
        k=n.get(x,0); n[x]=k+1
        r.append(by[x][k] if x in by and k<len(by[x]) else None)
    return r
def annotate(facts,frame,variables,after=False):
    loc=frame['location']; base=os.path.basename(loc['file'])
    fn,st=lookup(facts,base,loc['line'],loc.get('column') or 0,after)
    if fn is None: return [(v['name'],None,v) for v in variables],st
    idx=match_vars(fn,[v['name'] for v in variables])
    return [(v['name'],label(st.get(str(i))) if i is not None else None,v) for v,i in zip(variables,idx)],None
def run(facts,prog,src,lines,n=None):
    cmds=[f'break {os.path.basename(src)}:{l}' for l in lines]
    for _ in range(n or len(lines)): cmds+=['continue','bt','locals']
    r=session(prog,cmds); stop=None; fr=None
    for m in r:
        if m.get('type')=='stop': stop=m['data']
        if m.get('type')=='backtrace': fr=m['data']['frames'][0] if m['data']['frames'] else None
        if m.get('type')=='locals' and fr: 
            yield fr,*annotate(facts,fr,m['data']['variables'])
if __name__=='__main__':
    facts=json.load(open(sys.argv[1])); src=open(sys.argv[3]).read().split('\n')
    for fr,an,why in run(facts,sys.argv[2],sys.argv[3],[int(x) for x in sys.argv[4:]]):
        l=fr['location']; print(f"\n{fr['function']} {l['line']}:{l['column']}  {src[l['line']-1].strip()}"+(f'   [{why}]' if why else ''))
        for name,lab,v in an:
            val=v['value'] if v['available'] else '<'+str(v['unavailable_reason'])+'>'
            print(f"  {name:8} = {val[:46]:46}  {'' if lab in(None,'live','ambiguous') else '<- '+lab}")
