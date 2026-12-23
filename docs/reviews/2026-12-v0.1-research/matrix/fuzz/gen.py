"""gen.py SEED NFUNCS -> Rust program. Each function mutates locals over 3 stages; emit() prints the truth."""
import random,sys
seed,n=int(sys.argv[1]),int(sys.argv[2]); r=random.Random(seed)
INT=['u8','i16','u32','i32','u64','i64','usize']
print('''use std::hint::black_box as bb;
#[derive(Debug,Clone,Copy,PartialEq)] pub struct Pt { x: i32, y: u64 }
#[derive(Debug,Clone,PartialEq)] pub enum Sh { Unit, Num(u32), Rec { a: i16, b: bool } }
#[inline(never)] pub fn emit(tag: u32, text: &str) { println!("@{tag} {text}"); bb(tag); }''')
def expr(v,t):
    a=r.choice([x for x,y in v if y in INT]) if any(y in INT for _,y in v) else '3'
    if t in INT: return f'(({a} as {t}).wrapping_mul({r.randint(2,9)}).wrapping_add({r.randint(1,99)}))'
    if t=='bool': return f'(({a} as i64) % {r.randint(2,5)} == 1)'
    if t=='f64': return f'(({a} as u16 as f64) * {r.choice(["0.5","1.25","2.0"])})'
    if t=='char': return f"((b'a' + (({a} as u8) % 26)) as char)"
    if t=='Pt': return f'Pt {{ x: {a} as i32, y: ({a} as u64).wrapping_add({r.randint(1,50)}) }}'
    if t=='(u8, i32)': return f'({a} as u8, ({a} as i32).wrapping_sub({r.randint(1,9)}))'
    if t=='Option<i32>': return f'(if ({a} as u32) % 2 == 0 {{ Some({a} as i32) }} else {{ None }})'
    if t=='Sh': return f'(match ({a} as u32) % 3 {{ 0 => Sh::Unit, 1 => Sh::Num({a} as u32), _ => Sh::Rec {{ a: {a} as i16, b: ({a} as u32) % 2 == 0 }} }})'
T=INT+['bool','f64','char','Pt','(u8, i32)','Option<i32>','Sh','String','Vec<i32>']
for i in range(n):
    print(f'{r.choice(["#[inline(never)]","#[inline]","#[inline(always)]"])} pub fn f{i}(p0: u32, p1: i64) -> u64 {{')
    v=[('p0','u32'),('p1','i64')]; muts=[]
    for s in range(3):
        for j in range(r.randint(2,3)):
            t=r.choice(T); nme=f'v{s}{j}'; m=r.random()<.5 and t in INT
            a=r.choice([x for x,y in v if y in INT])
            e= f'format!("s{{}}", {a})' if t=='String' else f'(0..({a} as u32 % 4)).map(|q| (q as i32).wrapping_mul({a} as i32)).collect::<Vec<i32>>()' if t=='Vec<i32>' else expr(v,t)
            print(f'    let {"mut " if m else ""}{nme}: {t} = {e};'); v.append((nme,t)); 
            if m: muts.append((nme,t))
        if muts and r.random()<.7:
            m,t=r.choice(muts); k=r.choice([x for x,y in v if y in INT and x!=m]); print(f'    for k in 0..({k} as u32 % 5) {{ {m} = {m}.wrapping_mul(3).wrapping_add(k as {t}); }}')
        # only some variables are read by emit's text, taken by value copies in a string built earlier
        print('    let text = format!("'+' ; '.join(f'{x}={{:?}}' for x,_ in v)+'", '+', '.join(x for x,_ in v)+');')
        print(f'    emit({i*10+s}, &text);')
    print('    '+'^'.join(f'({x} as u64)' for x,y in v if y in INT)+'\n}')
print('fn main() { let mut acc = 0u64;')
for i in range(n): print(f'    acc ^= f{i}(bb({r.randint(0,500)}), bb({r.randint(-500,500)}));')
print('    println!("{acc}"); }')
