#![feature(rustc_private)]
extern crate rustc_abi;
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_mir_dataflow;
extern crate rustc_span;
use rustc_middle::mir::*;
use rustc_middle::ty::TyCtxt;
use rustc_mir_dataflow::impls::{MaybeInitializedPlaces, MaybeUninitializedPlaces};
use rustc_mir_dataflow::move_paths::{MoveData, MovePathIndex};
use rustc_mir_dataflow::{Analysis, MaybeReachable};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

struct Cb { out: Option<String> }
fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    // RUSTC_WRAPPER / RUSTC_WORKSPACE_WRAPPER convention: argv[1] is the real rustc.
    if args.get(1).is_some_and(|a| a.ends_with("rustc")) { args.remove(1); }
    let out = std::env::var("FACTS_OUT").ok();
    rustc_driver::compiler_entrypoint(&args, &mut Cb { out });
}
impl rustc_driver::Callbacks for Cb {
    fn after_expansion<'tcx>(&mut self, _: &rustc_interface::interface::Compiler, tcx: TyCtxt<'tcx>) -> rustc_driver::Compilation {
        if let Some(dir) = &self.out {
            let t = std::time::Instant::now();
            let mut s = String::from("{\"schema\":1,\"producer\":\"rustc_private\",");
            let _ = write!(s, "\"crate\":{:?},\"stable_crate_id\":\"{:016x}\",\"functions\":[\n", tcx.crate_name(rustc_span::def_id::LOCAL_CRATE).as_str(), tcx.stable_crate_id(rustc_span::def_id::LOCAL_CRATE).as_u64());
            let mut first = true;
            for def in tcx.hir_body_owners() {
                let kind = tcx.def_kind(def);
                if !matches!(kind, rustc_hir::def::DefKind::Fn | rustc_hir::def::DefKind::AssocFn | rustc_hir::def::DefKind::Closure) { continue; }
                if !first { s.push_str(",\n"); } first = false;
                let body = tcx.mir_promoted(def).0.borrow().clone();
                function(tcx, def, &body, &mut s);
            }
            s.push_str("\n]}\n");
            let name = tcx.crate_name(rustc_span::def_id::LOCAL_CRATE);
            std::fs::create_dir_all(dir).unwrap();
            let id = tcx.stable_crate_id(rustc_span::def_id::LOCAL_CRATE).as_u64();
            std::fs::write(format!("{dir}/{name}-{id:016x}.facts.json"), &s).unwrap();
            if std::env::var_os("FACTS_TIME").is_some() { eprintln!("facts {name}: {:?}, {} bytes", t.elapsed(), s.len()); }
        }
        rustc_driver::Compilation::Continue
    }
}
#[derive(Default, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct St { amb: bool, seen: bool, init: bool, uninit: bool, moved_at: BTreeSet<u32>, dropped_at: BTreeSet<u32>, parts: BTreeSet<String> }

