//! Would the choice have caught it? Replays changes that are known to make tests fail.
//!
//! A case is one JSON object per line:
//!
//! - `{"name", "kind", "base", "diff", "failed"}`: a change to commit `base` and the tests a
//!   full run of both suites failed with it
//! - `{"name", "commit", "failed"}`: a merged pull request and the tests it added that fail
//!   without it; only its changes to `crates/*/src` are replayed, since its own tests would
//!   select themselves. A map from before it cannot know those tests, so the failures are looked
//!   up with the closest later map that does. How much is skipped comes from the earlier map,
//!   as for someone working on the pull request

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::rc::Rc;
use std::{fs, thread};

use serde::Deserialize;

use crate::Result;
use crate::choose::Evidence;
use crate::git::{Repo, Snapshot, Version};
use crate::map::{Map, Test};
use crate::plan::Plan;
use crate::sources::Cache;

#[derive(Debug, Deserialize)]
pub struct Case
{
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub diff: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    pub failed: Vec<String>,
}

#[derive(Deserialize)]
struct Times
{
    tests: Vec<Time>,
}

#[derive(Deserialize)]
struct Time
{
    binary: String,
    test: String,
    cpu_s: f64,
}

/// What one case showed.
#[derive(Debug)]
pub struct Outcome
{
    pub name: String,
    pub kind: String,
    pub missed: Vec<String>,
    /// Share of the test CPU the choice leaves out.
    pub skipped: f64,
    pub everything: Option<String>,
    pub reasons: Vec<(String, usize)>,
    pub map: String,
    /// How the failures of a pull request were looked up: the later map and what it skips.
    pub checked: Option<(String, f64)>,
    /// Failures that no map knows, so nothing was checked.
    pub unknown: usize,
}

#[derive(Debug)]
pub struct Replay
{
    pub repo: Repo,
    /// Folder of maps, each named after its commit.
    pub maps: PathBuf,
    /// How many merges old a map must at least be.
    pub drift: u32,
    /// Replay all files of a pull request, as someone working on it would see it.
    pub whole: bool,
    cpu: HashMap<Test, f64>,
    evidence: BTreeMap<String, Rc<Evidence>>,
    snapshots: BTreeMap<String, Snapshot>,
    cache: Cache,
}

impl Replay
{
    /// `scratch` gets the objects of the trees the replay builds, so none reach the repository.
    pub fn new(mut repo: Repo, maps: PathBuf, times: &Path, scratch: &Path) -> Result<Self>
    {
        let times: Times = serde_json::from_str(&fs::read_to_string(times)?)?;
        let cpu = times
            .tests
            .into_iter()
            .map(|time| {
                (
                    Test {
                        binary: time.binary,
                        name: time.test,
                    },
                    time.cpu_s,
                )
            })
            .collect();
        let objects = repo.common_dir()?.join("objects");
        fs::create_dir_all(scratch.join("objects"))?;
        repo.env = vec![
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES".to_owned(), objects),
            ("GIT_OBJECT_DIRECTORY".to_owned(), scratch.join("objects")),
            ("GIT_INDEX_FILE".to_owned(), scratch.join("index")),
        ];
        Ok(Self {
            repo,
            maps,
            drift: 0,
            whole: false,
            cpu,
            evidence: BTreeMap::new(),
            snapshots: BTreeMap::new(),
            cache: Cache::default(),
        })
    }

    fn snapshot(&mut self, commit: &str) -> Result<Snapshot>
    {
        if let Some(known) = self.snapshots.get(commit) {
            return Ok(known.clone());
        }
        let snapshot = self.repo.snapshot(Version::Commit(commit))?;
        self.snapshots.insert(commit.to_owned(), snapshot.clone());
        Ok(snapshot)
    }

