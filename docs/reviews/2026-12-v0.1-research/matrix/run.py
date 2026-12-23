#!/usr/bin/env python3
"""Build probe under many profiles, ask ferros and lldb the same questions, compare with known truth.
usage: run.py [-j N] [filter ...]"""
import os,re,subprocess,sys,json,time,shutil
from concurrent.futures import ThreadPoolExecutor
R=os.path.expanduser('~/ferros-v01-research/matrix'); P=R+'/probe'
src=open(P+'/src/main.rs').read().split('\n')
M={m.group(1):i+1 for i,l in enumerate(src) if (m:=re.search(r'// MARK (\w+)',l))}
FERROS=os.environ.get('FERROS','/opt/homebrew/bin/ferros')
S='1.100.0'; N='nightly-2026-12-22'
rel={'CARGO_PROFILE_RELEASE_DEBUG':'2'}
def c(name,tc=S,prof='release',env=None,args=(),flags=None):
    e=dict(rel) if prof=='release' else {}
    e.update(env or {}); 
    if flags: e['RUSTFLAGS']=flags
    return (name,tc,prof,e,list(args))
C=[c('dev-default',prof='dev'),
 c('dev-packed',prof='dev',env={'CARGO_PROFILE_DEV_SPLIT_DEBUGINFO':'packed'}),
 c('dev-split-off',prof='dev',env={'CARGO_PROFILE_DEV_SPLIT_DEBUGINFO':'off'}),
 c('dev-O1',prof='dev',env={'CARGO_PROFILE_DEV_OPT_LEVEL':'1'}),
 c('dev-line-tables',prof='dev',env={'CARGO_PROFILE_DEV_DEBUG':'line-tables-only'}),
 c('dev-limited',prof='dev',env={'CARGO_PROFILE_DEV_DEBUG':'limited'}),
 c('dev-remap',prof='dev',flags=f'--remap-path-prefix={P}=/remapped/probe'),
 c('dev-v0',prof='dev',flags='-Csymbol-mangling-version=v0'),
 c('dev-abort',prof='dev',env={'CARGO_PROFILE_DEV_PANIC':'abort'}),
 c('rel-plain',env={'CARGO_PROFILE_RELEASE_DEBUG':'0'}),
 c('rel-O3'), c('rel-O2',env={'CARGO_PROFILE_RELEASE_OPT_LEVEL':'2'}), c('rel-O1',env={'CARGO_PROFILE_RELEASE_OPT_LEVEL':'1'}),
 c('rel-Os',env={'CARGO_PROFILE_RELEASE_OPT_LEVEL':'s'}), c('rel-Oz',env={'CARGO_PROFILE_RELEASE_OPT_LEVEL':'z'}),
 c('rel-thin',env={'CARGO_PROFILE_RELEASE_LTO':'thin'}), c('rel-fat',env={'CARGO_PROFILE_RELEASE_LTO':'fat'}),
 c('rel-fat-packed',env={'CARGO_PROFILE_RELEASE_LTO':'fat','CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO':'packed'}),
 c('rel-cgu1',env={'CARGO_PROFILE_RELEASE_CODEGEN_UNITS':'1'}),
 c('rel-abort',env={'CARGO_PROFILE_RELEASE_PANIC':'abort'}),
 c('rel-packed',env={'CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO':'packed'}),
 c('rel-strip-debuginfo',env={'CARGO_PROFILE_RELEASE_STRIP':'debuginfo'}),
 c('rel-strip-symbols',env={'CARGO_PROFILE_RELEASE_STRIP':'symbols'}),
 c('nightly-cranelift',tc=N,prof='dev',env={'CARGO_UNSTABLE_CODEGEN_BACKEND':'true','CARGO_PROFILE_DEV_CODEGEN_BACKEND':'cranelift'}),
 c('nightly-buildstd',tc=N,prof='dev',args=['-Zbuild-std=std,panic_unwind','--target','aarch64-apple-darwin']),
 c('nightly-trimpaths',tc=N,prof='dev',env={'CARGO_UNSTABLE_TRIM_PATHS':'true','CARGO_PROFILE_DEV_TRIM_PATHS':'all'}),
 c('nightly-dev',tc=N,prof='dev'), c('nightly-rel',tc=N),
 c('beta-dev',tc='beta',prof='dev'), c('beta-rel',tc='beta')]
