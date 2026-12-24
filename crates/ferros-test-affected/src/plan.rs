//! Puts the parts of a choice together: covered code by the map, other paths by the table.

use std::collections::BTreeSet;

use crate::choose::{Choice, Chooser, Evidence};
use crate::filter::Filter;
use crate::git::{JUST_FILE, Snapshot};
use crate::map::{Test, TestSet};
use crate::recipes::{changes_test_runs, only_adds_programs};
use crate::sources::{Cache, is_code, package};
use crate::table::{Row, row};

/// What to run.
#[derive(Debug, Default)]
pub struct Plan
{
    /// Why both full suites run.
    pub everything: Option<String>,
    pub filters: BTreeSet<Filter>,
    /// Tests of the map.
    pub tests: TestSet,
    pub reasons: Vec<(String, usize)>,
    /// Whether a shell script changed that `just test-scripts` covers.
    pub scripts: bool,
}

impl Plan
{
    pub fn new(
        cache: &Cache,
        paths: &BTreeSet<String>,
        old: &Snapshot,
        new: &Snapshot,
        evidence: Result<&Evidence, &str>,
    ) -> Self
    {
        let mut plan = Self::default();
        let (mut code, mut fixtures) = (Vec::new(), Vec::new());
        for path in paths {
            if evidence.is_ok() && covered(path) {
                code.push(path.as_str());
                continue;
            }
            if let Some(filters) = by_parts(path, old, new) {
                plan.filters.extend(filters);
                continue;
            }
            match row(path) {
                Row::Everything if evidence.is_ok() && path.starts_with("crates/ferros-tests/fixtures/") => {
                    fixtures.push(path.as_str());
                }
                Row::Tests(filters) => plan.filters.extend(filters),
                Row::Scripts => plan.scripts = true,
                Row::Everything => {
                    let why = evidence.err().filter(|_| covered(path));
                    plan.everything = Some(why.map_or_else(|| path.clone(), |why| format!("{path}: {why}")));
                    return plan;
                }
            }
        }
        let Ok(evidence) = evidence else { return plan };
        if code.is_empty() && fixtures.is_empty() {
            return plan;
        }
        let chooser = Chooser::new(cache, evidence, old, new);
        if !fixtures.is_empty() {
            plan.filters.insert(whole_folder());
        }
        for path in fixtures {
            match chooser.fixture(path) {
                Ok(Some(found)) => {
                    if !found.is_empty() {
                        plan.reasons.push((path.to_owned(), found.len()));
                        plan.tests.extend(&found);
                    }
                }
                Ok(None) => plan.everything = Some(path.to_owned()),
                Err(why) => plan.everything = Some(format!("{path}: {why}")),
            }
        }
        if plan.everything.is_some() {
            return plan;
        }
        plan.add(chooser.choose(code));
        if plan.everything.is_none() {
            plan.add_drift(cache, evidence, old);
        }
        plan
    }

    fn add(&mut self, choice: Choice)
    {
        self.everything = choice.everything;
        self.tests.extend(&choice.tests);
        self.reasons.extend(choice.reasons);
        self.filters.extend(
            choice
                .named
                .into_iter()
                .map(|(package, name)| Filter::Function(package, name)),
        );
        for (package, path) in choice.files {
            self.add_file(&format!("crates/{package}/{path}"));
        }
    }

    /// Every test of a source file of tests.
    fn add_file(&mut self, path: &str)
    {
        match (row(path), package(path)) {
            (Row::Tests(filters), _) if path.starts_with("crates/ferros-tests/") => self.filters.extend(filters),
            (_, Some((package, _))) => {
                self.filters.insert(Filter::Package(package.to_owned()));
            }
            _ => self.everything = Some(path.to_owned()),
        }
    }

    /// Tests that changed between the map and the old version: the map says too little about them.
    fn add_drift(&mut self, cache: &Cache, evidence: &Evidence, old: &Snapshot)
    {
        let recorded = &evidence.newest.1;
        let paths: BTreeSet<&String> = old.keys().chain(recorded.keys()).collect();
        let differs = |path: &&&String| covered(path) && old.get(**path) != recorded.get(**path);
        let chooser = Chooser::new(cache, evidence, recorded, old);
        for path in paths.iter().filter(differs) {
            if path.contains("/tests/") || path.ends_with("/tests.rs") {
                let choice = chooser.choose([path.as_str()]);
                if choice.everything.is_some() {
                    self.add_file(path);
                } else {
                    self.add(choice);
                }
            } else {
                self.filters.extend(
                    chooser
                        .new_tests(path)
                        .into_iter()
                        .map(|(package, name)| Filter::Function(package, name)),
                );
            }
        }
    }

    pub fn selects(&self, test: &Test, number: Option<usize>) -> bool
    {
        self.everything.is_some()
            || number.is_some_and(|number| self.tests.contains(number))
            || self.filters.iter().any(|filter| filter.matches(test))
    }
}

/// The areas that check every fixture there is.
fn whole_folder() -> Filter
{
    Filter::Areas(vec!["fixtures".to_owned(), "symbols".to_owned()])
}

/// What a file selects when the part that changed matters to few tests, else `None`.
fn by_parts(path: &str, old: &Snapshot, new: &Snapshot) -> Option<Vec<Filter>>
{
    let (before, after) = (old.get(path)?, new.get(path)?);
    match path {
        // That area reads the debuggee toolchains from it.
        JUST_FILE if !changes_test_runs(before, after) => Some(vec![Filter::Areas(vec!["values_release".to_owned()])]),
        "crates/ferros-tests/fixtures/Cargo.toml" if only_adds_programs(before, after) => Some(vec![whole_folder()]),
        _ => None,
    }
}

/// A Rust source the map answers for.
fn covered(path: &str) -> bool
{
    is_code(path)
        && std::path::Path::new(path)
            .extension()
            .is_some_and(|extension| extension == "rs")
}