    /// The commits that have a map: whether it is later than `base`, how many merges apart.
    fn recorded(&self, base: &str) -> Result<Vec<(bool, u32, String)>>
    {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.maps)? {
            let path = entry?.path();
            let Some(commit) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".regions"))
            else {
                continue;
            };
            let older = self.repo.succeeds(&["merge-base", "--is-ancestor", commit, base]);
            let range = if older {
                format!("{commit}..{base}")
            } else {
                format!("{base}..{commit}")
            };
            let distance = self
                .repo
                .git(&["rev-list", "--count", "--first-parent", &range])?
                .trim()
                .parse()?;
            found.push((!older, distance, commit.to_owned()));
        }
        found.sort();
        Ok(found)
    }

    fn evidence(&mut self, commit: &str) -> Result<Rc<Evidence>>
    {
        if let Some(known) = self.evidence.get(commit) {
            return Ok(Rc::clone(known));
        }
        let map = Map::read(&self.maps.join(format!("{commit}.regions")))?;
        let evidence = Rc::new(Evidence {
            newest: (map, self.snapshot(commit)?),
            earlier: Vec::new(),
        });
        self.evidence.insert(commit.to_owned(), Rc::clone(&evidence));
        Ok(evidence)
    }

    /// The share of the test CPU a plan leaves out.
    fn skipped(&self, plan: &Plan, evidence: &Evidence) -> Result<f64>
    {
        let mean = self.cpu.values().sum::<f64>() / f64::from(u32::try_from(self.cpu.len())?);
        let (mut all, mut run) = (0.0, 0.0);
        let tests = evidence.newest.0.tests.iter().enumerate();
        for (number, test) in tests.filter(|(_, test)| test.package() != "ferros-lints") {
            let cpu = self.cpu.get(test).copied().unwrap_or(mean);
            all += cpu;
            if plan.selects(test, Some(number)) {
                run += cpu;
            }
        }
        Ok(1.0 - run / all)
    }

    /// The commit a case starts from and the tree or commit it ends at.
    fn versions(&self, case: &Case) -> Result<(String, String)>
    {
        let resolve = |name: &str| {
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                self.repo.git(&["rev-parse", "--verify", name])?.trim().to_owned(),
            )
        };
        if let Some(commit) = &case.commit {
            return Ok((resolve(&format!("{commit}^1"))?, resolve(commit)?));
        }
        let base = resolve(case.base.as_deref().ok_or("a case needs a base or a commit")?)?;
        self.repo.git(&["read-tree", &base])?;
        let mut apply = self
            .repo
            .command(["apply", "--cached", "--unidiff-zero", "--recount", "--whitespace=nowarn", "-"]);
        let mut child = apply.stdin(Stdio::piped()).spawn()?;
        child
            .stdin
            .take()
            .ok_or("git apply has no input")?
            .write_all(case.diff.as_deref().unwrap_or_default().as_bytes())?;
        if !child.wait()?.success() {
            return Err(format!("{}: its diff does not apply", case.name).into());
        }
        Ok((base, self.repo.git(&["write-tree"])?.trim().to_owned()))
    }

    pub fn run(&mut self, case: &Case) -> Result<Outcome>
    {
        let (base, end) = self.versions(case)?;
        let mut paths = self.repo.paths(&["diff", "-z", "--name-only", "--no-renames", &base, &end])?;
        if case.commit.is_some() && !self.whole {
            let engine = |path: &String| {
                path.split('/').nth(2) == Some("src")
                    && path.starts_with("crates/")
                    && !path.starts_with("crates/ferros-tests/")
            };
            paths.retain(engine);
        }
        let old = self.snapshot(&base)?;
        let mut new = self.repo.snapshot_like(&end, &old, &paths)?;
        new.retain(|path, _| old.contains_key(path) || paths.contains(path));
        let failed = case
            .failed
            .iter()
            .map(|failed| test_of(failed))
            .collect::<Result<BTreeSet<_>>>()?;
        let recorded = self.recorded(&base)?;
        // The closest that is old enough, else the closest after.
        let near = recorded.iter().find(|(later, distance, _)| *later || *distance >= self.drift);
        let (later, distance, commit) = near.ok_or("no map")?;
        let map = format!("{}{distance}", if *later { "+" } else { "-" });
        let evidence = self.evidence(commit)?;
        let plan = Plan::new(&self.cache, &paths, &old, &new, Ok(&evidence));
        let skipped = self.skipped(&plan, &evidence)?;
        let number = |evidence: &Evidence, test: &Test| evidence.newest.0.tests.iter().position(|other| other == test);
        let (mut missed, mut unknown, mut checked) = (BTreeSet::new(), failed, None);
        if case.commit.is_none() || self.whole {
            // Its files are all there, so a test the map does not know has to be chosen by name.
            missed.extend(
                unknown
                    .iter()
                    .filter(|test| !plan.selects(test, number(&evidence, test)))
                    .cloned(),
            );
            unknown.clear();
        } else {
            for (_, distance, commit) in recorded.iter().filter(|(later, ..)| *later) {
                if unknown.is_empty() {
                    break;
                }
                let evidence = self.evidence(commit)?;
                let (known, rest): (BTreeSet<_>, _) =
                    unknown.into_iter().partition(|test| number(&evidence, test).is_some());
                unknown = rest;
                if known.is_empty() {
                    continue;
                }
                let plan = Plan::new(&self.cache, &paths, &old, &new, Ok(&evidence));
                missed.extend(known.into_iter().filter(|test| !plan.selects(test, number(&evidence, test))));
                if checked.is_none() {
                    checked = Some((format!("+{distance}"), self.skipped(&plan, &evidence)?));
                }
            }
        }
        Ok(Outcome {
            name: case.name.clone(),
            kind: case
                .kind
                .clone()
                .unwrap_or_else(|| if case.commit.is_some() { "pull requests" } else { "mutations" }.to_owned()),
            missed: missed.iter().map(|test| format!("{} {}", test.binary, test.name)).collect(),
            skipped,
            everything: plan.everything,
            reasons: plan.reasons,
            map,
            checked,
            unknown: unknown.len(),
        })
    }
}

