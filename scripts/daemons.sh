# restart both daemons with bench.py's own environment
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"
python3 -I - <<'P'
import sys,os,subprocess,time; sys.path.insert(0,os.environ['H']); import bench
for t,tc in (('carnage',bench.S),('carnage-n',bench.N)):
    e=bench.env(tc,None); 
    if t=='carnage': e['PATH']=e['PATH'].replace(f'{bench.EV}/root/drv/bin:','')
    subprocess.run(['carnage','stop','-w','.'],cwd=bench.T[t],env=e,capture_output=True); time.sleep(.5); t0=time.time()
    subprocess.Popen(['carnage','daemon','-w','.'],cwd=bench.T[t],env=e,stdin=subprocess.DEVNULL,stdout=open(f'{bench.EV}/logs/bench-{t}.log','a'),stderr=subprocess.STDOUT,start_new_session=True)
    while True:
        r=subprocess.run(['carnage','status','-w','.','--json'],cwd=bench.T[t],env=e,capture_output=True,text=True)
        if '"pid"' in r.stdout: break
        time.sleep(.1)
    p=bench.dpid(t,tc); q=bench.ri(p); print(t,'ready after %.1fs, daemon+children cpu %.1fs, footprint %.0f MB'%(time.time()-t0,bench.daemon_cpu(p),q.phys/1e6), r.stdout[r.stdout.find('driver_status'):][:90])
P
