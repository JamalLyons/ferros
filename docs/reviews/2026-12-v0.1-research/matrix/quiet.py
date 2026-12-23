"""Quiet-machine timings: Ferros vs Xcode LLDB. Medians of N runs, own empty cache for cold runs."""
import subprocess,tempfile,os,re,statistics as st,sys,json,shutil,time
H=os.path.expanduser('~/ferros-v01-research'); N=int(os.environ.get('N','3')); S=3
def run(cmd,cache=None,cwd=None,limit=150):
    e=dict(os.environ); 
    if cache: e['XDG_CACHE_HOME']=cache
    p=subprocess.run(['/usr/bin/time','-l']+cmd,capture_output=True,text=True,env=e,cwd=cwd,stdin=subprocess.DEVNULL,timeout=limit)
    r=float(re.search(r'([\d.]+) real',p.stderr)[1]); m=int(re.search(r'(\d+)\s+maximum resident',p.stderr)[1])/1048576
    return r,m,p.stdout
def F(b,cmds,args): 
    c=['ferros','launch','--no-tui']
    for x in cmds: c+=['-c',x]
    return c+[b,'--']+args
def L(b,cmds,args):
    c=['/usr/bin/lldb','-b']
    for x in cmds: c+=['-o',x]
    return c+['--',b]+args
T=[('cond','/tmp/fx/cond','cond.rs:3','cond.rs:3',[]),
   ('ripgrep',H+'/corpus/ripgrep/target/debug/rg','rg::main','rg::main',['x','/dev/null']),
   ('ruff',H+'/corpus/ruff/target/debug/ruff','ruff/src/main.rs:31','ruff/src/main.rs:31',['--version']),
   ('rust-analyzer',H+'/corpus/rust-analyzer/target/debug/rust-analyzer','bin/main.rs:29','bin/main.rs:29',['--version'])]
out={}
for n,b,fs,ls,a in T:
    if len(sys.argv)>1 and n not in sys.argv[1:]: continue
    r={'size_mb':round(os.path.getsize(b)/1048576,1)}
    base=['break '+fs,'continue','bt','locals']
    cold=[]
    for i in range(N if n!='rust-analyzer' else 2):
        d=tempfile.mkdtemp(); os.makedirs(d+'/cache'); cold.append(run(F(b,base,a),d+'/cache')); keep=d if i==0 else keep
        if i: shutil.rmtree(d)
    c=keep+'/cache'
    ok=lambda o:'stopped: breakpoint' in o
    warm=[run(F(b,base,a),c) for _ in range(N)]
    launch=[run(F(b,['registers'],a),c) for _ in range(N)]
    s0=[run(F(b,base[:2],a),c) for _ in range(N)]
    s10=[run(F(b,base[:2]+['next']*S,a),c) for _ in range(N)] 
    lb=['b '+ls,'run','bt','frame variable']; 
    ll=[run(L(b,lb,a)) for _ in range(N)]
    l0=[run(L(b,lb[:2],a)) for _ in range(N)]; l10=[run(L(b,lb[:2]+['next']*S,a)) for _ in range(N)]
    med=lambda x,i=0: round(st.median(v[i] for v in x),2)
    r.update(ferros_launch=med(launch),ferros_cold=med(cold),ferros_cold_mb=med(cold,1),ferros_warm=med(warm),ferros_warm_mb=med(warm,1),step_ms=round((med(s10)-med(s0))*1000/S),
      lldb=med(ll),lldb_mb=med(ll,1),lldb_step_ms=round((med(l10)-med(l0))*1000/S),stops=[ok(cold[0][2]),ok(warm[0][2]),'stop reason = breakpoint' in ll[0][2]],
      cache_mb=round(sum(os.path.getsize(os.path.join(p,f)) for p,_,fs_ in os.walk(c) for f in fs_)/1048576))
    shutil.rmtree(keep); out[n]=r; print(n,json.dumps(r),flush=True)
if len(sys.argv)==1 or 'hits' in sys.argv:
    b='/tmp/fx/cond'
    f0=run(F(b,['break cond.rs:3 if i == 3999','continue','print i'],[])); l0=run(L(b,["breakpoint set -f cond.rs -l 3 -c 'i == 3999'",'run','p i'],[]))
    print('conditional 4k hits: ferros',f0[0],'print:',[x for x in f0[2].splitlines() if x.startswith('i:')],'lldb',l0[0],[x for x in l0[2].splitlines() if '3999' in x][-1:])
print('load',os.getloadavg())
