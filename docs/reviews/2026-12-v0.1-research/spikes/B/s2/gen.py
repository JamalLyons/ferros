#!/usr/bin/env python3
"""usage: gen.py <outdir> <locals,comma> <expr>
Injects a probe closure before the `// BREAK` line of a COPY of the debuggee's crate and compiles
that copy to an object file with the crate's own rustc flags (same -C metadata, so same symbol names)."""
import sys, re, os, shutil, subprocess, time, shlex
out, locs, expr = sys.argv[1], [l for l in sys.argv[2].split(',') if l], sys.argv[3]
B = os.path.dirname(os.path.dirname(os.path.abspath(__file__))); D = os.environ.get('D', B + '/debuggee')
os.makedirs(out, exist_ok=True); shutil.rmtree(out + '/src', ignore_errors=True); shutil.copytree(D + '/src', out + '/src')
s = open(out + '/src/main.rs').read().split('\n')
i = next(k for k, l in enumerate(s) if '// BREAK' in l)
binds = ' '.join(f'let {l} = unsafe {{ *__ferros::at(&{l}, *__p.add({n})) }};' if os.environ.get('COPY') else f'let {l} = unsafe {{ __ferros::at(&{l}, *__p.add({n})) }};' for n, l in enumerate(locs))
# one line, so every later line keeps its number
s[i] = f'std::hint::black_box(__ferros::reify(&|__p: *const *const (), __o: *mut u8, __n: usize| -> usize {{ #[allow(unused_imports)] use std::io::Write as _; {binds} let mut __c = std::io::Cursor::new(unsafe {{ std::slice::from_raw_parts_mut(__o, __n) }}); let _ = write!(__c, "{{:?}}", {{ {expr} }}); __c.position() as usize }})); ' + s[i]
s.append("mod __ferros { #[inline(never)] pub unsafe fn at<'a, T>(_type_witness: &T, p: *const ()) -> &'a T { unsafe { &*(p as *const T) } }\n#[inline(never)] pub extern \"C\" fn ferros_shim<F: Fn(*const *const (), *mut u8, usize) -> usize>(env: *const F, p: *const *const (), o: *mut u8, n: usize) -> usize { unsafe { (*env)(p, o, n) } }\npub fn reify<F: Fn(*const *const (), *mut u8, usize) -> usize>(_: &F) -> usize { ferros_shim::<F> as extern \"C\" fn(_, _, _, _) -> _ as usize } }")
open(out + '/src/main.rs', 'w').write('\n'.join(s))
cmd = shlex.split(open(D + '/rustc-cmd.txt').read())
drop = {'--out-dir': 1, '--error-format=json': 0, '--emit=dep-info,link': 0, '--force-warn=unused_crate_dependencies': 0}
a, k = [], 0
while k < len(cmd):
    c = cmd[k]
    if c in drop: k += 1 + drop[c]; continue
    if c.startswith('--json='): k += 1; continue
    if c == '-C' and cmd[k + 1].startswith('incremental='): k += 2; continue
    a.append(c); k += 1
a = (['rustup', 'run', os.environ['TC']] if os.environ.get('TC') else []) + a + ['--emit=obj', '-C', 'codegen-units=1', '-Awarnings', '-o', out + '/probe.o']
if os.environ.get('INCR'): a += ['-C', 'incremental=' + out + '/incr']
t = time.time(); r = subprocess.run(a, cwd=out, capture_output=True, text=True)
print(f'rustc exit {r.returncode} in {time.time()-t:.3f}s'); print(re.sub(r'\x1b\[[0-9;]*m', '', r.stderr)[:1500])

if r.returncode == 0:
    # std/dependency functions the program never linked: pull just the archive members that define them
    import glob
    rc = a[:3] if a[0] == 'rustup' else ['rustc']
    sysroot = subprocess.run(rc + ['--print', 'sysroot'], capture_output=True, text=True).stdout.strip()
    libs = glob.glob(sysroot + '/lib/rustlib/aarch64-apple-darwin/lib/*.rlib') + [x.split('=', 1)[1] for x in a if x.endswith('.rlib')]
    t = time.time(); q = subprocess.run(['xcrun', 'ld', '-r', '-arch', 'arm64', '-o', out + '/full.o', out + '/probe.o'] + [l for l in libs if not re.search(r'test|proc_macro|profiler', os.path.basename(l))], capture_output=True, text=True)
    print(f'ld -r exit {q.returncode} in {time.time()-t:.3f}s', q.stderr[:300]); 
    if q.returncode == 0: os.replace(out + '/full.o', out + '/probe.o')
