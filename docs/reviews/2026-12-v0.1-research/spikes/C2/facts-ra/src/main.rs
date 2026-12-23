//! facts-ra MANIFEST_DIR OUT.json [--traits TYPE...]: move/init facts from rust-analyzer's own MIR.
use ra_ap_hir::{Crate, HasSource, Semantics};
use ra_ap_hir_def::expr_store::Body;
use ra_ap_hir_def::{DefWithBodyId, FunctionId};
use ra_ap_hir_ty::db::{HirDatabase, InternedClosureId};
use ra_ap_hir_def::HasModule;
use ra_ap_hir_ty::mir::*;
use ra_ap_hir_ty::next_solver::{DbInterner, TypingMode, infer::DbInternerInferExt};
use ra_ap_ide_db::{RootDatabase, line_index};
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace_at};
use ra_ap_project_model::{CargoConfig, RustLibSource};
use ra_ap_syntax::{AstNode, ast::{self, HasName}};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

type Path = Vec<String>;
#[derive(Clone, PartialEq, Default, Debug)]
struct V { i: bool, u: bool, m: BTreeSet<(u32, bool)> } // (line, is_drop)
type St = BTreeMap<u32, BTreeMap<Path, V>>;
/// Some(true) = moves, Some(false) = copies, None = the type did not resolve (state becomes unknown).
type IsMove<'a> = &'a dyn Fn(&StoredPlace) -> Option<bool>;

