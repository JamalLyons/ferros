import sys,os,subprocess,re,collections; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); import bench
e=bench.env(bench.S,'test-p'); 
for i in range(4):
    r=subprocess.run('cargo test -p ferros --tests'.split(),cwd=bench.T['cargo'],env=e,capture_output=True,text=True); f=set(re.findall(r'^test (\S+) \.\.\. FAILED',r.stdout,re.M)); print('cargo test',r.returncode,len(f),sorted(f)[:3])
    if i==0: print('\n'.join(re.findall(r'panicked at .*\n.*',r.stdout)[:4]))
r=subprocess.run('cargo test -p ferros --tests -- --test-threads=1'.split(),cwd=bench.T['cargo'],env=e,capture_output=True,text=True); print('threads=1',r.returncode,re.findall(r'test result.*',r.stdout)[:1])
e=bench.env(bench.S,'nextest-p'); r=subprocess.run('cargo nextest run --cargo-quiet -p ferros --all-features'.split(),cwd=bench.T['cargo'],env=e,capture_output=True,text=True); print('nextest',r.returncode,re.findall(r'Summary.*',r.stderr+r.stdout))
