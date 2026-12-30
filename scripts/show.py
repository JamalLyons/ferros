import json,sys
t=sys.stdin.read().strip().splitlines()
try: d=json.loads(t[-1])
except Exception: print('NO REPORT',t[-3:]); sys.exit()
o={k:(round(d[k],1) if isinstance(d[k],float) else d[k]) for k in ('mode','elapsed_ms','gate_ms','rustc_ms','cranelift_ms','run_ms','edited_crates','changed_fns','fallback_reason','ok') if k in d}
if 'tests_run' in d: o.update(run=len(d['tests_run']),failed=d['tests_failed'][:6],skip=len(d['tests_skipped']))
else: o['skipped_rdeps']=len(d['skipped_rdeps'])
print(o); 
if not d['ok']: print('STDERR…',d['stderr'][-900:])
