//! `just test-affected`: what changed, which map to ask, and running the choice.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::Result;
use crate::choose::Evidence;
use crate::filter::render;
use crate::git::{Repo, Snapshot, Version};
use crate::map::{Map, Test};
use crate::plan::Plan;
use crate::sources::Cache;

/// Merges to covered code since a map was recorded, after which it is not used. The replay
/// measures what an older map misses (`--drift`).
const MAX_DRIFT: u32 = 20;

/// From here on, say that a map is getting old.
const STALE_DRIFT: u32 = 10;

/// Sources whose changes make a map older: `is_code`, as git pathspecs.
const COVERED: &[&str] = &[
    "crates/*/src/*",
    "crates/*/tests/*",
    // They decide what the engine sees, and so which code a test reaches.
    "crates/ferros-tests/fixtures/*",
    "Cargo.lock",
    ":!crates/ferros-lints",
    ":!crates/ferros-test-affected",
];

/// Where the maps of every worktree are, each `<commit>.regions`.
fn maps_dir(repo: &Repo) -> Result<PathBuf>
{
    Ok(repo.common_dir()?.join("ferros/test-affected"))
}

/// How many maps a choice reads.
const MAPS: usize = 3;

/// A map, the commit it is of, and how many merges changed covered code since.
struct Recorded
{
    path: PathBuf,
    commit: String,
    drift: u32,
}

/// The maps recorded closest before `commit`, closest first, or why there is none to use.
fn find_maps(repo: &Repo, commit: &str) -> Result<std::result::Result<Vec<Recorded>, String>>
{
    let limit = match std::env::var("FERROS_TEST_AFFECTED_MAX_DRIFT") {
        Ok(limit) => limit.parse()?,
        Err(_) => MAX_DRIFT,
    };
    let mut found = Vec::new();
    for path in maps(repo)? {
        // `<commit>.regions`, or `<commit>.again.regions` for a second recording.
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let recorded = name.split('.').next().unwrap_or_default().to_owned();
        if !repo.succeeds(&["merge-base", "--is-ancestor", &recorded, commit]) {
            continue;
        }
        let range = format!("{recorded}..{commit}");
        let mut args = vec!["rev-list", "--count", "--first-parent", &range, "--"];
        args.extend(COVERED);
        let drift = repo.git(&args)?.trim().parse()?;
        found.push(Recorded {
            path,
            commit: recorded,
            drift,
        });
    }
    found.sort_by_key(|recorded| recorded.drift);
    let least = found.first().map(|recorded| recorded.drift);
    found.retain(|recorded| recorded.drift <= limit);
    found.truncate(MAPS);
    Ok(match least {
        None => Err("no map; record one with `just test-affected-map`".to_owned()),
        Some(drift) if found.is_empty() => Err(format!(
            "the map is {drift} merges old; record a new one with `just test-affected-map`"
        )),
        Some(_) => Ok(found),
    })
}

/// Reads maps for a change to `old`, whose commit is `base`.
fn read_maps(repo: &Repo, found: &[Recorded], base: &str, old: &Snapshot) -> Result<Evidence>
{
    let read = |recorded: &Recorded| -> Result<(Map, Snapshot)> {
        let range = [
            "diff",
            "-z",
            "--name-only",
            "--no-renames",
            &recorded.commit,
            base,
            "--",
            "crates",
        ];
        let differing = repo.paths(&range)?;
        Ok((
            Map::read(&recorded.path)?,
            repo.snapshot_like(&recorded.commit, old, &differing)?,
        ))
    };
    let (closest, others) = found.split_first().ok_or("no map")?;
    let mut evidence = Evidence {
        newest: read(closest)?,
        earlier: Vec::new(),
    };
    for recorded in others {
        let (mut map, sources) = read(recorded)?;
        map.renumber(&evidence.newest.0.tests);
        evidence.earlier.push((map, sources));
    }
    Ok(evidence)
}

fn maps(repo: &Repo) -> Result<Vec<PathBuf>>
{
    let dir = maps_dir(repo)?;
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut maps = entries.map(|entry| Ok(entry?.path())).collect::<Result<Vec<_>>>()?;
    maps.retain(|path| path.extension().is_some_and(|extension| extension == "regions"));
    maps.sort();
    Ok(maps)
}

pub fn print_map_path(commit: &str) -> Result<ExitCode>
{
    for recorded in find_maps(&Repo::discover()?, commit)?? {
        println!("{}", recorded.path.display());
    }
    Ok(ExitCode::SUCCESS)
}

