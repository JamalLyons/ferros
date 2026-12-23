import subprocess,re,sys,os,collections
from concurrent.futures import ThreadPoolExecutor as T
N=int(os.environ.get('N','25')); RC=os.path.expanduser('~/.rustup/toolchains/%s-aarch64-apple-darwin/bin/rustc'%os.environ.get('TC','1.100.0'))
def sh(c,t=100): 
    try: p=subprocess.run(c,capture_output=True,text=True,errors='replace',timeout=t,stdin=subprocess.DEVNULL); return p.stdout+p.stderr
    except subprocess.TimeoutExpired as e: return (e.stdout or b'').decode(errors='replace')+'TIMEOUT'
def norm(v):
    v=v.strip(); v=re.sub(r' #\d+$','',v); v=re.sub(r' \(len: \d+, capacity: \d+\)$','',v); v=re.sub(r'\bfz\w*::','',v); return v
def truth(s): 
    d={}
    for m in re.finditer(r'^@(\d+) (.*)$',s,re.M): d.setdefault(int(m[1]),dict(x.split('=',1) for x in m[2].split(' ; ')))
    return d
def one(a):
    seed,opt=a; src=f'fz{seed}.rs'; b=f'bin/fz{seed}-{opt.replace("=","").replace(" ","")}'; os.makedirs('bin',exist_ok=True)
    e=sh([RC,'-g','--edition','2024','-Awarnings',*('-C'+o for o in opt.split()),src,'-o',b]); 
    if not os.path.exists(b): return a,None,e[-300:],None
    tr=truth(sh([b])); n=len(tr); c=[]
    for _ in range(n): c+=['-c','continue','-c','up','-c','locals']
    o=sh(['ferros','launch','--no-tui','-c',f'break {src[:-3]}::emit',*c,b]); open(b+'.ferros','w').write(o)
    st=collections.Counter(); bad=[]; tag=None; seen=set()
    order=list(tr); i=-1
    for blk in re.split(r'^\(ferros\) ',o,flags=re.M):
        if blk.startswith('continue') and 'stopped: breakpoint' in blk: i+=1; tag=order[i] if i<n else None; seen=set()
        if blk.startswith('locals') and tag is not None:
            for m in re.finditer(r'^(\w+): (.*?) = (.*)$',blk,re.M):
                k,v=m[1],norm(m[3]); t=tr[tag].get(k)
                if t is None or k in seen: continue
                seen.add(k)
                if 'unavailable' in v: st['unavail']+=1
                elif v==t or v==t.replace('.0','') or (re.fullmatch(r'-?[\d.e+-]+',v) and re.fullmatch(r'-?[\d.e+-]+',t) and float(v)==float(t)): st['ok']+=1
                else: st['WRONG']+=1; bad.append((tag,k,m[2],v[:70],t[:70]))
            st['missing']+=len(set(tr[tag])-seen)
            tag=None
    return a,st,bad,(i+1,n)
if __name__=='__main__':
    seeds=[int(x) for x in sys.argv[1].split(',')]; opts=sys.argv[2:] or ['opt-level=0','opt-level=1','opt-level=2','opt-level=3','opt-level=s']
    for s in seeds: open(f'fz{s}.rs','w').write(subprocess.run([sys.executable,'gen.py',str(s),str(N)],capture_output=True,text=True,check=True).stdout)
    tot=collections.defaultdict(collections.Counter)
    with T(3) as ex:
        for (s,o),st,bad,h in ex.map(one,[(s,o) for s in seeds for o in opts]):
            if st is None: print(s,o,'BUILD',bad); continue
            tot[o]+=st; print(s,o,dict(st),'stops',h,flush=True)
            for b in bad[:3]: print('    WRONG',b)
    print('TOTAL'); [print(' ',o,dict(c)) for o,c in tot.items()]
