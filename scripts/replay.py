"""Random real hunks from the last commits, reversed onto HEAD, one at a time. All tools see the same edit; order rotates."""
import sys,os,json,random,subprocess,re,time; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); import bench
from bench import T,S,N,EV
R=f'{EV}/ferros'; g=lambda *a:subprocess.run(['git','-C',R,*a],capture_output=True,text=True).stdout
pool=[]
for c in g('log','--no-merges','-70','--format=%H','--','crates/*/src/*.rs').split():
    for f in g('diff','--name-only','--diff-filter=M',f'{c}^',c,'--','crates/*/src/*.rs').split():
        d=g('diff','-U0',c,f'{c}^','--',f); head,*hs=re.split(r'(?m)^(?=@@ )',d)
        pool+=[(c[:8],f,head+h) for h in hs]
random.seed(20261229); random.shuffle(pool); want=int(sys.argv[2]); out=open(sys.argv[1],'a'); done=0
if bench.busy(): sys.exit('BUSY')
trees=list(T.values()); ap=lambda t,d,*x:subprocess.run(['git','apply','--unidiff-zero','--recount',*x,'-'],cwd=t,input=d,text=True,capture_output=True).returncode==0
bench.revert(trees); print('pool',len(pool))
use=['check-ws','check-p','carnage-check','check-p-n','carnage-check-n']; warmed=set()
for c,f,d in pool:
    if done==want: break
    crate=f.split('/')[1]
    if crate in('ferros-tests','ferros-lints') or not ap(T['cargo'],d,'--check'): continue
    if crate not in warmed:
        for t in ('check-p','check-p-n'): bench.run(t,crate)
        warmed.add(crate)
    for t in trees: assert ap(t,d)
    done+=1; rs={}
    for t in use[done%5:]+use[:done%5]: rs[t]=bench.run(t,crate)
    row=dict(commit=c,file=f,crate=crate,added=d.count('\n+'),runs=rs); out.write(json.dumps(row)+'\n'); out.flush()
    print(done,crate,' '.join(f"{t}={rs[t]['wall']:.2f}{'' if rs[t]['rc']==0 else '!'}" for t in use),rs['carnage-check']['mode'],rs['carnage-check-n']['mode'],flush=True)
    bench.revert(trees)
    for t in use: bench.run(t,crate)
