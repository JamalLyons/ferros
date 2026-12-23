import sys,re
def L(f): return dict((l.split(' size=')[0] if ' size=' in l else l.split(' -> ')[0],l) for l in open(f).read().split('\n') if l)
a,b=L(sys.argv[1]),L(sys.argv[2])
g=[k for k in a if k not in b]; n=[k for k in b if k not in a]; c=[k for k in a if k in b and a[k]!=b[k]]
print(f'{sys.argv[1]} -> {sys.argv[2]}: {len(a)} shapes, gone {len(g)}, new {len(n)}, changed {len(c)}')
P=re.compile(r'^(alloc::(rc|sync|rcs|string|vec|collections)|std::(collections|sync)|core::cell|base_type usize|typedef)')
for t,x in (('gone',g),('new',n)):
    for k in [k for k in x if P.match(k)][:14]: print('  ',t,k[:150])
for k in c[:4]: print('   changed',a[k][:170],'\n        ->',b[k][:170])
