"""usage: run.py <worktree>: time rustc on the 59k-line ferros-core crate with a probe function injected and then edited"""
import subprocess, shlex, shutil, sys, time, os
W, L = sys.argv[1], os.path.dirname(os.path.abspath(__file__))
C = L + '/crate'; shutil.rmtree(C, ignore_errors=True); shutil.rmtree(L + '/o', ignore_errors=True); os.makedirs(L + '/o'); shutil.copytree(W + '/crates/ferros-core', C)
cmd = shlex.split(open(L + '/cmd.txt').read()); a, k = [], 0
while k < len(cmd):
    c = cmd[k]
    if c == '--out-dir': k += 2; continue
    if c == '-C' and cmd[k+1].startswith('incremental='): k += 2; continue
    if c.startswith('--emit') or c.startswith('--json') or c.startswith('--error-format') or c.startswith('--force-warn'): k += 1; continue
    a.append(c.replace('crates/ferros-core/src/lib.rs', C + '/src/lib.rs')); k += 1
f = C + '/src/session/mod.rs'; orig = open(f).read()
env = dict(os.environ, CARGO_PKG_VERSION='0.1.0-beta.3', CARGO_MANIFEST_DIR=C)
def go(label, body, extra):
    open(f, 'w').write(orig + (f'\nimpl Session {{ #[inline(never)] pub fn __probe(&self) -> String {{ {body} }} }}\n' if body else ''))
    t = time.time(); r = subprocess.run(a + ['-Awarnings', '--out-dir', L + '/o'] + extra, cwd=W, env=env, capture_output=True, text=True)
    print(f'{label}: exit {r.returncode} {time.time()-t:.2f}s', r.stderr[-300:] if r.returncode else '', flush=True)
if len(sys.argv) > 2 and sys.argv[2] == 'link':
    I = ['-C', 'incremental=' + L + '/o/incl', '--emit=link']
    go('rlib (per-unit objects), incremental, cold cache', 'format!("{:?}", self.state)', I)
    go('rlib, incremental, expression edited', 'format!("{:?}", self.selected)', I)
    go('rlib, incremental, edited again', 'format!("{:?} {}", self.selected, self.threads.len())', I)
    go('rlib, incremental, probe removed', '', I)
    go('rlib, incremental, probe added back', 'format!("{:?}", self.state)', I)
    sys.exit()
I = ['-C', 'incremental=' + L + '/o/incr', '--emit=obj']
go('obj, incremental, cold cache', 'format!("{:?}", self.state)', I)
go('obj, incremental, expression edited', 'format!("{:?}", self.selected)', I)
go('obj, incremental, edited again', 'format!("{:?} {}", self.selected, self.threads.len())', I)
M = ['-C', 'incremental=' + L + '/o/incm', '--emit=metadata']
go('metadata only, incremental, cold', 'format!("{:?}", self.state)', M)
go('metadata only, incremental, edited', 'format!("{:?}", self.selected)', M)
