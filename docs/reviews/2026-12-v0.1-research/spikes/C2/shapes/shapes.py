#!/usr/bin/env python3
"""shapes.py TOOLCHAIN > manifest : DWARF shape of the std types Ferros prints, from that toolchain itself.
No link, no run, no target dir: `rustc --emit=obj` into a temp dir, then read the DIE tree."""
import subprocess,sys,re,tempfile,os,time
tc=sys.argv[1]; t0=time.time(); d=tempfile.mkdtemp(); o=d+'/p.o'; here=os.path.dirname(os.path.abspath(__file__))
R='/opt/homebrew/opt/rustup/bin/rustup'
subprocess.run([R,'run',tc,'rustc','--crate-type=lib','--crate-name=shapes','--edition=2021','-g','-Ccodegen-units=1','--emit=obj','-o',o,here+'/probe.rs','-Awarnings'],check=True); t1=time.time()
die={}; kids={}; stack=[]
for l in subprocess.run(['/usr/bin/dwarfdump','--debug-info',o],capture_output=True,text=True).stdout.split('\n'):
    m=re.match(r'^0x([0-9a-f]+):( +)DW_TAG_(\w+)',l)
    if m:
        k=int(m[1],16); lv=len(m[2]); cur={'tag':m[3],'p':None}; die[k]=cur
        while stack and stack[-1][0]>=lv: stack.pop()
        if stack: cur['p']=stack[-1][1]; kids.setdefault(stack[-1][1],[]).append(k)
        stack.append((lv,k)); continue
    m=re.match(r'^ +DW_AT_(\w+)\s+\((.*)\)$',l)
    if m and die: 
        v=m[2]; r=re.match(r'0x([0-9a-f]+)',v); cur[m[1]]=int(r[1],16) if r else v.strip('"')
def path(k):
    o=[]
    while k is not None and die[k]['tag']!='compile_unit':
        if 'name' in die[k]: o.insert(0,die[k]['name'])
        k=die[k]['p']
    return '::'.join(o)
def tn(k): return f"{die[k]['tag'].replace('_type','')} {path(k)}" if k in die else '?'
want=re.compile(r'^(alloc|std|core|hashbrown)::'); lines=set()
for k,x in die.items():
    if x['tag'] in('structure_type','union_type','typedef','base_type') and (want.match(path(k)) or x['tag']!='structure_type'):
        if x['tag']=='base_type' or x['tag']=='typedef': lines.add(f"{x['tag']} {path(k)} -> {tn(x['type']) if 'type' in x else x.get('encoding')}"); continue
        mem=[f"{die[c].get('name')}@{die[c].get('data_member_location',0)}:{tn(die[c]['type']) if 'type' in die[c] else '?'}" for c in kids.get(k,[]) if die[c]['tag']=='member']
        lines.add(f"{path(k)} size={x.get('byte_size')} {{{', '.join(sorted(mem))}}}")
print('\n'.join(sorted(lines))); print(f'{tc}: compile {t1-t0:.2f}s, read {time.time()-t1:.2f}s, {len(lines)} shapes',file=sys.stderr)
