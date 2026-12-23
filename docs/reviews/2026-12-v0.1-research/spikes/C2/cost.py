import subprocess,os,time,sys
C=os.path.expanduser('~/ferros-v01-research/spikes/C2'); R=os.path.expanduser('~/ferros-v01-research/corpus/ripgrep')
def b(name,emit,wrap=True,tc='1.100.0'):
    e=dict(os.environ,CARGO_TARGET_DIR=f'{C}/targets/rg-{name}',RUSTUP_TOOLCHAIN=tc)
    if wrap: e.update(RUSTC_WORKSPACE_WRAPPER=C+'/emitwrap.sh',C2_EMIT=emit)
    def run():
        t=time.time(); p=subprocess.run(['cargo','build','-j4','--workspace'],cwd=R,env=e,capture_output=True,text=True); return time.time()-t,p
    cold,p=run()
    if p.returncode: print(p.stderr[-800:]); return
    ts=[]
    for _ in range(2):
        os.utime(R+'/crates/globset/src/lib.rs'); os.utime(R+'/crates/core/main.rs'); ts.append(run()[0])
    sz=lambda ext:sum(os.path.getsize(os.path.join(d,f)) for d,_,fs in os.walk(f'{C}/targets/rg-{name}') for f in fs if f.endswith(ext))/1e6
    print(f'{name:16} cold {cold:5.1f}s  incremental rebuild after touch {min(ts):4.1f}s  .mir {sz(".mir"):.1f} MB .ll {sz(".ll"):.1f} MB',flush=True)
b('plain','',wrap=False); b('wrap-noemit',''); b('mir','mir'); b('mir-ll','mir,llvm-ir')
