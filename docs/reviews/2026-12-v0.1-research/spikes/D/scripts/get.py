import sys
def idx(f):
    d={}
    for b in open(f).read().split('\n\n'):
        k={l.split(': ',1)[0]:l.split(': ',1)[1] for l in b.split('\n') if ': ' in l and l[0]!=' '}
        if 'Package' in k: d[k['Package']]=k
    return d
a,b=idx('P0'),idx('P1')
for n in ['libc6','libc6-dev','libgcc-s1','libgcc-13-dev','gcc-14-base','linux-libc-dev']:
    k=b.get(n) or a.get(n)
    if k: print(k['Filename'],k['Version'],file=sys.stdout)
