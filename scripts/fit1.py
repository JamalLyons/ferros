import sys,os,re; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); from correct import *
t=T['carnage']
E2={'ferros-utils':('crates/ferros-utils/src/session_files.rs',),'ferros-test-affected':('crates/ferros-test-affected/src/map.rs',),'ferros-sdk':('crates/ferros-sdk/src/lib.rs',)}
for c,(f,) in E2.items():
    s=open(f'{t}/{f}').read(); m=[x for x in re.finditer(r'\n(?:pub(?:\([^)]*\))? )?fn (\w+)\([^{;<]*\n\{\n',s) if 'impl ' not in x[0]][0]
    b=carn(t,S,f'carnage test --json -p {c} -w .'); open(f'{t}/{f}','w').write(s[:m.end()]+'    std::hint::black_box(9u32);\n'+s[m.end():])
    r=carn(t,S,f'carnage test --json -p {c} -w .'); print(c,m[1],'| baseline',b['mode'],b['ran'],'| edit',r['mode'],r['ran'],r['why']); put(t,f,None,None)
