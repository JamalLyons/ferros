"""Fault injection, cargo as oracle. Sequence per case: verified green fast-path baseline, broken edit, unchanged repeat, repair."""
import sys,os,re,json,subprocess; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); import bench
from bench import T,S,N,EV,env
C='crates/ferros-core/src/'; L=C+'symbols/lines.rs'
A=r'\nfn push_path\([^{]*\n\{\n'; M=r'    fn resolve_file\([^{]*\n    \{\n'; TB=r'    fn push_path_keeps_rooted_parts_and_joins_relative_ones\(\)\n    \{\n'
cases=[('type error',L,A,'let _x: u32 = "no";'),('type error in method',L,M,'let _x: u32 = "no";'),
 ('borrow error',L,A,'let mut v = vec![1]; let a = &v; v.push(2); drop(a);'),
 ('use after move',L,A,'let s = String::new(); drop(s); drop(s);'),
 ('non-exhaustive match',L,A,'match Some(1) { Some(_) => {} }'),
 ('forbidden unsafe block',L,A,'unsafe { std::hint::assert_unchecked(true) };'),
 ('unconditional panic lint',L,A,'let a = [1, 2, 3]; let _y = a[5];'),
 ('overflow lint',L,A,'let _y: u8 = 255u8 + 1;'),
 ('type error in a test body',L,TB,'let _x: u32 = "no";')]
def put(tree,f,anchor,text):
    p=f'{tree}/{f}'; s=open(p).read()
    if text is not None:
        m=re.search(anchor,s); assert m,f; s=s[:m.end()]+'        '+text+'\n'+s[m.end():]; open(p,'w').write(s)
    else: subprocess.run(['git','-C',tree,'checkout','-q','--','crates'],check=True)
def sh(cmd,tree,tc,tgt=None):
    r=subprocess.run(cmd.split(),cwd=tree,env=env(tc,tgt),capture_output=True,text=True); return r
def carn(tree,tc,cmd='carnage check --json -w .'):
    r=sh(cmd,tree,tc)
    try: d=json.loads(r.stdout.strip().splitlines()[-1])
    except Exception: return dict(mode='NO REPORT',ok=False,codes=[],rc=r.returncode,err=(r.stdout+r.stderr)[-300:])
    return dict(mode=d['mode'],ok=d['ok'],rc=r.returncode,codes=errs(d['stderr']),failed=d.get('tests_failed'),ran=len(d.get('tests_run',[])),why=d.get('fallback_reason'))
def errs(t): return sorted(set(re.findall(r'error(?:\[(E\d+)\])?: (?!could not|aborting)([^\n]{0,60})',t)))[:3]
if __name__=='__main__':
    out=open(f'{EV}/results/correct.jsonl','a'); n=0
    for name,f,a,bad in cases:
        for t,tc,tgt in (('carnage',S,'check-p'),('carnage-n',N,'check-p-n')):
            n+=1; put(T[t],f,a,None); put(T[t],f,a,f'std::hint::black_box({n}u32);'); base=carn(T[t],tc)
            put(T[t],f,a,None); put(T[t],f,a,bad); b1=carn(T[t],tc); b2=carn(T[t],tc)
            put(T['cargo'],f,a,None); put(T['cargo'],f,a,bad); o=sh('cargo check -p ferros-core',T['cargo'],tc,tgt); put(T['cargo'],f,a,None)
            put(T[t],f,a,None); rep=carn(T[t],tc)
            r=dict(case=name,cfg=t,base=base,broken=b1,repeat=b2,oracle_rc=o.returncode,oracle=errs(o.stderr),repair=rep); out.write(json.dumps(r)+'\n'); out.flush()
            v='AGREE' if (b1['ok']==(o.returncode==0)) else 'FALSE GREEN' if b1['ok'] else 'FALSE RED'
            print(f"{v:11} {name:26} {t:9} base={base['mode']}/{base['ok']} broken={b1['mode']}/{b1['ok']} repeat={b2['mode']}/{b2['ok']} cargo_rc={o.returncode} {o.returncode and errs(o.stderr)[0]} carnage={b1['codes'][:1]} repair={rep['mode']}/{rep['ok']}",flush=True)
