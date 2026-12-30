import sys,os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
import bench,subprocess
from concurrent.futures import ThreadPoolExecutor as P
jobs={}
for crate in ('ferros-core','ferros-mcp','ferros'):
    for n,(t,tc,tgt,cmd) in bench.tools(crate).items():
        if t=='cargo' and n!='affected':  # the tests phase warms test-affected itself
            c=cmd.split(' -- ')[0]; c+='' if 'no-run' in c or 'check' in c else ' --no-run'; jobs.setdefault(tgt,[]).append((tc,c))
def go(kv):
    tgt,l=kv; out=[]
    for tc,c in dict.fromkeys(l):
        r=subprocess.run(c.split(),cwd=bench.T['cargo'],env=bench.env(tc,tgt),capture_output=True,text=True); out.append((tgt,c,r.returncode,r.stderr[-200:] if r.returncode else ''))
    return out
with P(3) as p:
    for o in p.map(go,jobs.items()):
        for x in o: print(*x)
