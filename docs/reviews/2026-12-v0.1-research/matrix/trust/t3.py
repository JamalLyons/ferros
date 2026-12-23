import subprocess,time,signal,os,json
from concurrent.futures import ThreadPoolExecutor as T
def frame(o): b=json.dumps(o); return f'Content-Length: {len(b)}\r\n\r\n{b}'
def case(name,kind,sig):
    out=f'/tmp/srv3-{name}.txt'; d=subprocess.Popen(['./srv',out]); time.sleep(.4)
    log=open(f'/tmp/dbg3-{name}.txt','w')
    f=subprocess.Popen({'dap':['ferros','dap'],'rpc':['ferros','rpc','attach',str(d.pid)],'json':['ferros','attach','--json',str(d.pid)]}[kind],stdin=subprocess.PIPE,stdout=log,stderr=subprocess.STDOUT,text=True,start_new_session=True)
    if kind=='dap':
        for i,(c,a) in enumerate([('initialize',{'adapterID':'f','clientID':'t'}),('attach',{'pid':d.pid}),('configurationDone',{})]):
            f.stdin.write(frame({'seq':i+1,'type':'request','command':c,'arguments':a})); f.stdin.flush(); time.sleep(.5)
    elif kind=='json':
        time.sleep(.7); f.stdin.write('{"id":1,"command":"continue"}\n'); f.stdin.flush()
    elif kind=='rpc':
        time.sleep(.7); f.stdin.write('{"jsonrpc":"2.0","id":1,"method":"continue"}\n'); f.stdin.flush()
    time.sleep(1); n=lambda:sum(1 for _ in open(out)); n0=n()
    if sig=='eof': f.stdin.close()
    else: os.kill(f.pid,sig)
    time.sleep(5.5); d.poll()
    print(f'{name:12} dbg={f.poll()} debuggee={d.returncode} lines {n0}->{n()} done={open(out).read().endswith("done"+chr(10))}',flush=True)
    for p in (d,f):
        try:p.kill()
        except Exception:pass
J=[(f'{k}-{n}',k,s) for k in('dap','rpc','json') for n,s in(('term',signal.SIGTERM),('eof','eof'))]
with T(6) as e: list(e.map(lambda a:case(*a),J))