/// The changed paths and what they select.
struct Chosen
{
    base: String,
    paths: BTreeSet<String>,
    plan: Plan,
    tests: Vec<Test>,
    /// How many merges old the map is.
    drift: Option<u32>,
}

fn choose(repo: &Repo, base: Option<&str>) -> Result<Chosen>
{
    let base = merge_base(repo, base)?;
    let mut paths = repo.paths(&["diff", "-z", "--name-only", "--no-renames", &base, "--"])?;
    paths.extend(repo.paths(&["diff", "-z", "--cached", "--name-only", "--no-renames", &base, "--"])?);
    paths.extend(repo.paths(&["ls-files", "-z", "--others", "--exclude-standard"])?);
    let new = repo.snapshot(Version::WorkingTree)?;
    let old = repo.snapshot_like(&base, &new, &paths)?;
    let found = find_maps(repo, &base)?;
    let drift = found
        .as_ref()
        .ok()
        .and_then(|found| found.first())
        .map(|recorded| recorded.drift);
    let evidence = found.and_then(|found| read_maps(repo, &found, &base, &old).map_err(|error| error.to_string()));
    let plan = Plan::new(
        &Cache::default(),
        &paths,
        &old,
        &new,
        evidence.as_ref().map_err(String::as_str),
    );
    let tests = evidence.map_or_default(|evidence| evidence.newest.0.tests);
    Ok(Chosen {
        base,
        paths,
        plan,
        tests,
        drift,
    })
}

/// The merge base with `base`, else the newer of those with `trunk` and `origin/trunk`: a
/// worktree's local `trunk` is often behind origin's, or the other way round.
fn merge_base(repo: &Repo, base: Option<&str>) -> Result<String>
{
    let find = |base: &str| {
        repo.git(&["merge-base", base, "HEAD"])
            .ok()
            .map(|commit| commit.trim().to_owned())
    };
    if let Some(base) = base {
        return find(base).ok_or_else(|| format!("no merge base between {base} and HEAD").into());
    }
    let mut newest: Option<String> = None;
    for candidate in ["refs/heads/trunk", "refs/remotes/origin/trunk"].into_iter().filter_map(find) {
        if newest
            .as_ref()
            .is_none_or(|newest| repo.succeeds(&["merge-base", "--is-ancestor", newest, &candidate]))
        {
            newest = Some(candidate);
        }
    }
    newest.ok_or_else(|| "no merge base with trunk or origin/trunk; pass a BASE".into())
}

