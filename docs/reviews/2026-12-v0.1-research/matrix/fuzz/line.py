"""Stop on every `let text` line (mid-function), compare locals with what emit() prints next. Both debuggers."""
import sys,re,os,collections,subprocess
from diff import *
SC={'u8','i16','u32','i32','u64','i64','usize','bool','f64'}
def one(a):
    seed,opt=a; src=f'fz{seed}.rs'; b=f'bin/ln{seed}-{opt.replace("=","").replace(" ","")}-{os.environ.get("TC","")}'
    e=sh([RC,'-g','--edition','2024','-Awarnings',*('-C'+o for o in opt.split()),src,'-o',b]); 
    if not os.path.exists(b): return a,None,e[-300:]
    tr=truth(sh([b])); L=open(src).read().split('\n'); at={i+1:int(re.search(r'emit\((\d+)',L[i+1])[1]) for i,l in enumerate(L) if 'let text =' in l}
    n=len(at)*2; br=[f'break {src}:{l}' for l in at]
    o=sh(['ferros','launch','--no-tui',*sum((['-c',x] for x in br),[]),*(['-c','continue','-c','locals']*n),b])
    l=sh(['/usr/bin/lldb','-b',*sum((['-o',f'b {src}:{x}'] for x in at),[]),'-o','run',*(['-o','frame variable','-o','c']*n),'--',b])
    open(b+'.ferros','w').write(o); open(b+'.lldb','w').write(l)
    F=collections.Counter(); Lc=collections.Counter(); bad=[]; lb=[]; fs={}; ls={}
    line=None
    for m in re.finditer(r'^  \S.*? at \S+?fz\d+\.rs:(\d+)$|^(\w+): (.*?) = (.*)$',o,re.M):
        if m[1]: line=int(m[1]); continue
        if line in at:
            k=(at[line],m[2]); t=tr.get(at[line],{}).get(m[2])
            if t is None or k in fs: continue
            v=norm(m[4]); r='unavail' if 'unavailable' in v else 'ok' if v==t or (re.fullmatch(r'-?[\d.e+-]+',v) and re.fullmatch(r'-?[\d.e+-]+',t) and float(v)==float(t)) else 'WRONG'
            fs[k]=r; F[r]+=1
            if r=='WRONG': bad.append((line,)+k+(m[3],v[:60],t[:60]))
    line=None
    for m in re.finditer(r'^\s*frame #0: .*? at fz\d+\.rs:(\d+)|^\((.*?)\) (\w+) = (.*)$',l,re.M):
        if m[1]: line=int(m[1]); continue
        if line in at:
            k=(at[line],m[3]); t=tr.get(at[line],{}).get(m[3])
            if t is None or k in ls or not re.fullmatch(r'-?[\d.]+|true|false',t): continue
            v=m[4].strip(); mm=re.fullmatch(r"'(\\x..|\\.|.)'",v)
            if mm: v=str(int(mm[1][2:],16)) if mm[1].startswith('\\x') else str(ord(mm[1])) if len(mm[1])==1 else v
            r='unavail' if 'not available' in v or 'no location' in v or 'optimized' in v else 'ok' if v==t or (re.fullmatch(r'-?[\d.e+-]+',v) and re.fullmatch(r'-?[\d.]+',t) and float(v)==float(t)) else 'WRONG'
            ls[k]=r; Lc[r]+=1
            if r=='WRONG': lb.append((line,)+k+(v[:40],t[:40],'ferros:'+fs.get(k,'-')))
    both=collections.Counter((fs[k],ls[k]) for k in ls if k in fs)
    return a,F,(Lc,bad,lb,both)
if __name__=='__main__':
    seeds=[int(x) for x in sys.argv[1].split(',')]; opts=sys.argv[2:] or ['opt-level=1','opt-level=2','opt-level=s']
    for s in seeds: open(f'fz{s}.rs','w').write(subprocess.run([sys.executable,'gen.py',str(s),str(N)],capture_output=True,text=True,check=True).stdout)
    tot=collections.defaultdict(collections.Counter); B=collections.defaultdict(collections.Counter)
    with T(3) as ex:
        for (s,o),F,x in ex.map(one,[(s,o) for s in seeds for o in opts]):
            if F is None: print(s,o,'BUILD',x); continue
            Lc,bad,lb,both=x; tot['F '+o]+=F; tot['L(scalars) '+o]+=Lc; B[o]+=both
            for b in bad[:4]: print('  F-WRONG',s,o,b)
            for b in lb[:3]: print('  L-WRONG',s,o,b)
    for k,c in tot.items(): print(k,dict(c))
    for k,c in B.items(): print('ferros/lldb agreement',k,dict(c))
