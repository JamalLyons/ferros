import subprocess,time,signal,os,sys
def alive(p): 
    p.poll(); return 'running' if p.returncode is None else f'exit={p.returncode}'
def st(pid): return subprocess.run(['/bin/ps','-o','state=','-p',str(pid)],capture_output=True,text=True).stdout.strip()
def case(name,tool,sig,pre):
    out=f'/tmp/srv-{name}.txt'; d=subprocess.Popen(['./srv',out]); time.sleep(.4)
    cmd=(['ferros','attach','--no-tui',str(d.pid)] if tool=='ferros' else ['/usr/bin/lldb','-p',str(d.pid)])
    f=subprocess.Popen(cmd,stdin=subprocess.PIPE,stdout=open(f'/tmp/dbg-{name}.txt','w'),stderr=subprocess.STDOUT,text=True,start_new_session=True)
    time.sleep(1.2)
    for c in pre: f.stdin.write(c+'\n'); f.stdin.flush(); time.sleep(.7)
    n0=sum(1 for _ in open(out)); 
    if sig=='eof': f.stdin.close()
    elif sig: os.kill(f.pid,sig)
    time.sleep(1.0); s1=st(d.pid); n1=sum(1 for _ in open(out)); time.sleep(5.6)
    print(f'{name:26} debugger={f.poll()} debuggee {alive(d)} state-after={s1!r} lines {n0}->{n1}->{sum(1 for _ in open(out))} done={open(out).read().endswith("done"+chr(10))}',flush=True)
    for p in (d,f):
        try: p.kill()
        except Exception: pass
from concurrent.futures import ThreadPoolExecutor as T
fb='break rare'; K=signal.SIGKILL
J=[('f-running-kill9','ferros',K,[fb,'continue']),('f-stopped-kill9','ferros',K,[fb]),('f-running-term','ferros',signal.SIGTERM,[fb,'continue']),('f-running-hup','ferros',signal.SIGHUP,[fb,'continue']),
('f-stopped-eof','ferros','eof',[fb]),('f-running-eof','ferros','eof',[fb,'continue']),('f-quit','ferros',None,[fb,'quit']),('f-detach','ferros',None,[fb,'detach']),
('l-running-kill9','lldb',K,['b rare','c']),('l-stopped-kill9','lldb',K,['b rare']),('l-running-term','lldb',signal.SIGTERM,['b rare','c'])]
J2=[('r2-hup','ferros',signal.SIGHUP,[fb,'continue']),('r2-hup-nobreak','ferros',signal.SIGHUP,['continue']),('r2-term-stopped','ferros',signal.SIGTERM,[fb]),('l2-hup','lldb',signal.SIGHUP,['b rare','c']),('r2-int','ferros',signal.SIGINT,[fb,'continue'])]
with T(5) as e: list(e.map(lambda a:case(*a),J2))
