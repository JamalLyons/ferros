#!/usr/bin/env python3
"""facts_stable.py FILE.mir FILE.ll SRC > facts.json
Stable-only: moves/init from `--emit=mir` text, positions from `--emit=llvm-ir` text (same basic block names)."""
import re,sys,json,subprocess
mir=open(sys.argv[1]).read(); ll=open(sys.argv[2]).read(); SRC=sys.argv[3] if len(sys.argv)>3 else ''
FILT=subprocess.run(['/usr/bin/which','rustfilt'],capture_output=True,text=True).stdout.strip()
# ---------- LLVM metadata: !N -> (line, col, scope) ----------
loc={m[1]:(int(m[2]),int(m[3] or 0),m[4],m[5]) for m in re.finditer(r'^!(\d+) = (?:distinct )?!DILocation\(line: (\d+)(?:, column: (\d+))?, scope: !(\d+)(?:, inlinedAt: !(\d+))?',ll,re.M)}
sub={m[1]:m[2] for m in re.finditer(r'^!(\d+) = distinct !DISubprogram\((.*)\)$',ll,re.M)}
fil={m[1]:m[2] for m in re.finditer(r'^!(\d+) = !DIFile\(filename: "([^"]*)"',ll,re.M)}
def attr(s,k):
    m=re.search(k+r': (?:"([^"]*)"|!?(\w+))',s); return m and (m[1] if m[1] is not None else m[2])
ns={m[1]:(m[2],m[3]) for m in re.finditer(r'^!(\d+) = !DINamespace\(name: "([^"]*)"(?:, scope: !(\d+))?',ll,re.M)}
# ---------- functions of the .ll defined in SRC ----------
llf={}
for m in re.finditer(r'^define [^\n]*?@"?([\w$.]+)"?\([^\n]*!dbg !(\d+)[^\n]*\{\n(.*?)^\}',ll,re.M|re.S):
    s=sub.get(m[2]); 
    fn_file=fil.get(attr(s,'file') or '','') if s else ''
    if not s or not fn_file.endswith(SRC) or fn_file.startswith(('/rustc','library/')): continue
    path=[]; sc=attr(s,'scope')
    while sc in ns: path.insert(0,ns[sc][0]); sc=ns[sc][1]
    name=attr(s,'name').split('<')[0]; key='::'.join(path[1:]+[name])
    blocks={}; cur=None
    for l in m[3].split('\n'):
        b=re.match(r'^([\w.]+):',l)
        if b: cur=b[1]; blocks[cur]=[]; continue
        if cur is None: cur='start'; blocks[cur]=[]
        t=l.strip()
        if not t or t[0]==';' or t.startswith('#dbg'): continue
        if t.startswith('to label'): 
            d=re.search(r'!dbg !(\d+)',t)
            if d and blocks[cur]: blocks[cur][-1]=(blocks[cur][-1][0],d[1])
            continue
        d=re.search(r'!dbg !(\d+)',t); blocks[cur].append((t,d and d[1]))
    llf.setdefault(key,[]).append((int(attr(s,'line')),blocks,fn_file))
# ---------- MIR text ----------
P=re.compile(r'\b(move|copy) (_\d+|\([^;]*?\))(?=[,;)\]} ]|$)')
def base(p): return int(re.search(r'_(\d+)',p)[1])
def fld(p):
    """first-level path below the local, or '' for the whole local; None if behind a pointer"""
    if '*' in p: return None
    f=re.findall(r'(?: as (\w+)\))?\.(\d+)',p)
    return ''.join((f'::{a}' if a else '')+f'.{b}' for a,b in f)
fns=[]
for m in re.finditer(r'^fn (.+?)\((.*?)\) -> [^\n]*\{\n(.*?)^\}',mir,re.M|re.S):
    name,args,body=m[1],m[2],m[3]
    dbg=[(d[1],d[2].strip()) for d in re.finditer(r'^\s*debug (\S+) => (.*?);',body,re.M)]
    blocks={}
    for b in re.finditer(r'^    bb(\d+)( \(cleanup\))?: \{\n(.*?)^    \}',body,re.M|re.S):
        blocks[int(b[1])]=(bool(b[2]),[x.strip() for x in b[3].strip().split('\n')])
    fns.append((name,args,dbg,blocks))
def effect(st,s,tag):
    """st: {local: {path: (init,uninit,frozenset moves)}}; '' is the whole local"""
    def setp(l,f,v):
        d=st.setdefault(l,{'':(False,True,frozenset())})
        if f=='': st[l]={'':v}
        else: st[l]={**d,f:v}
    # reads first, then the assignment
    asg=re.match(r'^(\(.*?\)|_\d+) = (.*)$',s); rhs=asg[2] if asg else s
    dp=re.match(r'^drop\((.*?)\) ->',s)
    if dp:
        f=fld(dp[1]); 
        if f is not None: setp(base(dp[1]),f,(False,True,frozenset([('d',tag)])))
        return
    for k,p in P.findall(rhs):
        if k=='move':
            f=fld(p)
            if f is not None: setp(base(p),f,(False,True,frozenset([('m',tag)])))
    if asg and not re.match(r'^(StorageDead|StorageLive)',s):
        f=fld(asg[1])
        if f is not None: setp(base(asg[1]),f,(True,False,frozenset()))
