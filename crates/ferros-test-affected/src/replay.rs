//! Would the choice have caught it? Replays changes that are known to make tests fail.
//!
//! A case is one JSON object per line:
//!
//! - `{"name", "kind", "base", "diff", "failed"}`: a change to commit `base` and the tests a
//!   full run of both suites failed with it
//! - `{"name", "commit", "failed"}`: a merged pull request and the tests it added that fail
//!   without it; only its changes to `crates/*/src` are replayed, since its own tests would
//!   select themselves

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;

use serde::Deserialize;

use crate::Result;
use crate::choose::Cache;
use crate::git::{Repo, Snapshot, Version};
use crate::map::{Map, Test};
use crate::plan::{Evidence, Plan};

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
}

#[derive(Debug)]
pub struct Replay
{
    pub repo: Repo,
    /// Folder of maps, each named after its commit.
    pub maps: PathBuf,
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

    /// The newest map recorded at an ancestor of `base`, else the oldest one there is.
    fn evidence(&mut self, base: &str) -> Result<(String, Rc<Evidence>)>
    {
        let mut best: Option<(bool, u32, String)> = None;
        for entry in fs::read_dir(&self.maps)? {
            let path = entry?.path();
            let Some(commit) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".map"))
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
            let candidate = (!older, distance, commit.to_owned());
            if best.as_ref().is_none_or(|best| candidate < *best) {
                best = Some(candidate);
            }
        }
        let (newer, distance, commit) = best.ok_or("no map")?;
        let label = format!("{}{distance}", if newer { "+" } else { "-" });
        if let Some(known) = self.evidence.get(&commit) {
            return Ok((label, Rc::clone(known)));
        }
        let map = Map::read(&self.maps.join(format!("{commit}.map")))?;
        let evidence = Rc::new(Evidence {
            map,
            recorded: self.snapshot(&commit)?,
        });
        self.evidence.insert(commit, Rc::clone(&evidence));
        Ok((label, evidence))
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
        if case.commit.is_some() {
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
        let (map, evidence) = self.evidence(&base)?;
        let plan = Plan::new(&self.cache, &paths, &old, &new, Ok(&evidence));
        let (mut all, mut run) = (0.0, 0.0);
        let mut missed = BTreeSet::new();
        let mean = self.cpu.values().sum::<f64>() / f64::from(u32::try_from(self.cpu.len())?);
        for (number, test) in evidence
            .map
            .tests
            .iter()
            .enumerate()
            .filter(|(_, test)| test.package() != "ferros-lints")
        {
            let cpu = self.cpu.get(test).copied().unwrap_or(mean);
            all += cpu;
            if plan.selects(test, Some(number)) {
                run += cpu;
            } else if case
                .failed
                .iter()
                .any(|failed| failed.split_once(' ') == Some((&test.binary, &test.name)))
            {
                missed.insert(format!("{} {}", test.binary, test.name));
            }
        }
        Ok(Outcome {
            name: case.name.clone(),
            kind: case
                .kind
                .clone()
                .unwrap_or_else(|| if case.commit.is_some() { "pull requests" } else { "mutations" }.to_owned()),
            missed: missed.into_iter().collect(),
            skipped: 1.0 - run / all,
            everything: plan.everything,
            reasons: plan.reasons,
            map,
        })
    }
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

impl Replay
{
    /// The choice of the rules moved from `scripts/test-affected-engine.sh`, for comparison
    /// with that script: the areas, or why everything runs.
    pub fn moved_rules(
        &mut self,
        case: &Case,
        areas: &crate::lines::AreaMap,
        scratch: &Path,
    ) -> Result<std::result::Result<BTreeSet<String>, String>>
    {
        let (base, end) = self.versions(case)?;
        let mut paths = self.repo.paths(&["diff", "-z", "--name-only", "--no-renames", &base, &end])?;
        if case.commit.is_some() {
            paths.retain(|path| {
                path.starts_with("crates/")
                    && path.split('/').nth(2) == Some("src")
                    && !path.starts_with("crates/ferros-tests/")
            });
        }
        let old = self.snapshot(&base)?;
        let new = self.repo.snapshot_like(&end, &old, &paths)?;
        let engine = ["core", "macos", "controller", "sdk", "utils"];
        let is_engine = |path: &str| {
            engine
                .iter()
                .any(|name| path.starts_with(&format!("crates/ferros-{name}/src/")))
        };
        if let Some(path) = paths
            .iter()
            .find(|path| !is_engine(path) && crate::table::row(path) == crate::table::Row::Everything)
        {
            return Ok(Err(path.clone()));
        }
        let paths: Vec<&str> = paths.iter().map(String::as_str).filter(|path| is_engine(path)).collect();
        let mut changed = HashMap::new();
        for path in &paths {
            let text = |snapshot: &Snapshot| snapshot.get(*path).cloned().unwrap_or_else(|| Rc::from(""));
            changed.insert(
                (*path).to_owned(),
                crate::lines::changed_lines(&self.repo, &text(&old), &text(&new), scratch)?,
            );
        }
        Ok(crate::lines::choose(areas, &old, &new, &paths, &|path| {
            changed.get(path).cloned().unwrap_or_default()
        }))
    }
}