C+=[c(f'dev-1.{v}',tc=f'1.{v}',prof='dev') for v in (86,89,91,92,94,96,98,99)]
C+=[c(f'rel-1.{v}',tc=f'1.{v}') for v in (92,96)]
C+=[c('nightlyfull-dev',tc=N,prof='dev',env={'CARGO_PROFILE_DEV_DEBUG':'2'}),
 c('nightlyfull-buildstd',tc=N,prof='dev',env={'CARGO_PROFILE_DEV_DEBUG':'2'},args=['-Zbuild-std=std,panic_unwind','--target','aarch64-apple-darwin']),
 c('nightlyfull-cranelift',tc=N,prof='dev',env={'CARGO_PROFILE_DEV_DEBUG':'2','CARGO_UNSTABLE_CODEGEN_BACKEND':'true','CARGO_PROFILE_DEV_CODEGEN_BACKEND':'cranelift'}),
 c('nightlyfull-trim',tc=N,prof='dev',env={'CARGO_PROFILE_DEV_DEBUG':'2','CARGO_PROFILE_DEV_TRIM_PATHS':'all'}),
 c('b1101-dev',tc='beta-2026-12-13',prof='dev'),c('b1101-rel',tc='beta-2026-12-13'),
 c('dev-1.93',tc='1.93',prof='dev'),c('dev-1.95',tc='1.95',prof='dev'),c('dev-1.97',tc='1.97',prof='dev')]
STOPS=[('process',M['process']),('generic',M['generic_loop']),('closure',M['closure']),('parse',M['parse'])]
def run(cmd,t,env=None,cwd=P):
    t0=time.time()
    try:
        p=subprocess.run(cmd,capture_output=True,text=True,errors='replace',timeout=t,env=env,cwd=cwd,stdin=subprocess.DEVNULL); out=p.stdout+p.stderr; rc=p.returncode
    except subprocess.TimeoutExpired as e: out=((e.stdout or b'').decode(errors='replace')+(e.stderr or b'').decode(errors='replace'))+'\nTIMEOUT'; rc='TIMEOUT'
    return out,rc,time.time()-t0
def one(cfg):
    name,tc,prof,env,args=cfg
    e=dict(os.environ); e.update(env); e['RUSTC']=os.path.expanduser(f'~/.rustup/toolchains/{tc}-aarch64-apple-darwin/bin/rustc'); e['CARGO_TARGET_DIR']=f'{R}/targets/{name}'
    cmd=['rustup','run',tc,'cargo','build','-j2',*args]+(['--release'] if prof=='release' else [])
    out,rc,bt=run(cmd,300,e)
    log=open(f'{R}/logs/{name}.log','w'); log.write(' '.join(cmd)+f'\nenv {env}\n{out}\n')
    if rc!=0: return name,{'build':'FAIL '+out[-300:]}
    trip='aarch64-apple-darwin/' if '--target' in args else ''
    b=f"{R}/targets/{name}/{trip}{'release' if prof=='release' else 'debug'}/probe"
    # ferros: one session per marker, 7 hits each
    def F(a,extra=()):
        l=[]
        for x in a: l+=['-c',x]
        o,rc,t=run([FERROS,'launch','--no-tui',*l,b,*extra],60); log.write(f'\n##### FERROS {a} rc={rc} {t:.2f}s\n{o}\n'); return o,rc,t
    def L(a,extra=()):
        l=[]
        for x in a: l+=['-o',x]
        o,rc,t=run(['/usr/bin/lldb','-b',*l,'--',b,*extra],90); log.write(f'\n##### LLDB {a} rc={rc} {t:.2f}s\n{o}\n'); return o,rc,t
    raw={}
    for k,ln in STOPS:
        raw['F',k]=F([f'break main.rs:{ln}']+['continue','locals','bt 4']*(7 if k!='process' else 1))
        raw['L',k]=L([f'b main.rs:{ln}','run']+['frame variable','bt 4','c']*(7 if k!='process' else 1))
    raw['F','step']=F([f"break main.rs:{M['call_process']}",'continue','step','bt 3','next','next','next','next','next','finish','next','step','next','next','next','next'])
    raw['F','fn']=F(['break process','break generic_sum','break parse','break boom','break <probe::Shape as probe::Area>::area','continue','locals'])
    raw['F','panic']=F(['catch panic','continue','bt','locals'],['--','panic'])
    raw['F','plain']=F(['continue'])
    log.close()
    json.dump({f'{a}|{b_}':v for (a,b_),v in raw.items()},open(f'{R}/logs/{name}.json','w'))
    return name,{'build':f'ok {bt:.0f}s'}
if __name__=='__main__':
    a=sys.argv[1:]; j=3
    if a[:1]==['-j']: j=int(a[1]); a=a[2:]
    todo=[x for x in C if not a or any(re.fullmatch(f,x[0]) for f in a)]
    with ThreadPoolExecutor(j) as ex:
        for n,r in ex.map(one,todo): print(n,r,flush=True)