def joins(a,b):
    if a is None: return b
    r={}
    for l in set(a)|set(b):
        x=a.get(l,{'':(False,True,frozenset())}); y=b.get(l,{'':(False,True,frozenset())}); r[l]={}
        for f in set(x)|set(y):
            p=x.get(f,x['']); q=y.get(f,y['']); r[l][f]=(p[0]|q[0],p[1]|q[1],p[2]|q[2])
    return r
def succ(t): 
    t=t.split('->',1)[1] if '->' in t else ''
    return [int(x) for x in re.findall(r'(?<!unwind: )\bbb(\d+)',t)]
def norm(n):
    n=re.sub(r'^<impl at [^>]*>::','',n); return re.sub(r'::<.*?>','',n)
out={'schema':1,'producer':'stable mir+llvm-ir text','functions':[]}; skipped=[]
for name,args,dbg,blocks in fns:
    cands=llf.get(norm(name)) or llf.get(norm(name).split('::')[-1] if '<impl' in name else '')
    if not cands or not blocks: skipped.append(name); continue
    vars=[(n,p) for n,p in dbg if p.startswith(('_','(')) ]
    init={int(a):{'':(True,False,frozenset())} for a in re.findall(r'_(\d+):',args)}
    # tags are (block, index); resolved to a source line after alignment
    ins={0:init}; work=[0]; 
    while work:
        b=work.pop(); st=ins[b]
        for i,s in enumerate(blocks[b][1]): 
            st=dict(st); effect(st,s,(b,i))
        for x in succ(blocks[b][1][-1]):
            if x not in blocks or blocks[x][0]: continue
            j=joins(ins.get(x),st)
            if j!=ins.get(x): ins[x]=j; work.append(x)
    pts={}; tagline={}
    for line,lb,_ in cands:
        for lab,instrs in lb.items():
            if lab=='start': b=0
            elif re.fullmatch(r'bb\d+',lab): b=int(lab[2:])
            else: continue
            if b not in blocks or blocks[b][0] or b not in ins: continue
            def snaps(b):
                st=ins[b]; r=[st]
                for i,s in enumerate(blocks[b][1]): st=dict(st); effect(st,s,(b,i)); r.append(st)
                return r
            sn=snaps(b); k=0; seen_term=False
            for t,d in instrs:
                call=re.match(r'(?:%\S+ = )?(?:tail )?(call|invoke) ',t) and '@llvm.' not in t
                if d and d in loc:
                    l=loc[d]
                    while l[3]: l=loc.get(l[3],l[:3]+(None,))
                    stm=blocks[b][1]; n=len(stm)
                    mv=next((i for i,s in enumerate(stm[:-1]) if 'move ' in s),None)
                    if call: before,after,tg=sn[n-1],sn[n],n-1
                    else: before,after,tg=sn[0],sn[n-1],None
                    e=pts.setdefault((l[0],l[1]),([],[])); e[0].append(before); e[1].append(after)
                    if call: 
                        tagline[(b,n-1)]=l[0]
                        for i in range(n): tagline.setdefault((b,i),l[0])
                if call or re.match(r'br |switch ',t):
                    # the MIR successor was fused into this LLVM block when it has no label of its own
                    nx=[x for x in succ(blocks[b][1][-1]) if x in blocks and not blocks[x][0]]
                    if call and len(nx)==1 and f'bb{nx[0]}' not in lb and nx[0] in ins: b=nx[0]; sn=snaps(b)
    def enc(sts):
        m={}
        for vi,(n,p) in enumerate(vars):
            if '*' in p: continue        # coroutine or by-ref capture: state lives behind a pointer
            f=fld(p); l=base(p); vs=[]
            for st in sts:
                d=st.get(l,{'':(False,True,frozenset())}); w=d.get(f,d['']); parts=sorted(k for k,v in d.items() if k!=f and k.startswith(f) and v[1] and not w[1])
                vs.append((w[0],w[1],w[2]|frozenset(x for k in parts for x in d[k][2]),tuple(parts),any(d[k][0] for k in parts)))
            i=any(v[0] for v in vs); u=any(v[1] for v in vs); parts=sorted({n+x for v in vs for x in v[3]})
            if not u and not parts: continue
            amb=len({(v[0],v[1],v[3]) for v in vs})>1
            mv=sorted({tagline.get(t,0) for v in vs for k,t in v[2] if k=='m'}); dr=sorted({tagline.get(t,0) for v in vs for k,t in v[2] if k=='d'})
            m[str(vi)]=['ambiguous' if amb else 'partial' if not u else 'maybe' if i else 'uninit',mv,dr,parts]
        return m
    pos=sorted(p for p in pts if p[0]); 
    if not pos: skipped.append(name); continue
    L0=min(c[0] for c in cands); 
    out['functions'].append({'path':name,'file':cands[0][2] if not SRC else SRC,'lines':[L0,max(p[0] for p in pos)],'generic':len(cands)>1,'vars':[[n,0,0,0,True] for n,_ in vars],
        'points':[[l,c,enc(pts[(l,c)][0]),enc(pts[(l,c)][1])] for l,c in pos]})
print('no positions for:',skipped[:12],file=sys.stderr)
json.dump(out,sys.stdout)
