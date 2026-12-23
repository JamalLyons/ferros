"""usage: gen.py <count> <seed>: random well-typed expressions; writes exprs.txt and an ordinary program that evaluates them"""
import random, sys, os
random.seed(int(sys.argv[2])); H = os.path.dirname(os.path.abspath(__file__))
INT = {'i32': ['p.x', 'p.y', '3i32', '7i32', '-1i32', '2147483600', 'p.x', 'p.y'], 'u64': ['local', 'v[0]', 'v[1]', 'v[p.x as usize - 2]', '5u64', '0u64'], 'usize': ['v.len()', '2usize', '1usize'], 'u8': ['200u8', '9u8'], 'i64': ['-3000000000i64', '12i64']}
FL = {'f64': ['fa', '0.5f64', '1000.25f64', 'fa'], 'f32': ['0.1f32', '2.5f32']}
def num(t, d):
    if d == 0 or random.random() < .15: return random.choice((INT | FL)[t])
    r = random.random()
    if r < .22:
        u = random.choice(list(INT) + list(FL)); return f'(({num(u, d-1)}) as {t})' if u not in ('x',) else ''
    if t in INT and r < .30: return f'({num(t, d-1)} {random.choice(["<<", ">>"])} {random.choice("12345")})'
    ops = ['+', '-', '*', '/', '%'] + (['&', '|', '^'] if t in INT else [])
    a, b = num(t, d-1), num(t, d-1); o = random.choice(ops); return f'({a} {o} {b})' if random.random() < .6 or o in '&|^' else f'{a} {o} {b}' if d < 2 else f'({a} {o} {b})'
def boo(d):
    r = random.random()
    if d == 0 or r < .55: t = random.choice(list(INT) + list(FL)); return f'({num(t, 1)}) {random.choice(["==","!=","<","<=",">",">="])} ({num(t, 1)})'
    if r < .7: return f'!({boo(d-1)})'
    return f'({boo(d-1)}) {random.choice(["&&","||"])} ({boo(d-1)})'
# an untyped literal alone would be ambiguous between the two evaluators: anchor each one with a cast
ex = [f'({num(t, 3)}) as {t}' for t in [random.choice(list(INT) + list(FL)) for _ in range(int(sys.argv[1]) * 2 // 3)]] + [boo(2) for _ in range(int(sys.argv[1]) // 3)]
open(H + '/exprs.txt', 'w').write('\n'.join(ex))
body = '\n'.join(f'    t({i}, || format!("{{:?}}", {e}));' for i, e in enumerate(ex))
open(H + '/truth.rs', 'w').write('#![allow(warnings, arithmetic_overflow, unconditional_panic, overflowing_literals)]\nstruct P { x: i32, y: i32 }\nfn t(i: usize, f: impl FnOnce() -> String + std::panic::UnwindSafe) { println!("{i}\\t{}", std::panic::catch_unwind(f).unwrap_or("PANIC".into())); }\nfn main() { std::panic::set_hook(Box::new(|_| ()));\n    static P0: P = P { x: 4, y: -2 }; let p = &P0; static V0: [u64; 3] = [10, 20, 30]; let v: &[u64] = &V0; let local: u64 = 9; let fa: f64 = 0.1;\n' + body + '\n}\n')
