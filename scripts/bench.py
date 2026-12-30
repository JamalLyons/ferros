"""Edit-loop benchmark. Applies one distinct edit to every tree, then runs each tool on it, serially.
usage: bench.py OUT.jsonl RUNS EDIT[,EDIT...] TOOL[,TOOL...]
CPU: wait4 of the command (its reaped descendants) + for carnage the growth of the daemon's own time, its reaped
children's time and its resident driver's time (proc_pid_rusage). Memory: peak summed phys_footprint of the
command's process tree plus the daemon's, sampled every 15 ms."""
import ctypes,json,os,re,subprocess,sys,time,threading
EV=os.environ.get('EV') or os.path.expanduser('~/carnage-eval'); lib=ctypes.CDLL('/usr/lib/libproc.dylib'); libc=ctypes.CDLL(None)
class RI(ctypes.Structure):
    _fields_=[('uuid',ctypes.c_uint8*16)]+[(n,ctypes.c_uint64) for n in ('user','sys','idle','intr','pagein','wired','resident','phys','start','exitt','cuser','csys','cidle','cintr','cpagein','celapsed','dr','dw')]+[('pad',ctypes.c_uint64*60)]
class TB(ctypes.Structure): _fields_=[('n',ctypes.c_uint32),('d',ctypes.c_uint32)]
tb=TB(); libc.mach_timebase_info(ctypes.byref(tb)); TICK=tb.n/tb.d/1e9
def ri(pid):
    r=RI(); return r if lib.proc_pid_rusage(pid,4,ctypes.byref(r))==0 else None
def kids(pid):
    b=(ctypes.c_int*4096)(); n=lib.proc_listchildpids(pid,b,ctypes.sizeof(b)); return list(b[:max(n,0)])
def tree(pid):
    out=[];st=[pid]
    while st:
        p=st.pop(); out.append(p); st+=kids(p)
    return out
def daemon_cpu(pid):
    r=ri(pid); t=(r.user+r.sys+r.cuser+r.csys)*TICK if r else 0
    for k in kids(pid):
        q=ri(k)
        if q: t+=(q.user+q.sys+q.cuser+q.csys)*TICK
    return t
T={'cargo':f'{EV}/ws/fc','carnage':f'{EV}/ws/fs','carnage-n':f'{EV}/ws/fn'}
C='crates/ferros-core/src/'
# name: (crate, file, anchor regex after which a statement is inserted)
E={'priv':('ferros-core',C+'symbols/lines.rs',r'\nfn push_path\([^{]*\n\{\n'),
 'pub':('ferros-core',C+'symbols/lines.rs',r'    pub fn line_at_address\([^{]*\n    \{\n'),
 'method':('ferros-core',C+'symbols/lines.rs',r'    fn resolve_file\([^{]*\n    \{\n'),
 'priv2':('ferros-core',C+'symbols/functions.rs',r'\n(?:pub\(\w+\) )?fn \w+\([^{;<]*\n\{\n'),
 'ta':('ferros-test-affected','crates/ferros-test-affected/src/values.rs',r'\nfn is_measure\([^{]*\n\{\n'),
 'mcp':('ferros-mcp','crates/ferros-mcp/src/session.rs',r'\npub\(crate\) fn compact_json\([^{]*\n\{\n'),
 'bin':('ferros','crates/ferros/src/repl/output.rs',r'\npub fn hexdump\([^{]*\n\{\n'),
 'testonly':('ferros-core',C+'symbols/lines.rs',r'    fn push_path_keeps_rooted_parts_and_joins_relative_ones\(\)\n    \{\n'),
 'trait':('ferros-core',C+'session/breakpoints.rs',r'\nimpl fmt::Display for HitCondition\n\{\n    fn fmt\([^{]*\n    \{\n'),
 'api':('ferros-core',C+'symbols/lines.rs',None)}
