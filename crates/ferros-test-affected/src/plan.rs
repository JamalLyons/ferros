//! Puts the parts of a choice together: covered code by the map, other paths by the table.

use std::collections::BTreeSet;

use crate::choose::{Cache, Choice, Chooser, is_code, package};
use crate::filter::Filter;
use crate::git::Snapshot;
use crate::map::{Map, Test, TestSet};
use crate::table::{Row, row};

/// A map and the sources it was recorded from.
#[derive(Debug)]
pub struct Evidence
{
    pub map: Map,
    pub recorded: Snapshot,
}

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
        let mut code = Vec::new();
        for path in paths {
            if evidence.is_ok() && covered(path) {
                code.push(path.as_str());
                continue;
            }
            match row(path) {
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
        if code.is_empty() {
            return plan;
        }
        plan.add(Chooser::new(cache, &evidence.map, &evidence.recorded, old, new).choose(code));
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
        let paths: BTreeSet<&String> = old.keys().chain(evidence.recorded.keys()).collect();
        let differs = |path: &&&String| covered(path) && old.get(**path) != evidence.recorded.get(**path);
        let chooser = Chooser::new(cache, &evidence.map, &evidence.recorded, &evidence.recorded, old);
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

/// A Rust source the map answers for.
fn covered(path: &str) -> bool
{
    is_code(path)
        && std::path::Path::new(path)
            .extension()
            .is_some_and(|extension| extension == "rs")
}