/// `<binary id> <test>`
fn test_of(failed: &str) -> Result<Test>
{
    let (binary, name) = failed
        .split_once(' ')
        .ok_or_else(|| format!("not a binary id and a test: {failed}"))?;
    Ok(Test {
        binary: binary.to_owned(),
        name: name.to_owned(),
    })
}

/// Every case of the `.jsonl` files in a folder.
pub fn cases(folder: &Path) -> Result<Vec<Case>>
{
    let mut files: Vec<PathBuf> = fs::read_dir(folder)?.map(|entry| Ok(entry?.path())).collect::<Result<_>>()?;
    files.retain(|path| path.extension().is_some_and(|extension| extension == "jsonl"));
    files.sort();
    let mut cases = Vec::new();
    for file in files {
        for line in fs::read_to_string(&file)?.lines() {
            cases.push(serde_json::from_str(line).map_err(|error| format!("{}: {error}", file.display()))?);
        }
    }
    Ok(cases)
}

/// `just test-affected-replay`.
pub fn run(options: &[&str]) -> Result<ExitCode>
{
    let repo = Repo::discover()?;
    let mut sample = repo.root.join("crates/ferros-test-affected/sample");
    let mut maps = repo.common_dir()?.join("ferros/test-affected");
    let target = std::env::var("CARGO_TARGET_DIR").map_or_else(|_| repo.root.join("target"), PathBuf::from);
    let mut times = target.join("test-times/test-times.json");
    let (mut verbose, mut drift, mut whole) = (false, 0, false);
    let mut options = options.iter();
    while let Some(option) = options.next() {
        let mut value = || options.next().copied().ok_or_else(|| format!("{option} needs a value"));
        match *option {
            "--verbose" => verbose = true,
            "--whole" => whole = true,
            "--maps" => maps = value()?.into(),
            "--times" => times = value()?.into(),
            "--drift" => drift = value()?.parse()?,
            other if other.starts_with('-') => return Err(format!("unknown option {other}").into()),
            folder => sample = folder.into(),
        }
    }
    if !times.exists() {
        return Err(format!("{} is missing; run `just test-times` first", times.display()).into());
    }
    let cases = cases(&sample)?;
    println!("Replaying {} changes", cases.len());
    let outcomes = replay_all(&repo, &cases, &maps, &times, (drift, whole))?;
    let mut kinds: BTreeMap<&str, Vec<&Outcome>> = BTreeMap::new();
    for outcome in &outcomes {
        if verbose {
            print(outcome);
        } else {
            outcome
                .missed
                .iter()
                .for_each(|missed| println!("MISSED by {}: {missed}", outcome.name));
        }
        kinds.entry(&outcome.kind).or_default().push(outcome);
    }
    for (kind, outcomes) in &kinds {
        println!("{kind}: {}", summary(outcomes));
    }
    println!("all: {}", summary(&outcomes.iter().collect::<Vec<_>>()));
    let missed = outcomes.iter().any(|outcome| !outcome.missed.is_empty());
    Ok(if missed { ExitCode::from(1) } else { ExitCode::SUCCESS })
}