def edit(kind,n,trees):
    crate,f,a=E[kind]
    for t in trees:
        p=f'{t}/{f}'; s=open(p).read()
        s=re.sub(r' *std::hint::black_box\(\d+u32\);\n','',s); s=re.sub(r'\n/// Eval\.\npub fn carnage_eval_\d+\(\) \{\}\n','',s)
        if a is None:
            m=re.search(r'\nfn push_path\(',s); s=s[:m.start()]+f'\n/// Eval.\npub fn carnage_eval_{n}() {{}}\n'+s[m.start():]
        else:
            m=re.search(a,s); assert m,(kind,f); s=s[:m.end()]+f'        std::hint::black_box({n}u32);\n'+s[m.end():]
        open(p,'w').write(s)
def revert(trees):
    for t in trees: subprocess.run(['git','-C',t,'checkout','-q','--','crates'],check=True)
S=os.environ.get('EVAL_STABLE','1.100.0'); N=os.environ.get('EVAL_NIGHTLY','nightly-2026-12-22')
def tools(crate):
    x=' -- --test-threads=1' if crate=='ferros' else ''
    ck='cargo check --workspace'; cp=f'cargo check -p {crate}'
    return {
     # name: (tree, toolchain, target dir, command)
     'check-ws':('cargo',S,'check-ws',ck),'check-p':('cargo',S,'check-p',cp),
     'check-ws-n':('cargo',N,'check-ws-n',ck),'check-p-n':('cargo',N,'check-p-n',cp),
     'carnage-check':('carnage',S,None,'carnage check --json -w .'),'carnage-check-n':('carnage-n',N,None,'carnage check --json -w .'),
     'cargo-test-p':('cargo',S,'test-p',f'cargo test -p {crate} --tests{x}'),'nextest-p':('cargo',S,'nextest-p',f'cargo nextest run --cargo-quiet -p {crate} --all-features'),
     'nextest-p-norun':('cargo',S,'nextest-p',f'cargo nextest run --cargo-quiet -p {crate} --all-features --no-run'),
     'cargo-test-p-norun':('cargo',S,'test-p',f'cargo test -p {crate} --tests --no-run'),
     'cargo-test-p-n':('cargo',N,'test-p-n',f'cargo test -p {crate} --tests{x}'),
     'affected':('cargo',S,'AFFECTED','just test-affected'),
     'carnage-test-p':('carnage',S,None,f'carnage test --json -p {crate} -w .{x}'),'carnage-test-p-n':('carnage-n',N,None,f'carnage test --json -p {crate} -w .{x}')}
def env(tc,tgt):
    e={k:v for k,v in os.environ.items() if not k.startswith(('RUSTFLAGS','CARGO_','RUSTC'))}
    e.update(CARGO_HOME=f'{EV}/home/.cargo',RUSTUP_HOME=f'{EV}/rustup-home',RUSTUP_TOOLCHAIN=tc,RUSTUP_AUTO_INSTALL='0',CARNAGE_CACHE_DIR=f'{EV}/carnage-cache',
      FERROS_DEV_CACHE=f'{EV}/ferros-dev-cache',CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER='/usr/bin/env',FERROS_RUNNER_SKIP='1',INSTA_UPDATE='no',NEXTEST_PROFILE='default',
      PATH=f'{EV}/rustup-home/toolchains/{tc}-aarch64-apple-darwin/bin:{EV}/root/bin:{EV}/root/drv/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin')
    if tgt=='AFFECTED':
        for k in ('CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER','FERROS_RUNNER_SKIP','NEXTEST_PROFILE'): e.pop(k)
        e['NEXTEST_PROFILE']='default'; return e
    if tgt: e['CARGO_TARGET_DIR']=f'{EV}/tgt/{tgt}'
    return e
def dpid(t,tc):
    o=subprocess.run(['carnage','status','--json','-w','.'],cwd=T[t],env=env(tc,None),capture_output=True,text=True).stdout
    return json.loads(o[o.index('{'):])['pid']
