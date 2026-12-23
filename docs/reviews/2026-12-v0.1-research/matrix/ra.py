import re,os
src=open(os.path.expanduser('~/ferros-v01-research/matrix/quiet.py')).read().split('T=[')[0]; exec(src)
b=H+'/corpus/rust-analyzer/target/debug/rust-analyzer'; c=tempfile.mkdtemp(); os.makedirs(c+'/cache')
base=['break bin/main.rs:29','continue','bt','locals']
cold=run(F(b,base,['--version']),c+'/cache'); w=[run(F(b,base,['--version']),c+'/cache') for _ in range(3)]
s=[run(F(b,base[:2]+['next']*3,['--version']),c+'/cache') for _ in range(1)]
l=[run(L(b,['b bin/main.rs:29','run','bt','frame variable'],['--version'])) for _ in range(3)]
print('cold',[round(x) if x>50 else x for x in cold[:2]],'warm',[(x[0],round(x[1])) for x in w],'+3 next',s[0][0],'lldb',[(x[0],round(x[1])) for x in l],'stops','stopped: breakpoint' in cold[2],'stop reason = breakpoint' in l[0][2],os.getloadavg())
shutil.rmtree(c)
