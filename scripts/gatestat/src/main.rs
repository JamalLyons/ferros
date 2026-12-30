// How often do real Ferros edits pass carnage's own gate? Uses carnage::gate itself.
// gatestat REPO SINCE  -> commit, file and single-hunk level; and function eligibility per hot file.
use carnage::gate::{GateDecision, evaluate_gate, fingerprint_source};
use std::{collections::BTreeMap, process::Command};
use syn::visit::Visit;
fn git(repo: &str, a: &[&str]) -> String {
    String::from_utf8_lossy(&Command::new("git").arg("-C").arg(repo).args(a).output().unwrap().stdout).into_owned()
}
fn gate(old: &str, new: &str) -> &'static str {
    let (Ok(a), Ok(b)) = (fingerprint_source(old), fingerprint_source(new)) else { return "does not parse" };
    match evaluate_gate(&a, &b) {
        GateDecision::NoChange => "no-change",
        GateDecision::BodyOnly { .. } => "body-only",
        GateDecision::TestOnly { .. } => "test-only",
        _ => "fallback",
    }
}
// (old_start,old_len,new lines) of each -U0 hunk
fn hunks(diff: &str) -> Vec<(usize, usize, Vec<String>)> {
    let mut v: Vec<(usize, usize, Vec<String>)> = vec![];
    for l in diff.lines() {
        if let Some(r) = l.strip_prefix("@@ -") {
            let o = r.split(' ').next().unwrap();
            let (s, n) = o.split_once(',').unwrap_or((o, "1"));
            v.push((s.parse().unwrap(), n.parse().unwrap(), vec![]));
        } else if let (Some(h), Some(t)) = (v.last_mut(), l.strip_prefix('+')) { h.2.push(t.to_string()); }
    }
    v
}
fn apply(old: &str, h: &(usize, usize, Vec<String>)) -> String {
    let lines: Vec<&str> = old.lines().collect();
    let at = if h.1 == 0 { h.0 } else { h.0 - 1 };
    let mut out: Vec<&str> = lines[..at].to_vec();
    out.extend(h.2.iter().map(String::as_str));
    out.extend(&lines[at + h.1..]);
    out.join("\n") + "\n"
}
#[derive(Default)]
struct Fns(usize);
impl<'a> Visit<'a> for Fns {
    fn visit_item_fn(&mut self, n: &'a syn::ItemFn) { self.0 += 1; syn::visit::visit_item_fn(self, n) }
    fn visit_impl_item_fn(&mut self, n: &'a syn::ImplItemFn) { self.0 += 1; syn::visit::visit_impl_item_fn(self, n) }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (repo, since) = (&a[1], &a[2]);
    let mut commits: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut files, mut hs) = (BTreeMap::<&str, usize>::new(), BTreeMap::<&str, usize>::new());
    let mut hot: BTreeMap<String, usize> = BTreeMap::new();
    let log = git(repo, &["log", "--no-merges", "--since", since, "--format=%H", "--", "crates/*.rs"]);
    for c in log.lines() {
        let st = git(repo, &["diff", "--name-status", "--no-renames", &format!("{c}^"), c]);
        let mut worst = "body/test-only";
        let mut any = false;
        for l in st.lines() {
            let (s, p) = l.split_once('\t').unwrap();
            if !p.ends_with(".rs") || !p.starts_with("crates/") || p.contains("/fixtures/") { 
                if p == "Cargo.toml" || p.ends_with("/Cargo.toml") || p == "Cargo.lock" { worst = "fallback"; } continue; }
            any = true;
            if s != "M" { worst = "fallback"; *files.entry("file added/removed").or_default() += 1; continue; }
            *hot.entry(p.into()).or_default() += 1;
            let old = git(repo, &["show", &format!("{c}^:{p}")]);
            let new = git(repo, &["show", &format!("{c}:{p}")]);
            let g = gate(&old, &new);
            *files.entry(g).or_default() += 1;
            if g == "fallback" { worst = "fallback"; }
            for h in hunks(&git(repo, &["diff", "-U0", &format!("{c}^"), c, "--", p])) {
                *hs.entry(gate(&old, &apply(&old, &h))).or_default() += 1;
            }
        }
        if any { *commits.entry(worst).or_default() += 1; }
    }
    let show = |n: &str, m: &BTreeMap<&str, usize>| {
        let t: usize = m.values().sum();
        println!("{n}: {t}"); for (k, v) in m { println!("  {k:<20} {v:>5}  {:.1}%", 100.0 * *v as f64 / t as f64); }
    };
    show("commits (all files)", &commits); show("files in a commit", &files); show("single hunks (git diff -U0), applied alone", &hs);
    let mut hot: Vec<_> = hot.into_iter().filter(|(p, _)| p.contains("/src/") && !p.contains("test")).collect();
    hot.sort_by(|a, b| b.1.cmp(&a.1));
    let (mut e, mut t, mut n) = (0, 0, 0);
    println!("functions in the most-edited src files: eligible bodies + isolated tests / all fns");
    for (p, k) in hot.iter() {
        if n == 30 { break }
        let Ok(s) = std::fs::read_to_string(format!("{repo}/{p}")) else { continue };
        n += 1;
        let fp = fingerprint_source(&s).unwrap(); let mut f = Fns::default(); f.visit_file(&syn::parse_file(&s).unwrap());
        let ok = fp.private_bodies.len() + fp.test_bodies.len(); e += ok; t += f.0;
        println!("  {k:>3} edits  {ok:>3}/{:<3} {p}", f.0);
    }
    println!("  total {e}/{t} = {:.1}%", 100.0 * e as f64 / t as f64);
}
