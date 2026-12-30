import sys,os,re,json,subprocess; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); import bench
W=bench.T['cargo']
def r(c,tgt): return subprocess.run(c.split(),cwd=W,env=bench.env(bench.S,tgt),capture_output=True,text=True).stdout
j=json.loads(r('cargo nextest list --workspace --exclude ferros-tests --exclude ferros-fixtures --all-features --message-format json','nextest-p'))
just={}
for s in j['rust-suites'].values(): just.setdefault(s['package-name'],set()).update((s['binary-name'],t) for t in s['testcases'])
tot=sum(map(len,just.values())); print('just test (nextest part):',tot); miss=0
for p,ts in sorted(just.items()):
    o=r(f'cargo test -p {p} --tests -- --list','test-p'); n=[l[:-6] for l in o.splitlines() if l.endswith(': test')]
    m={t for b,t in ts}-set(n); miss+=len(m); print(f'{p:22} just={len(ts):4} carnage -p={len(n):4} missing={len(m)} {sorted(m)[:3]}')
print('missing in total',miss)
o=subprocess.run('cargo test --workspace --exclude ferros-tests --exclude ferros-fixtures --all-features --doc -- --list'.split(),cwd=W,env=bench.env(bench.S,'nextest-p'),capture_output=True,text=True).stdout
print('doctests run by just test, never by carnage test -p:',len(re.findall(r': test$',o,re.M)))