fn fld(p: &StoredPlace) -> Option<Path> {
    let mut o = vec![];
    for e in p.projection.as_slice() {
        match e {
            ProjectionElem::Deref => return None,
            ProjectionElem::Field(f) => o.push(format!(".{}", f.0)),
            ProjectionElem::Downcast(_) => {}
            _ => return None,
        }
    }
    Some(o)
}
fn li(p: &StoredPlace) -> u32 { p.local.into_raw().into_u32() }
fn setp(s: &mut St, l: u32, f: Path, v: V) {
    let d = s.entry(l).or_insert_with(|| BTreeMap::from([(vec![], V { i: false, u: true, m: Default::default() })]));
    d.retain(|k, _| !(k.starts_with(&f) && *k != f));
    d.insert(f, v);
}
fn mv(s: &mut St, o: &Operand, line: u32, im: IsMove) {
    // rust-analyzer's lowering writes OperandKind::Copy for nearly every use; the type decides.
    let (OperandKind::Move(p) | OperandKind::Copy(p)) = &o.kind else { return };
    let Some(f) = fld(p) else { return };
    match im(p) {
        Some(true) => setp(s, li(p), f, V { i: false, u: true, m: BTreeSet::from([(line, false)]) }),
        Some(false) => {}
        None => setp(s, li(p), f, V { i: true, u: true, m: BTreeSet::from([(0, false)]) }),
    }
}
fn ini(s: &mut St, p: &StoredPlace) { if let Some(f) = fld(p) { setp(s, li(p), f, V { i: true, ..V::default() }); } }
fn stmt(s: &mut St, k: &StatementKind, line: u32, im: IsMove) {
    match k {
        StatementKind::Assign(p, r) => {
            match r {
                Rvalue::Use(o) | Rvalue::Repeat(o, _) | Rvalue::Cast(_, o, _) | Rvalue::UnaryOp(_, o) => mv(s, o, line, im),
                Rvalue::CheckedBinaryOp(_, a, b) => { mv(s, a, line, im); mv(s, b, line, im); }
                Rvalue::Aggregate(_, os) => os.iter().for_each(|o| mv(s, o, line, im)),
                _ => {}
            }
            ini(s, p);
        }
        StatementKind::Deinit(p) => if let Some(f) = fld(p) { setp(s, li(p), f, V { u: true, ..V::default() }) },
        StatementKind::StorageDead(l) => setp(s, l.into_raw().into_u32(), vec![], V { u: true, ..V::default() }),
        _ => {}
    }
}
fn term(s: &mut St, k: &TerminatorKind, line: u32, im: IsMove) {
    match k {
        TerminatorKind::Call { args, destination, .. } => { args.iter().for_each(|o| mv(s, o, line, im)); ini(s, destination); }
        TerminatorKind::Drop { place, .. } => if let Some(f) = fld(place) { setp(s, li(place), f, V { u: true, m: BTreeSet::from([(line, true)]), ..V::default() }) },
        TerminatorKind::DropAndReplace { place, value, .. } => { mv(s, value, line, im); ini(s, place); }
        _ => {}
    }
}
fn succ(k: &TerminatorKind) -> Vec<BasicBlockId> {
    match k {
        TerminatorKind::Goto { target } | TerminatorKind::Drop { target, .. } | TerminatorKind::DropAndReplace { target, .. } | TerminatorKind::Assert { target, .. } => vec![*target],
        TerminatorKind::SwitchInt { targets, .. } => targets.all_targets().to_vec(),
        TerminatorKind::Call { target, .. } => target.iter().copied().collect(),
        TerminatorKind::FalseEdge { real_target, .. } | TerminatorKind::FalseUnwind { real_target, .. } => vec![*real_target],
        _ => vec![],
    }
}
fn join(a: Option<&St>, b: &St) -> St {
    let Some(a) = a else { return b.clone() };
    let dead = BTreeMap::from([(vec![], V { u: true, ..V::default() })]);
    let mut r = St::new();
    for l in a.keys().chain(b.keys()).copied().collect::<BTreeSet<_>>() {
        let (x, y) = (a.get(&l).unwrap_or(&dead), b.get(&l).unwrap_or(&dead));
        let near = |m: &BTreeMap<Path, V>, f: &Path| (0..=f.len()).rev().find_map(|n| m.get(&f[..n].to_vec())).cloned().unwrap_or_default();
        let e = r.entry(l).or_default();
        for f in x.keys().chain(y.keys()).cloned().collect::<BTreeSet<_>>() {
            let (p, q) = (near(x, &f), near(y, &f));
            e.insert(f, V { i: p.i | q.i, u: p.u | q.u, m: p.m.union(&q.m).cloned().collect() });
        }
    }
    r
}
struct Ctx<'a> { db: &'a RootDatabase }
impl Ctx<'_> {
    fn lc(&self, r: ra_ap_ide_db::FileRange) -> (u32, u32) {
        let ix = line_index(self.db, r.file_id);
        let lc = ix.line_col(r.range.start()); (lc.line + 1, lc.col + 1)
    }
}
fn func(cx: &Ctx, def: DefWithBodyId, name: &str, lines: (u32, u32), file: &str, mir: &MirBody, out: &mut Vec<serde_json::Value>) {
    let db = cx.db;
    let (body, sm) = Body::with_source_map(db, def);
    // MirSpan -> every (line, col) codegen might use for it: node start, plus the method name of a method call.
    let pos = |sp: MirSpan| -> Vec<(u32, u32)> {
        let one = |s: ra_ap_hir_expand::InFile<ra_ap_syntax::SyntaxNodePtr>| {
            let r = s.map(|p| p.text_range()).original_node_file_range_rooted(db);
            cx.lc(ra_ap_ide_db::FileRange { file_id: r.file_id.file_id(db), range: r.range })
        };
        match sp {
            MirSpan::ExprId(e) => match sm.expr_syntax(e) {
                Ok(s) => {
                    let mut v = vec![one(s.map(|p| p.syntax_node_ptr()))];
                    // rustc's line table collapses a macro expansion to the outermost call.
                    if let ra_ap_hir_expand::HirFileId::MacroFile(m) = s.file_id {
                        let l = m.loc(db); let r = l.kind.original_call_range(db, l.krate);
                        v.push(cx.lc(ra_ap_ide_db::FileRange { file_id: r.file_id.file_id(db), range: r.range }));
                    }
                    let root = s.file_id.parse_or_expand(db);
                    if let Some(m) = ast::MethodCallExpr::cast(s.value.to_node(&root).syntax().clone()) && let Some(n) = m.name_ref() {
                        v.push(one(ra_ap_hir_expand::InFile::new(s.file_id, ra_ap_syntax::SyntaxNodePtr::new(n.syntax()))));
                    }
                    v
                }
                Err(_) => vec![],
            },
            MirSpan::PatId(p) => sm.pat_syntax(p).ok().map(|s| one(s.map(|p| p.syntax_node_ptr()))).into_iter().collect(),
            MirSpan::BindingId(b) => sm.patterns_for_binding(b).first().and_then(|p| sm.pat_syntax(*p).ok()).map(|s| one(s.map(|p| p.syntax_node_ptr()))).into_iter().collect(),
            _ => vec![],
        }
    };
    let interner = DbInterner::new_with(db, def.module(db).krate(db));
    let infcx = interner.infer_ctxt().build(TypingMode::PostAnalysis);
    let env = db.trait_environment(ra_ap_hir_ty::InferBodyId::from(def).generic_def(db));
    // Without `core` (no rust-src) nothing is `Copy`, and every use of an integer would look like a move.
    let have_core = interner.lang_items().Copy.is_some();
    let im = |p: &StoredPlace| {
        if !have_core { return None; }
        let ty = p.as_ref().ty(mir, &infcx, env).ty;
        if ty.references_non_lt_error() { None } else { Some(!infcx.type_is_copy_modulo_regions(env, ty)) }
    };
    let line = |sp| pos(sp).first().map_or(0, |p| p.0);
    let mut ein: BTreeMap<u32, St> = BTreeMap::new();
    let mut st0 = St::new();
    for l in &mir.param_locals { setp(&mut st0, l.into_raw().into_u32(), vec![], V { i: true, ..V::default() }); }
    let raw = |b: BasicBlockId| b.into_raw().into_u32();
    ein.insert(raw(mir.start_block), st0);
    let mut work = vec![mir.start_block];
    while let Some(b) = work.pop() {
        let mut s = ein[&raw(b)].clone();
        let bb = &mir.basic_blocks[b];
        for x in &bb.statements { stmt(&mut s, &x.kind, line(x.span), &im); }
        let Some(t) = &bb.terminator else { continue };
        term(&mut s, &t.kind, line(t.span), &im);
        for n in succ(&t.kind) { let j = join(ein.get(&raw(n)), &s); if ein.get(&raw(n)) != Some(&j) { ein.insert(raw(n), j); work.push(n); } }
    }
    let mut vars = vec![];
    let l2b = mir.local_to_binding_map();
    let mut order: Vec<_> = l2b.iter().filter_map(|(l, b)| { let p = pos(MirSpan::BindingId(*b)); p.first().map(|p| (*p, l, *b)) }).collect();
    for (b, places) in mir.upvar_locals.iter() { for (l, _) in places { if let Some(p) = pos(MirSpan::BindingId(*b)).first() { order.push((*p, *l, *b)); } } }
    order.sort_by_key(|x| x.0);
    for (p, l, b) in &order { vars.push((body[*b].name.as_str().to_string(), l.into_raw().into_u32(), *p)); }
    let mut pts: BTreeMap<(u32, u32), (Vec<St>, Vec<St>)> = BTreeMap::new();
    for (b, bb) in mir.basic_blocks.iter() {
        let Some(s) = ein.get(&raw(b)) else { continue };
        let mut s = s.clone();
        for x in &bb.statements {
            let before = s.clone(); stmt(&mut s, &x.kind, line(x.span), &im);
            if matches!(x.kind, StatementKind::StorageDead(_) | StatementKind::Nop | StatementKind::FakeRead(_)) { continue }
            for p in pos(x.span) { let e = pts.entry(p).or_default(); e.0.push(before.clone()); e.1.push(s.clone()); }
        }
        if let Some(t) = &bb.terminator {
            let before = s.clone(); term(&mut s, &t.kind, line(t.span), &im);
            if matches!(t.kind, TerminatorKind::Goto { .. }) { continue }
            for p in pos(t.span) { let e = pts.entry(p).or_default(); e.0.push(before.clone()); e.1.push(s.clone()); }
        }
    }
    let enc = |v: &[St]| {
        let mut m = serde_json::Map::new();
        for (i, (n, l, _)) in vars.iter().enumerate() {
            let dead = BTreeMap::from([(vec![], V { u: true, ..V::default() })]);
            let mut keys = BTreeSet::new(); let (mut ai, mut au) = (false, false); let mut parts = BTreeSet::new(); let (mut mm, mut dd) = (BTreeSet::new(), BTreeSet::new());
            for s in v {
                let d = s.get(l).unwrap_or(&dead); let w = &d[&vec![]];
                let ps: Vec<_> = d.iter().filter(|(k, x)| !k.is_empty() && x.u && !(w.u && !w.i)).collect();
                keys.insert((w.i, w.u, ps.iter().map(|x| x.0.concat()).collect::<Vec<_>>()));
                ai |= w.i; au |= w.u; parts.extend(ps.iter().map(|x| format!("{n}{}", x.0.concat())));
                for (ln, dr) in w.m.iter().chain(ps.iter().flat_map(|x| x.1.m.iter())) { if *dr { dd.insert(*ln); } else { mm.insert(*ln); } }
            }
            if !au && parts.is_empty() { continue }
            let k = if keys.len() > 1 { "ambiguous" } else if !au { "partial" } else if ai { "maybe" } else { "uninit" };
            m.insert(i.to_string(), serde_json::json!([k, mm, dd, parts]));
        }
        serde_json::Value::Object(m)
    };
    out.push(serde_json::json!({"path": name, "file": file, "lines": [lines.0, lines.1], "generic": false,
        "vars": vars.iter().map(|v| serde_json::json!([v.0, v.2.0, v.2.1, 0, true])).collect::<Vec<_>>(),
        "points": pts.iter().map(|(p, (b, a))| serde_json::json!([p.0, p.1, enc(b), enc(a)])).collect::<Vec<_>>()}));
    let _ = body;
}
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let t = Instant::now();
    let cargo = CargoConfig { sysroot: Some(RustLibSource::Discover), set_test: false, ..Default::default() };
    let proc = a.iter().any(|x| x == "--proc-macros");
    let load = LoadCargoConfig { load_out_dirs_from_check: proc, with_proc_macro_server: if proc { ProcMacroServerChoice::Sysroot } else { ProcMacroServerChoice::None }, prefill_caches: false, num_worker_threads: 4, proc_macro_processes: 1 };
    let (db, vfs, _pm) = load_workspace_at(std::path::Path::new(&a[1]), &cargo, &load, &|_| {})?;
    eprintln!("load: {:?}", t.elapsed());
    let at: Option<(String, u32)> = a.iter().position(|x| x == "--at").map(|i| { let (f, l) = a[i + 1].rsplit_once(':').unwrap(); (f.to_string(), l.parse().unwrap()) });
    let tvars: Vec<String> = a.iter().position(|x| x == "--traits").map(|i| a[i + 1].split(',').map(String::from).collect()).unwrap_or_default();
    let t = Instant::now();
    let cx = Ctx { db: &db };
    let sema = Semantics::new(&db);
    let _ = &sema;
    let mut out = vec![]; let mut err: BTreeMap<String, u32> = BTreeMap::new(); let mut n = 0;
    ra_ap_hir::attach_db(&db, || {
        for krate in Crate::all(&db) {
            if !krate.origin(&db).is_local() { continue }
            let mut fns: Vec<ra_ap_hir::Function> = vec![];
            for m in krate.modules(&db) {
                for d in m.declarations(&db) { if let ra_ap_hir::ModuleDef::Function(f) = d { fns.push(f); } }
                for i in m.impl_defs(&db) { for it in i.items(&db) { if let ra_ap_hir::AssocItem::Function(f) = it { fns.push(f); } } }
            }
            for f in fns {
                if let Some((file, line)) = &at {
                    let Some(src) = f.source(&db) else { continue };
                    let r = src.syntax().original_file_range_rooted(&db); let fid = r.file_id.file_id(&db); let ix = line_index(&db, fid);
                    if !vfs.file_path(fid).to_string().ends_with(file.as_str()) || ix.line_col(r.range.start()).line + 1 > *line || ix.line_col(r.range.end()).line + 1 < *line { continue }
                    for var in &tvars {
                        let t = Instant::now();
                        let root = sema.parse_guess_edition(fid);
                        let hit = root.syntax().descendants().filter_map(ast::IdentPat::cast).filter(|p| r.range.contains_range(p.syntax().text_range()) && p.name().is_some_and(|n| n.text() == *var) && ix.line_col(p.syntax().text_range().start()).line < *line).last();
                        let Some(local) = hit.and_then(|p| sema.to_def(&p)) else { println!("{var}: no such local"); continue };
                        let local: ra_ap_hir::Local = local; let ty = local.ty(&db);
                        let dt = krate.to_display_target(&db);
                        let mut names: BTreeMap<String, ra_ap_hir::Trait> = BTreeMap::new();
                        for i in ra_ap_hir::Impl::all_for_type(&db, ty.clone()) { if let Some(t) = i.trait_(&db) { names.insert(t.name(&db).as_str().to_string(), t); } }
                        for (m, ns) in [("fmt", &["Debug", "Display"][..]), ("marker", &["Copy", "Send", "Sync"]), ("clone", &["Clone"])] {
                            for c in Crate::all(&db).into_iter().filter(|c| c.display_name(&db).is_some_and(|n| n.to_string() == "core")) {
                                for md in c.modules(&db).into_iter().filter(|x| x.name(&db).is_some_and(|n| n.as_str() == m)) {
                                    for d in md.declarations(&db) { if let ra_ap_hir::ModuleDef::Trait(t) = d && ns.contains(&t.name(&db).as_str()) { names.insert(t.name(&db).as_str().to_string(), t); } }
                                }
                            }
                        }
                        let (mut yes, mut no) = (vec![], vec![]);
                        for (n, t) in names { if ty.impls_trait(&db, t, &[]) { yes.push(n) } else { no.push(n) } }
                        println!("{var}: {}  implements {yes:?}  does not {no:?}  ({:?})", ra_ap_hir::HirDisplay::display(&ty, &db, dt), t.elapsed());
                    }
                }
                n += 1;
                let Some(src) = f.source(&db) else { continue };
                let r = src.syntax().original_file_range_rooted(&db);
                let fid = r.file_id.file_id(&db);
                let ix = line_index(&db, fid);
                let lines = (ix.line_col(r.range.start()).line + 1, ix.line_col(r.range.end()).line + 1);
                let file = vfs.file_path(fid).to_string();
                let Ok(id) = FunctionId::try_from(f) else { continue }; let def = DefWithBodyId::FunctionId(id);
                let name = f.name(&db).as_str().to_string();
                match db.mir_body(def.into()) {
                    Ok(m) => {
                        func(&cx, def, &name, lines, &file, m, &mut out);
                        let mut stack: Vec<InternedClosureId> = m.closures.clone();
                        while let Some(c) = stack.pop() {
                            match db.mir_body_for_closure(c) {
                                Ok(cm) => {
                                    let (_, sm) = Body::with_source_map(&db, def);
                                    let r = sm.expr_syntax(c.loc(&db).expr).ok().map(|s| s.map(|p| p.syntax_node_ptr().text_range()).original_node_file_range_rooted(&db));
                                    let l = r.map_or(lines, |r| (ix.line_col(r.range.start()).line + 1, ix.line_col(r.range.end()).line + 1));
                                    func(&cx, def, &format!("{name}::{{closure}}"), l, &file, cm, &mut out); stack.extend(cm.closures.iter().copied());
                                }
                                Err(e) => { *err.entry(format!("closure {e:?}").chars().take(70).collect()).or_default() += 1; }
                            }
                        }
                    }
                    Err(e) => { let k: String = format!("{e:?}").chars().take(70).collect(); if a.iter().any(|x| x == "-v") { eprintln!("  {name} ({file}:{}): {k}", lines.0); } *err.entry(k).or_default() += 1; }
                }
            }
        }
    });
    if !out.is_empty() && !out.iter().any(|f| f["points"].as_array().is_some_and(|p| !p.is_empty())) { eprintln!("no usable facts"); }
    eprintln!("analyse: {:?}; {n} functions, {} bodies written; failures {err:?}", t.elapsed(), out.len());
    std::fs::write(&a[2], serde_json::to_string(&serde_json::json!({"schema": 1, "producer": "ra_ap_hir_ty", "functions": out}))?)?;
    Ok(())
}
