//! facts-syn ROOT OUT.json : purely syntactic move analysis. No types: every by-value use of a local is a "move".
use proc_macro2::Span; use serde_json::json; use std::collections::{BTreeMap, BTreeSet}; use syn::spanned::Spanned; use syn::visit::Visit; use syn::*;
#[derive(Clone, Default, PartialEq)] struct V { i: bool, u: bool, m: BTreeSet<usize> }
type St = Option<BTreeMap<usize, V>>; // None = unreachable
fn join(a: St, b: St) -> St { match (a, b) { (None, x) | (x, None) => x, (Some(mut a), Some(b)) => { for (k, v) in b { let e = a.entry(k).or_default(); e.i |= v.i; e.u |= v.u; e.m.extend(v.m); } Some(a) } } }
struct F { vars: Vec<(String, usize, usize)>, scope: Vec<(String, usize)>, st: St, pts: BTreeMap<(usize, usize), Vec<BTreeMap<usize, V>>>, brk: Vec<St> }
impl F {
    fn pt(&mut self, s: Span) { let l = s.start(); if let Some(st) = &self.st { self.pts.entry((l.line, l.column + 1)).or_default().push(st.clone()); } }
    fn bind(&mut self, p: &Pat, init: bool) { struct B<'a>(&'a mut Vec<(String, Span)>); impl<'a, 'b> Visit<'b> for B<'a> { fn visit_pat_ident(&mut self, i: &'b PatIdent) { let n = i.ident.to_string(); if !n.starts_with(char::is_uppercase) { self.0.push((n, i.span())); } if let Some((_, s)) = &i.subpat { self.visit_pat(s) } } }
        let mut v = vec![]; B(&mut v).visit_pat(p);
        for (n, s) in v { let k = self.vars.len(); self.vars.push((n.clone(), s.start().line, s.start().column + 1)); self.scope.push((n, k)); if let Some(st) = &mut self.st { st.insert(k, V { i: init, u: !init, m: Default::default() }); } } }
    fn look(&self, p: &Path) -> Option<usize> { let i = p.get_ident()?.to_string(); self.scope.iter().rev().find(|x| x.0 == i).map(|x| x.1) }
    fn mv(&mut self, e: &Expr) { // value use
        match e { Expr::Path(p) => if let Some(k) = self.look(&p.path) { let l = p.span().start().line; self.pt(p.span()); if let Some(st) = &mut self.st { st.insert(k, V { i: false, u: true, m: BTreeSet::from([l]) }); } }, Expr::Paren(p) => self.mv(&p.expr), _ => self.ex(e) } }
    fn block(&mut self, b: &Block) { let n = self.scope.len(); let len = b.stmts.len();
        for (i, s) in b.stmts.iter().enumerate() { match s { Stmt::Local(l) => { if let Some(x) = &l.init { self.mv(&x.expr); if let Some((_, d)) = &x.diverge { let s = self.st.clone(); self.ex(d); self.st = s; } } self.pt(l.pat.span()); self.bind(&l.pat, l.init.is_some()); } Stmt::Expr(e, semi) => if semi.is_none() && i + 1 == len { self.mv(e) } else { self.ex(e) }, Stmt::Macro(m) => self.pt(m.span()), _ => {} } } self.scope.truncate(n); }
    fn lp(&mut self, f: &mut dyn FnMut(&mut Self), exits: bool) { let s0 = self.st.clone(); let mut head = s0; self.brk.push(None);
        for _ in 0..3 { self.st = head.clone(); f(self); let b = self.st.take(); let nh = join(head.clone(), b); if nh == head { break } head = nh; }
        let b = self.brk.pop().unwrap(); self.st = if exits { join(head, b) } else { b }; }
    fn ex(&mut self, e: &Expr) { if !matches!(e, Expr::Path(_) | Expr::Lit(_)) { let isc = matches!(e, Expr::Call(_) | Expr::MethodCall(_)); if !isc { self.pt(e.span()); } }
        match e {
            Expr::Call(c) => { self.ex(&c.func); for a in &c.args { self.mv(a) } self.pt(e.span()); }
            Expr::MethodCall(c) => { self.ex(&c.receiver); for a in &c.args { self.mv(a) } self.pt(c.method.span()); }
            Expr::Assign(a) => { self.mv(&a.right); if let Expr::Path(p) = &*a.left && let Some(k) = self.look(&p.path) { if let Some(st) = &mut self.st { st.insert(k, V { i: true, ..Default::default() }); } } }
            Expr::Struct(s) => for f in &s.fields { self.mv(&f.expr) }, Expr::Tuple(t) => for x in &t.elems { self.mv(x) }, Expr::Array(t) => for x in &t.elems { self.mv(x) },
            Expr::Return(r) => { if let Some(x) = &r.expr { self.mv(x) } self.st = None; } Expr::Break(b) => { if let Some(x) = &b.expr { self.mv(x) } let s = self.st.take(); if let Some(l) = self.brk.last_mut() { *l = join(l.take(), s); } } Expr::Continue(_) => self.st = None,
            Expr::If(i) => { let n = self.scope.len(); self.cond(&i.cond); let s = self.st.clone(); self.block(&i.then_branch); self.scope.truncate(n); let a = std::mem::replace(&mut self.st, s); if let Some((_, x)) = &i.else_branch { self.mv(x) } self.st = join(a, self.st.take()); }
            Expr::Match(m) => { self.ex(&m.expr); let s = self.st.clone(); let mut out = None; for a in &m.arms { self.st = s.clone(); let n = self.scope.len(); self.bind(&a.pat, true); if let Some((_, g)) = &a.guard { self.ex(g) } self.mv(&a.body); self.scope.truncate(n); out = join(out, self.st.take()); } self.st = out; }
            Expr::Block(b) => self.block(&b.block), Expr::Unsafe(b) => self.block(&b.block),
            Expr::Loop(l) => self.lp(&mut |s| s.block(&l.body), false), Expr::While(w) => self.lp(&mut |s| { let n = s.scope.len(); s.cond(&w.cond); s.block(&w.body); s.scope.truncate(n) }, true),
            Expr::ForLoop(l) => { self.mv(&l.expr); self.lp(&mut |s| { let n = s.scope.len(); s.bind(&l.pat, true); s.block(&l.body); s.scope.truncate(n) }, true) }
            Expr::Closure(c) => if c.capture.is_some() { struct I(BTreeSet<String>); impl<'b> Visit<'b> for I { fn visit_path(&mut self, p: &'b Path) { if let Some(i) = p.get_ident() { self.0.insert(i.to_string()); } } } let mut v = I(Default::default()); v.visit_expr(&c.body); let l = c.span().start().line; for n in v.0 { if let Some(k) = self.scope.iter().rev().find(|x| x.0 == n).map(|x| x.1) { if let Some(st) = &mut self.st { st.insert(k, V { i: false, u: true, m: BTreeSet::from([l]) }); } } } },
            Expr::Reference(r) => self.ex(&r.expr), Expr::Unary(r) => self.ex(&r.expr), Expr::Paren(r) => self.ex(&r.expr), Expr::Field(r) => self.ex(&r.base), Expr::Cast(r) => self.ex(&r.expr), Expr::Let(r) => self.cond(e_let(r)), Expr::Index(r) => { self.ex(&r.expr); self.ex(&r.index) } Expr::Binary(b) => { self.ex(&b.left); self.ex(&b.right) }
            Expr::Try(t) => { self.mv(&t.expr); self.pt(e.span()) } Expr::Await(t) => self.mv(&t.base), Expr::Range(r) => { for x in [&r.start, &r.end].into_iter().flatten() { self.mv(x) } } _ => {} } }
    fn cond(&mut self, e: &Expr) { match e { Expr::Let(l) => { self.ex(&l.expr); self.bind(&l.pat, true) } Expr::Binary(b) => { self.cond(&b.left); self.cond(&b.right) } _ => self.ex(e) } }
}
fn e_let(l: &ExprLet) -> &Expr { &l.expr }
struct G<'a> { out: &'a mut Vec<serde_json::Value>, file: String }
impl G<'_> { fn f(&mut self, name: &str, sig: &Signature, b: &Block, sp: Span) { let mut f = F { vars: vec![], scope: vec![], st: Some(BTreeMap::new()), pts: BTreeMap::new(), brk: vec![] };
        for a in &sig.inputs { if let FnArg::Typed(t) = a { f.bind(&t.pat, true) } } f.block(b);
        let enc = |v: &Vec<BTreeMap<usize, V>>| { let mut m = serde_json::Map::new(); for (i, _) in f.vars.iter().enumerate() { let s: Vec<V> = v.iter().filter_map(|x| x.get(&i).cloned()).collect(); if s.is_empty() { continue } let (a, u) = (s.iter().any(|x| x.i), s.iter().any(|x| x.u)); if !u { continue } let amb = s.iter().any(|x| (x.i, x.u) != (s[0].i, s[0].u)); let mm: BTreeSet<usize> = s.iter().flat_map(|x| x.m.clone()).collect(); m.insert(i.to_string(), json!([if amb { "ambiguous" } else if a { "maybe" } else { "uninit" }, mm, [], []])); } serde_json::Value::Object(m) };
        let pts: Vec<_> = f.pts.iter().map(|(p, v)| { let e = enc(v); json!([p.0, p.1, e, e]) }).collect();
        self.out.push(json!({"path": name, "file": self.file, "lines": [sp.start().line, sp.end().line], "generic": false, "vars": f.vars.iter().map(|v| json!([v.0, v.1, v.2, 0, true])).collect::<Vec<_>>(), "points": pts})); } }
impl<'b> Visit<'b> for G<'_> { fn visit_item_fn(&mut self, i: &'b ItemFn) { self.f(&i.sig.ident.to_string(), &i.sig, &i.block, i.span()); visit::visit_item_fn(self, i) } fn visit_impl_item_fn(&mut self, i: &'b ImplItemFn) { self.f(&i.sig.ident.to_string(), &i.sig, &i.block, i.span()); visit::visit_impl_item_fn(self, i) } }
fn main() { let a: Vec<String> = std::env::args().collect(); let mut out = vec![]; let mut dirs = vec![std::path::PathBuf::from(&a[1])];
    while let Some(d) = dirs.pop() { if d.is_dir() { for e in std::fs::read_dir(&d).unwrap() { let p = e.unwrap().path(); let n = p.file_name().unwrap().to_string_lossy().to_string(); if n != "target" && !n.starts_with('.') { dirs.push(p) } } } else if d.extension().is_some_and(|e| e == "rs") { if let Ok(f) = parse_file(&std::fs::read_to_string(&d).unwrap()) { G { out: &mut out, file: d.display().to_string() }.visit_file(&f) } } }
    std::fs::write(&a[2], json!({"functions": out}).to_string()).unwrap(); }