pub fn affected(base: Option<&str>, plan_only: bool) -> Result<ExitCode>
{
    let repo = Repo::discover()?;
    let Chosen {
        base,
        paths,
        plan,
        tests,
        drift,
    } = choose(&repo, base)?;
    let short: String = base.chars().take(8).collect();
    println!("test-affected: {} changed path(s) since {short}", paths.len());
    let (unit, integration) = match &plan.everything {
        Some(why) => {
            println!("full suites: {why}");
            (Some(String::new()), Some(String::new()))
        }
        None => render(&plan.filters, &tests, &plan.tests),
    };
    let mut reasons = plan.reasons.clone();
    reasons.sort_by_key(|(what, count)| (std::cmp::Reverse(*count), what.clone()));
    for (what, count) in reasons.iter().take(5).filter(|_| plan.everything.is_none()) {
        println!("  {count} test(s) for {what}");
    }
    if reasons.len() > 5 && plan.everything.is_none() {
        println!("  and {} more change(s)", reasons.len() - 5);
    }
    let count = |integration: bool| {
        let of_suite = tests
            .iter()
            .enumerate()
            .filter(|(_, test)| test.is_integration() == integration && test.package() != "ferros-lints");
        let chosen = of_suite
            .clone()
            .filter(|(number, test)| plan.selects(test, Some(*number)))
            .count();
        (chosen, of_suite.count())
    };
    for (name, set, integration) in [("unit", &unit, false), ("integration", &integration, true)] {
        let (chosen, all) = count(integration);
        match set.as_deref() {
            None => println!("{name}: none"),
            Some("") => println!("{name}: all"),
            // A long list of tests is for nextest, not for reading.
            Some(set) if set.len() > 400 && !plan_only => println!("{name}: {chosen} of {all} tests"),
            Some(set) => println!("{name}: {chosen} of {all} tests: {set}"),
        }
    }
    if let Some(drift) = drift.filter(|drift| *drift > STALE_DRIFT && !paths.is_empty()) {
        println!(
            "note: the map is {drift} merges old and is dropped after {MAX_DRIFT}; `just test-affected-map` on trunk \
             records one"
        );
    }
    if plan.scripts {
        println!("note: shell scripts changed; run `just test-scripts`");
    }
    // ferros-lints scans every crate's sources; it is a gate of its own, not part of this loop.
    let rust = paths.iter().any(|path| is_crate_source(path));
    if rust && plan.everything.is_none() && !unit.as_ref().is_some_and(|set| set.contains("ferros-lints")) {
        println!("note: boundary and file-map lints are not included; `just check-boundary` runs them");
    }
    if plan_only {
        return Ok(ExitCode::SUCCESS);
    }
    for (recipe, set) in [("test", unit), ("test-integration", integration)] {
        let Some(set) = set else { continue };
        let status = Command::new("just")
            .current_dir(&repo.root)
            .arg(recipe)
            .args(Some(set).filter(|set| !set.is_empty()))
            .status()?;
        if !status.success() {
            return Ok(ExitCode::from(
                status.code().and_then(|code| u8::try_from(code).ok()).unwrap_or(1),
            ));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn is_crate_source(path: &str) -> bool
{
    path.starts_with("crates/") && Path::new(path).extension().is_some_and(|extension| extension == "rs")
}

/// Reads nextest's output (`just check` passes a failed step's log) and names each failed test
/// that the choice for the current change would have skipped.
pub fn missed(logs: &[&str]) -> Result<ExitCode>
{
    let mut failed = BTreeSet::new();
    for log in logs {
        failed.extend(String::from_utf8_lossy(&fs::read(log)?).lines().filter_map(failed_test));
    }
    // ferros-lints is `just check-boundary`, which a choice never claims to cover.
    failed.retain(|test| test.package() != "ferros-lints");
    if failed.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    let Chosen { plan, tests, .. } = choose(&Repo::discover()?, None)?;
    for test in failed {
        if !plan.selects(&test, tests.iter().position(|other| *other == test)) {
            println!(
                "test-affected would have skipped this failing test: {} {}",
                test.binary, test.name
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The test of a line such as `FAIL [ 0.1s] (1/2) <binary id> <test>`; the counter is optional.
fn failed_test(line: &str) -> Option<Test>
{
    const STATUSES: &[&str] = &["FAIL", "TIMEOUT", "TMT", "LEAK-FAIL", "LKFAIL", "ABORT"];
    let plain = without_colors(line);
    let (status, rest) = plain.split_once('[')?;
    let mut words = status.split_whitespace();
    let mut first = words.next()?;
    if first == "TRY" {
        first = words.nth(1)?;
    }
    if !STATUSES.contains(&first) && !first.starts_with("SIG") {
        return None;
    }
    let rest = rest.split_once(']')?.1.trim();
    let rest = if rest.starts_with('(') {
        rest.split_once(')')?.1.trim()
    } else {
        rest
    };
    let (binary, name) = rest.split_once(' ')?;
    let is_test = !name.is_empty() && !name.contains(' ');
    is_test.then(|| Test {
        binary: binary.to_owned(),
        name: name.to_owned(),
    })
}

fn without_colors(line: &str) -> String
{
    let mut plain = String::new();
    let mut parts = line.split("\u{1b}[");
    plain.push_str(parts.next().unwrap_or_default());
    for part in parts {
        plain.push_str(part.split_once('m').map_or(part, |(_, text)| text));
    }
    plain
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn reads_the_failed_tests_of_a_log()
    {
        let test = |line: &str| failed_test(line).map(|test| format!("{} {}", test.binary, test.name));
        let wanted = Some("ferros-tests::native stepping::one".to_owned());
        assert_eq!(
            test("        FAIL [   0.157s] ( 580/1147) ferros-tests::native stepping::one"),
            wanted
        );
        assert_eq!(test("     TIMEOUT [ 150.001s] ferros-tests::native stepping::one"), wanted);
        assert_eq!(
            test("  TRY 2 SIGSEGV [ 0.1s] (1/2) ferros-tests::native stepping::one"),
            wanted
        );
        assert_eq!(
            test("\u{1b}[31;1m  FAIL\u{1b}[0m [ 0.1s] (1/2) \u{1b}[35mferros-tests::native\u{1b}[0m stepping::one"),
            wanted
        );
        assert_eq!(
            test("        PASS [   0.157s] ( 580/1147) ferros-tests::native stepping::one"),
            None
        );
        assert_eq!(test("error: FAIL to build [x] y"), None);
    }
}
