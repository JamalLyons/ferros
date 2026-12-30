"""impl_scan.py FERROS : text scan of inherent methods whose impl block is in another file than the type."""
import glob,re,sys
same=other=0
for c in glob.glob(sys.argv[1]+'/crates/*/src'):
    src={f:open(f).read() for f in glob.glob(c+'/**/*.rs',recursive=True)}
    where={}
    for f,s in src.items():
        for m in re.finditer(r'^(?:pub(?:\([^)]*\))? )?(?:struct|enum) (\w+)',s,re.M): where.setdefault(m[1],set()).add(f)
    for f,s in src.items():
        for m in re.finditer(r'^impl (\w+)\n?\s*\{(.*?)^\}',s,re.M|re.S):
            n=len(re.findall(r'^    (?:pub(?:\([^)]*\))? )?fn ',m[2],re.M))
            if f in where.get(m[1],()): same+=n
            elif m[1] in where: other+=n
print('inherent methods (non-generic impls): impl with its type',same,' impl in another file',other)
