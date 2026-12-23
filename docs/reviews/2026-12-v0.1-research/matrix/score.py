import json,re,os,glob,sys
sys.path.insert(0,os.path.dirname(__file__)); import run
R=run.R
def fsplit(o):
    """ferros output -> list of (cmd,text)"""
    parts=re.split(r'^\(ferros\) (.*)$',o,flags=re.M); return [(parts[i],parts[i+1]) for i in range(1,len(parts),2)]
def fstops(o):
    res=[];cur=None
    for cmd,t in fsplit(o):
        if cmd=='continue':
            m=re.search(r'^stopped: (.*)\n\s+(\S.*?) at (\S+):(\d+)$',t,re.M)
            cur={'fn':m[2],'line':int(m[4]),'v':{}} if m else None
            if cur: res.append(cur)
        elif cmd=='locals' and cur is not None:
            for l in t.split('\n'):
                m=re.match(r'^([a-z_0-9]+): (.*?) = (.*)$',l)
                if m: cur['v'][m[1]]=re.sub(r' #\d+$','',m[3])
    return res
def lstops(o):
    res=[];cur=None
    for l in o.split('\n'):
        m=re.search(r'frame #0: \S+ \S+?`(.*) at (\S+?):(\d+)',l)
        if m and l.strip().startswith('frame #0') : cur={'fn':m[1],'line':int(m[3]),'v':{}}; res.append(cur); continue
        m=re.match(r'^\((.*)\) ([a-z_0-9]+) = (.*)$',l)
        if m and cur is not None: cur['v'].setdefault(m[2],m[3])
        m=re.match(r'^\((.*)\) ([a-z_0-9]+) = *$',l)
    return res
T={'process':[dict(scale='3',area='42',scaled='126',label='"widget-126"',len='10')],
 'generic':[dict(item='1',widened='1',total='100',bias='100'),dict(item='2',widened='2',total='101',bias='100'),dict(item='3',widened='3',total='103',bias='100'),dict(item='4',widened='4',total='106',bias='100'),dict(item='5',widened='5',total='0',bias='0'),dict(item='6',widened='6',total='5',bias='0')],
 'closure':[dict(n='1',shifted='4',offset='3'),dict(n='3',shifted='6',offset='3'),dict(n='5',shifted='8',offset='3')],
 'parse':[dict(value='41',text='" 41 "')]}
def norm(v):
    if v is None: return None
    v=re.sub(r'^&?0x[0-9a-f]+ -> ','',v)
    v=re.sub(r"^'\\x0(\d)'$",r'\1',v); v=re.sub(r"^'(\\x..|.)'$",lambda m:str(int(m[1][2:],16)) if m[1].startswith('\\x') else m[1],v)
    return v
def cell(stops,truth,tool):
    if not stops: return 'NOSTOP'
    ok=un=0;bad=[]
    for i,s in enumerate(stops):
        t=truth[i] if i<len(truth) else None
        if t is None: bad.append(f'extra stop#{i+1} L{s["line"]}'); continue
        for k,e in t.items():
            v=norm(s['v'].get(k))
            if v is None: un+=1
            elif 'unavailable' in v or 'not available' in v or 'optimized' in v or v.startswith('0x') and e.isdigit() and tool=='L': un+=1
            elif v==e: ok+=1
            else: bad.append(f'{k}={v[:28]}≠{e}@{i+1}')
    h='' if len(stops)==len(truth) else f'{len(stops)}/{len(truth)}hits '
    ln='' if all(True for s in stops) else ''
    return f'{h}ok{ok} n/a{un}'+(' BAD '+','.join(bad[:4]) if bad else '')
if __name__=='__main__':
    for cfg in run.C:
        n=cfg[0]; d=json.load(open(f'{R}/logs/{n}.json'))
        print('##',n)
        for k in T:
            f=fstops(d[f'F|{k}'][0]); l=lstops(d[f'L|{k}'][0])
            print(f'  {k:8} F: {cell(f,T[k],"F"):60} L: {cell(l,T[k],"L")}')
