#!/usr/bin/env python3
"""Is this facts file from the same code as this binary?
stamp.py make BIN FACTS.json SRC...  -> writes FACTS.json.stamp (what a facts producer would record)
stamp.py check BIN FACTS.json        -> says match / stale / unknown and why
Stable inputs only: v0 crate id from symbols, debug-map object times (N_OSO), LC_UUID, content hashes of the sources."""
import sys,json,hashlib,subprocess,re,os
def sh(*a): return subprocess.run(a,capture_output=True,text=True).stdout
def uuid(b): return sh('/usr/bin/dwarfdump','--uuid',b).split()[1]
def crate_ids(b,crate):
    c=f'{len(crate)}{crate}'
    return sorted(set(re.findall(r'Cs([0-9A-Za-z]+_)'+c+r'(?![0-9a-z_])',sh('/usr/bin/nm',b))))
def oso(b,crate):
    # N_OSO's own timestamp field is 0 in rustc-linked binaries, so ask the object files it names.
    t=[os.path.getmtime(m[1]) for m in re.finditer(r' OSO (.*)$',sh('/usr/bin/nm','-ap',b),re.M) if re.search(rf'/{crate}[.-]',m[1]) and os.path.exists(m[1])]
    return max(t) if t else None
def h(p):
    try: return hashlib.sha256(open(p,'rb').read()).hexdigest()
    except OSError: return None
if sys.argv[1]=='make':
    b,f,*src=sys.argv[2:]; crate=os.path.basename(b)
    json.dump({'crate':crate,'crate_ids':crate_ids(b,crate),'uuid':uuid(b),'sources':{os.path.abspath(s):h(s) for s in src}},open(f+'.stamp','w'),indent=1)
else:
    b,f=sys.argv[2:4]; s=json.load(open(f+'.stamp')); c=s['crate']
    same=uuid(b)==s['uuid']
    ids=crate_ids(b,c)
    if not set(ids)&set(s['crate_ids']): print(f"stale: crate `{c}` was compiled with other features, profile or compiler (crate id {ids} vs {s['crate_ids']})"); sys.exit(1)
    built=oso(b,c)
    for p,x in s['sources'].items():
        if h(p)!=x: print(f'stale: {os.path.basename(p)} changed after the facts were made (LC_UUID {"same" if same else "differs"})'); sys.exit(1)
        if built is None: print('unknown: no object times in the debug map (packed dSYM or stripped)'); sys.exit(2)
        if os.path.getmtime(p)>built: print(f'unknown: {os.path.basename(p)} was written after the binary was built; rebuild'); sys.exit(2)
    print(f'match (LC_UUID {"same" if same else "differs"}): same crate id, unchanged sources, none newer than the objects')