def run(tool,crate):
    t,tc,tgt,cmd=tools(crate)[tool]; e=env(tc,tgt); d=dpid(t,tc) if t!='cargo' else None
    c0=daemon_cpu(d) if d else 0; peak=[0]; stop=threading.Event()
    t0=time.perf_counter(); p=subprocess.Popen(cmd.split(),cwd=T[t],env=e,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    def samp():
        while not stop.is_set():
            m=0
            for root in [p.pid]+([d] if d else []):
                for q in tree(root):
                    r=ri(q); m+=r.phys if r else 0
            peak[0]=max(peak[0],m); stop.wait(.015)
    th=threading.Thread(target=samp); th.start(); out={}
    rd=threading.Thread(target=lambda:out.update(err=p.stderr.read())); rd.start(); so=p.stdout.read(); rd.join()
    _,st,ru=os.wait4(p.pid,0); w=time.perf_counter()-t0; p.returncode=os.waitstatus_to_exitcode(st); stop.set(); th.join()
    r=dict(tool=tool,crate=crate,wall=w,cpu=ru.ru_utime+ru.ru_stime+((daemon_cpu(d)-c0) if d else 0),peak_mb=peak[0]/1e6,rc=p.returncode)
    txt=so+out['err']
    if d:
        try:
            j=json.loads(so.strip().splitlines()[-1]); r.update({k:j.get(k) for k in ('mode','elapsed_ms','gate_ms','rustc_ms','cranelift_ms','run_ms','fallback_reason','ok','changed_fns')}); r['tests']=len(j.get('tests_run',[])); r['failed']=j.get('tests_failed')
        except Exception as x: r['parse_error']=(txt[-600:])
    else:
        r['work']=bool(re.search(r'Checking ferros|Compiling ferros|Starting|Summary|running \d+ test',txt)); m=re.findall(r'(\d+) passed',txt); r['tests']=sum(map(int,m))
        x=re.findall(r'finished in ([\d.]+)s',txt)+re.findall(r'Summary \[\s*([\d.]+)s\]',txt); r['exec_s']=sum(map(float,x))
    if r['rc']: r['tail']=txt[-1200:]
    return r
def busy():
    # any build or test on the machine that is not one of our idle daemons/drivers
    o=subprocess.run(['ps','-Axo','pid=,comm='],capture_output=True,text=True).stdout
    return [l for l in o.splitlines() if re.search(r'/(cargo|rustc|cargo-nextest|clippy-driver|rustdoc|swift-build|swift-frontend|ld|just|ferros-fixture\S*)$',l.strip()) ]
if __name__=='__main__':
    outp,runs,eds,tls=sys.argv[1],int(sys.argv[2]),sys.argv[3].split(','),sys.argv[4].split(',')
    b=busy()
    if b: sys.exit('BUSY, not timing:\n'+'\n'.join(b))
    f=open(outp,'a'); seq=int(time.time())%1000000*100
    for ed in eds:
        crate=E[ed][0]; use=tls; trees=sorted({T[tools(crate)[t][0]] for t in use})
        for i in range(runs+1):   # run 0 warms up, reported as warm=0
            seq+=1; edit(ed,seq,trees)
            order=use[i%len(use):]+use[:i%len(use)]
            for t in order:
                r=run(t,crate); r.update(edit=ed,i=i,load=os.getloadavg()[0]); f.write(json.dumps(r)+'\n'); f.flush()
                print(f"{ed:9}{i} {t:19} wall {r['wall']:6.2f} cpu {r['cpu']:6.2f} mem {r['peak_mb']:6.0f} rc {r['rc']} {r.get('mode') or ''} tests={r.get('tests')} {(r.get('fallback_reason') or '')[:70]} {'' if r.get('work',True) else 'NO WORK SEEN'}",flush=True)
        revert(trees)