/// Each thread takes every nth case, since parsed sources stay in the thread that parsed them.
fn replay_all(repo: &Repo, cases: &[Case], maps: &Path, times: &Path, (drift, whole): (u32, bool)) -> Result<Vec<Outcome>>
{
    const LANES: usize = 6;
    let scratch = std::env::temp_dir().join(format!("test-affected-replay.{}", std::process::id()));
    let outcomes = thread::scope(|scope| {
        let lanes = (0..LANES).map(|lane| {
            let (root, scratch) = (repo.root.clone(), scratch.join(lane.to_string()));
            let replay = move || -> Result<Vec<(usize, Outcome)>> {
                let mut replay = Replay::new(Repo::at(root), maps.to_owned(), times, &scratch)?;
                (replay.drift, replay.whole) = (drift, whole);
                let own = cases.iter().enumerate().skip(lane).step_by(LANES);
                own.map(|(number, case)| Ok((number, replay.run(case).map_err(|error| format!("{}: {error}", case.name))?)))
                    .collect()
            };
            thread::Builder::new().stack_size(crate::STACK).spawn_scoped(scope, replay)
        });
        let lanes: Vec<_> = lanes.collect();
        let mut outcomes = Vec::new();
        for lane in lanes {
            outcomes.extend(lane?.join().map_err(|_| "a replay panicked")??);
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(outcomes)
    });
    // Only this run's own folder.
    let _ = fs::remove_dir_all(&scratch);
    let mut outcomes = outcomes?;
    outcomes.sort_by_key(|(number, _)| *number);
    Ok(outcomes.into_iter().map(|(_, outcome)| outcome).collect())
}

fn print(outcome: &Outcome)
{
    let why = outcome.everything.as_ref().map_or_default(|why| format!(" [full: {why}]"));
    println!(
        "{:5.1}% skipped, {} missed, map {}: {}{why}",
        outcome.skipped * 100.0,
        outcome.missed.len(),
        outcome.map,
        outcome.name
    );
    if let Some((map, skipped)) = &outcome.checked {
        println!(
            "        failures looked up with map {map}, which skips {:.1}%",
            skipped * 100.0
        );
    }
    if outcome.unknown > 0 {
        println!("        {} failure(s) that no map knows", outcome.unknown);
    }
    outcome.missed.iter().for_each(|missed| println!("        MISSED {missed}"));
    let mut reasons = outcome.reasons.clone();
    reasons.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    reasons
        .iter()
        .take(4)
        .for_each(|(what, count)| println!("        {count:5} {what}"));
}

fn summary(outcomes: &[&Outcome]) -> String
{
    let count = |wanted: fn(&Outcome) -> bool| outcomes.iter().filter(|outcome| wanted(outcome)).count();
    let mean = |all: &[f64]| all.iter().sum::<f64>() * 100.0 / f64::from(u32::try_from(all.len().max(1)).unwrap_or(1));
    let skipped: Vec<f64> = outcomes.iter().map(|outcome| outcome.skipped).collect();
    let text = format!(
        "{} changes, {} with a missed failure, {:.1}% of test CPU skipped on average, {} ran everything",
        outcomes.len(),
        count(|outcome| !outcome.missed.is_empty()),
        mean(&skipped),
        count(|outcome| outcome.everything.is_some())
    );
    let checked: Vec<f64> = outcomes
        .iter()
        .filter_map(|outcome| Some(outcome.checked.as_ref()?.1))
        .collect();
    if !checked.is_empty() {
        let unknown: usize = outcomes.iter().map(|outcome| outcome.unknown).sum();
        return format!(
            "{text}; the failures of {} were looked up with later maps, which skip {:.1}%, and {unknown} failures are in \
             no map",
            checked.len(),
            mean(&checked)
        );
    }
    text
}