fn function<'tcx>(tcx: TyCtxt<'tcx>, def: rustc_hir::def_id::LocalDefId, body: &Body<'tcx>, s: &mut String) {
    let sm = tcx.sess.source_map();
    let pos = |sp: rustc_span::Span| {
        let sp = rustc_span::hygiene::walk_chain_collapsed(sp, body.span);
        let l = sm.lookup_char_pos(sp.lo()); (l.line as u32, l.col.0 as u32 + 1)
    };
    let md = MoveData::gather_moves(body, tcx, |_| true);
    let mut inits = MaybeInitializedPlaces::new(tcx, body, &md).iterate_to_fixpoint(tcx, body, None).into_results_cursor(body);
    let mut unin = MaybeUninitializedPlaces::new(tcx, body, &md).iterate_to_fixpoint(tcx, body, None).into_results_cursor(body);
    // user variables that are whole locals
    let mut vars: Vec<(String, Place<'tcx>, u32, u32, usize)> = vec![];
    for v in &body.var_debug_info {
        if let VarDebugInfoContents::Place(p) = &v.value {
            let (line, col) = pos(v.source_info.span);
            vars.push((v.name.to_string(), *p, line, col, v.source_info.scope.index()));
        }
    }
    // reaching move-outs: forward "which moves reach here", killed by re-init of the same local.
    let n = md.move_outs.len();
    let mut ein: BTreeMap<BasicBlock, BTreeSet<usize>> = BTreeMap::new();
    let transfer = |loc: Location, set: &mut BTreeSet<usize>| {
        for ii in &md.init_loc_map[loc] {
            let l = md.base_local(md.inits[*ii].path);
            if md.move_paths[md.inits[*ii].path].place.as_local().is_some() {
                set.retain(|m| md.base_local(md.move_outs[rustc_mir_dataflow::move_paths::MoveOutIndex::from_usize(*m)].path) != l);
            }
        }
        for mo in &md.move_out_loc_map[loc] { set.insert(mo.index()); }
    };
    if n > 0 {
        let mut work: Vec<BasicBlock> = vec![START_BLOCK];
        ein.insert(START_BLOCK, BTreeSet::new());
        while let Some(bb) = work.pop() {
            let mut st = ein[&bb].clone();
            let data = &body[bb];
            for i in 0..=data.statements.len() { transfer(Location { block: bb, statement_index: i }, &mut st); }
            for succ in data.terminator.successors() {
                let e = ein.entry(succ); 
                let mut changed = matches!(e, std::collections::btree_map::Entry::Vacant(_));
                let e = e.or_default();
                for m in &st { changed |= e.insert(*m); }
                if changed { work.push(succ); }
            }
        }
    }
    let mut points: BTreeMap<(u32, u32), (BTreeMap<usize, St>, BTreeMap<usize, St>)> = BTreeMap::new();
    let mut weak = points.clone();
    for (bb, data) in body.basic_blocks.iter_enumerated() {
        if data.is_cleanup { continue; }
        let mut rm = ein.get(&bb).cloned().unwrap_or_default();
        if matches!(data.terminator.kind, TerminatorKind::Unreachable) && data.statements.is_empty() { continue; }
        for i in 0..=data.statements.len() {
            let loc = Location { block: bb, statement_index: i };
            let (sp, nop) = match data.statements.get(i) {
                Some(st) => (st.source_info.span, !matches!(st.kind, StatementKind::Assign(..) | StatementKind::Intrinsic(..) | StatementKind::SetDiscriminant { .. })),
                None => (data.terminator.source_info.span, matches!(data.terminator.kind, TerminatorKind::Goto { .. } | TerminatorKind::FalseEdge { .. } | TerminatorKind::FalseUnwind { .. })),
            };
            let mut snap = |after: bool, rm: &BTreeSet<usize>| {
                if after { inits.seek_after_primary_effect(loc); unin.seek_after_primary_effect(loc); } else { inits.seek_before_primary_effect(loc); unin.seek_before_primary_effect(loc); }
                let MaybeReachable::Reachable(is) = inits.get() else { return None };
                let us = unin.get();
                let mut m = BTreeMap::new();
                for (vi, v) in vars.iter().enumerate() {
                    // A captured variable is a field of the closure environment. A place behind a reference has no
                    // move path of its own (nothing can be moved out of it): leave it unmarked.
                    let rustc_mir_dataflow::move_paths::LookupResult::Exact(mp) = md.rev_lookup.find(v.1.as_ref()) else { continue };
                    let mut st = St::default();
                    let leafy = |mpi: MovePathIndex| (is.contains(mpi), us.contains(mpi));
                    let (a, b) = leafy(mp);
                    st.init = a; st.uninit = b;
                    let mut stack: Vec<MovePathIndex> = md.move_paths[mp].children(&md.move_paths).map(|x| x.0).collect();
                    while let Some(c) = stack.pop() {
                        let (ci, cu) = leafy(c);
                        if cu && !(b && !a) { st.parts.insert(format!("{}{}", if ci { "?" } else { "" }, place_name(body, tcx, &md.move_paths[c].place, v.1.projection.len(), &v.0))); }
                        else { stack.extend(md.move_paths[c].children(&md.move_paths).map(|x| x.0)); }
                    }
                    if b || !st.parts.is_empty() {
                        for r in rm { let mo = &md.move_outs[rustc_mir_dataflow::move_paths::MoveOutIndex::from_usize(*r)];
                            if md.base_local(mo.path) == v.1.local && (mo.path == mp || md.move_paths[mo.path].parents(&md.move_paths).any(|x| x.0 == mp) || md.move_paths[mp].parents(&md.move_paths).any(|x| x.0 == mo.path)) {
                                let term = mo.source.statement_index == body[mo.source.block].statements.len();
                                // StorageDead also counts as a move-out in MoveData; tell it apart.
                                let dead = !term && matches!(body[mo.source.block].statements[mo.source.statement_index].kind, StatementKind::StorageDead(_));
                                let isdrop = term && matches!(body[mo.source.block].terminator.kind, TerminatorKind::Drop { .. });
                                let line = pos(body.source_info(mo.source).span).0;
                                if dead { } else if isdrop { st.dropped_at.insert(line); } else { st.moved_at.insert(line); }
                            } }
                    }
                    m.insert(vi, st);
                }
                Some(m)
            };
            let before = snap(false, &rm);
            transfer(loc, &mut rm);
            let after = snap(true, &rm);
                        let (Some(before), Some(after)) = (before, after) else { continue };
            // codegen attributes a call to `fn_span` (the method name), not to the whole expression
            if let (None, TerminatorKind::Call { fn_span, .. }) = (data.statements.get(i), &data.terminator.kind) && pos(*fn_span) != pos(sp) {
                let e = points.entry(pos(*fn_span)).or_default();
                join(&mut e.0, before.clone()); join(&mut e.1, after.clone());
            }
            let e = if nop { weak.entry(pos(sp)).or_default() } else { points.entry(pos(sp)).or_default() };
            join(&mut e.0, before); join(&mut e.1, after);
        }
    }
    // Positions that only carry storage markers: drop-flag writes are emitted there.
    for (k, v) in weak { points.entry(k).or_insert(v); }
    let file = match sm.span_to_filename(body.span) { rustc_span::FileName::Real(r) => r.local_path().map(|p| p.display().to_string()).unwrap_or_default(), _ => String::new() };
    let (l0, l1) = (sm.lookup_char_pos(body.span.lo()).line, sm.lookup_char_pos(body.span.hi()).line);
    let _ = write!(s, "{{\"path\":{:?},\"file\":{:?},\"lines\":[{l0},{l1}],\"generic\":{},\"vars\":[", tcx.def_path_str(def), file, tcx.generics_of(def).requires_monomorphization(tcx));
    for (i, v) in vars.iter().enumerate() {
        let needs_drop = v.1.ty(body, tcx).ty.needs_drop(tcx, body.typing_env(tcx));
        let _ = write!(s, "{}[{:?},{},{},{},{}]", if i > 0 { "," } else { "" }, v.0, v.2, v.3, v.4, needs_drop);
    }
    s.push_str("],\"points\":[");
    for (i, ((l, c), (b, a))) in points.iter().enumerate() {
        let _ = write!(s, "{}[{l},{c},{},{}]", if i > 0 { "," } else { "" }, enc(b), enc(a));
    }
    s.push_str("]}");
}
fn place_name<'tcx>(body: &Body<'tcx>, tcx: TyCtxt<'tcx>, p: &Place<'tcx>, skip: usize, base: &str) -> String {
    let mut out = base.to_string();
    let mut pt = rustc_middle::mir::PlaceTy::from_ty(body.local_decls[p.local].ty);
    for (i, e) in p.projection.iter().enumerate() {
        if i >= skip { match e {
            ProjectionElem::Field(f, _) => match pt.ty.kind() {
                rustc_middle::ty::Adt(ad, _) => { let v = pt.variant_index.unwrap_or(rustc_abi::VariantIdx::from_u32(0)); let _ = write!(out, ".{}", ad.variant(v).fields[f].name); }
                _ => { let _ = write!(out, ".{}", f.index()); }
            },
            ProjectionElem::Downcast(Some(n), _) => { let _ = write!(out, "::{n}"); }
            ProjectionElem::Deref => out = format!("(*{out})"),
            _ => out.push_str("[..]"),
        } }
        pt = pt.projection_ty(tcx, e);
    }
    out
}
fn join(into: &mut BTreeMap<usize, St>, from: BTreeMap<usize, St>) {
    for (k, v) in from { let e = into.entry(k).or_default();
        // Two MIR locations share this position but disagree: ambiguous, not a real "maybe".
        if e.seen && (e.init, e.uninit, &e.parts) != (v.init, v.uninit, &v.parts) { e.amb = true; } e.seen = true; e.init |= v.init; e.uninit |= v.uninit; e.moved_at.extend(v.moved_at); e.dropped_at.extend(v.dropped_at); e.parts.extend(v.parts); }
}
// Only non-"definitely init" variables are written; an absent index means definitely initialized.
fn enc(m: &BTreeMap<usize, St>) -> String {
    let mut o = String::from("{"); let mut first = true;
    for (k, v) in m {
        if v.init && !v.uninit && v.parts.is_empty() { continue; }
        if !first { o.push(','); } first = false;
        let k2 = if v.amb { "ambiguous" } else if !v.uninit { "partial" } else if v.init { "maybe" } else { "uninit" };
        let _ = write!(o, "\"{k}\":[\"{k2}\",{:?},{:?},{:?}]", Vec::from_iter(&v.moved_at), Vec::from_iter(&v.dropped_at), Vec::from_iter(&v.parts));
    }
    o.push('}'); o
}
