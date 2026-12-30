//! Which tests can a change to the Rust sources affect?
//!
//! The map says which tests entered each region of the code. This module says which regions a
//! change can matter to:
//!
//! - **A changed function**: where its two versions first differ ([`crate::compare`]). A removed
//!   one: its start.
//! - **A changed type**: every place that builds a value of it, since nothing about a type shows
//!   without a value. That covers its fields, attributes, derives, `Drop` and `Deref`.
//! - **A changed constant, alias or macro**: every place that names it, through other constants
//!   and types ([`crate::names`]).
//! - **A new name** can only matter to unchanged code that already says that name and meant
//!   something else: a method another one now shadows, an overridden default method, an import.
//!
//! Functions the map does not know are followed to their callers by name. What none of this can
//! answer is an error, and the caller runs every test.
//!
//! This file pairs the items of both versions and collects the answers. The rules are in
//! `changed` (functions, types, constants, macros), `arrivals` (new and removed items) and
//! `imports`; `pairs` says which old item is which new one. `tests` has a file per rule.

mod arrivals;
mod changed;
mod imports;
mod pairs;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use self::pairs::{gates, new_fields, pair};
use crate::git::Snapshot;
use crate::map::{Map, TestSet};
use crate::names::{Names, describe};
use crate::reach::{Recording, key};
use crate::sources::{Cache, Placed, Workspace, package};
use crate::syntax::{Item, Kind};

/// Fixture folders that build a program under another name too, which tests then say:
/// `crates/ferros-tests/build.rs` builds each.
const ALSO_BUILT: &[(&str, &str)] = &[("old_tokio", "old_tokio_1_22")];

/// Maps, each with the sources it was recorded from. All number the tests as the newest does.
#[derive(Debug, Default)]
pub struct Evidence
{
    pub newest: (Map, Snapshot),
    pub earlier: Vec<(Map, Snapshot)>,
}

/// The tests a change can affect.
#[derive(Clone, Debug, Default)]
pub struct Choice
{
    /// Why every test must run.
    pub everything: Option<String>,
    pub tests: TestSet,
    /// New or edited test functions, which the map may not have: package and function name.
    pub named: BTreeSet<(String, String)>,
    /// Every test of these source files: package and path from the package's folder.
    pub files: BTreeSet<(String, String)>,
    /// What chose how many tests.
    pub reasons: Vec<(String, usize)>,
}

impl Choice
{
    fn add(&mut self, what: impl FnOnce() -> String, found: &TestSet)
    {
        if !found.is_empty() {
            self.reasons.push((what(), found.len()));
            self.tests.extend(found);
        }
    }

    /// A changed or new test function: the map may not have it.
    fn name_test(&mut self, placed: &Placed)
    {
        if placed.item.is_test()
            && let Some((package, _)) = package(&placed.path)
        {
            self.named.insert((package.to_owned(), placed.item.name.clone()));
        }
    }

    /// A macro call among tests may define tests: all of its file's run. False elsewhere.
    fn name_file(&mut self, placed: &Placed) -> bool
    {
        let in_module = placed.item.modules.iter().any(|name| name == "tests");
        let tests = placed.path.contains("/tests/") || placed.path.ends_with("tests.rs") || in_module;
        if tests && let Some((package, path)) = package(&placed.path) {
            self.files.insert((package.to_owned(), path.to_owned()));
        }
        tests
    }
}

#[derive(Debug)]
pub struct Chooser<'a>
{
    names: Names<'a>,
    new: Workspace<'a>,
    /// By struct, the fields it gained, where only code that says their name can see them.
    new_fields: RefCell<BTreeMap<String, BTreeSet<String>>>,
}

impl<'a> Chooser<'a>
{
    /// Compares `old` with `new` by recordings, the one closest to `old` first.
    pub fn new(cache: &'a Cache, evidence: &'a Evidence, old: &'a Snapshot, new: &'a Snapshot) -> Self
    {
        let recording = |(map, sources): &'a (Map, Snapshot)| Recording { map, sources };
        let earlier = evidence.earlier.iter().map(recording).collect();
        Self {
            names: Names::new(Workspace::new(cache, old), recording(&evidence.newest), earlier),
            new: Workspace::new(cache, new),
            new_fields: RefCell::default(),
        }
    }

    /// The tests that the changes to `paths` can affect.
    pub fn choose<'p>(&self, paths: impl IntoIterator<Item = &'p str>) -> Choice
    {
        let mut choice = Choice::default();
        if let Err(reason) = self.collect(paths, &mut choice) {
            choice.everything = Some(reason);
        }
        choice
    }

    /// The tests that run the fixture a changed file is part of, or `None` when that is not known.
    pub fn fixture(&self, path: &str) -> Result<Option<TestSet>, String>
    {
        let Some(rest) = path.strip_prefix("crates/ferros-tests/fixtures/") else {
            return Ok(None);
        };
        let name = match rest.split_once('/') {
            // A program of several files: its folder has a `main.rs` or is a library.
            Some((folder, _)) => folder,
            None => rest.strip_suffix(".rs").unwrap_or_default(),
        };
        if matches!(name, "" | "src" | "asm" | "c" | "build") {
            return Ok(None);
        }
        let mut found = self.names.quoted(name)?;
        for (_, also) in ALSO_BUILT.iter().filter(|(folder, _)| *folder == name) {
            if let Some(tests) = self.names.quoted(also)? {
                found.get_or_insert_default().extend(&tests);
            }
        }
        // Nothing can run a fixture that was not there.
        let is_new = !self
            .names
            .old
            .files
            .keys()
            .any(|other| other == path || other.starts_with(&format!("crates/ferros-tests/fixtures/{name}")));
        Ok(found.or_else(|| is_new.then(TestSet::default)))
    }

    /// The test functions of one source that are new or changed, as [`Choice::named`].
    pub fn new_tests(&self, path: &str) -> BTreeSet<(String, String)>
    {
        let mut choice = Choice::default();
        let tests = |workspace: &Workspace<'_>| -> Vec<(String, Item)> {
            let Ok(source) = workspace.source(path) else {
                return Vec::new();
            };
            source
                .items
                .iter()
                .filter(|item| item.is_test())
                .map(|item| (source.spaced(item.code), item.clone()))
                .collect()
        };
        let before: BTreeSet<String> = tests(&self.names.old).into_iter().map(|(code, _)| code).collect();
        for (code, item) in tests(&self.new) {
            if !before.contains(&code) {
                choice.name_test(&Placed {
                    path: path.to_owned(),
                    item,
                });
            }
        }
        choice.named
    }

    fn collect<'p>(&self, paths: impl IntoIterator<Item = &'p str>, choice: &mut Choice) -> Result<(), String>
    {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for path in paths {
            let version =
                |workspace: &Workspace<'_>| workspace.files.contains_key(path).then(|| workspace.source(path)).transpose();
            let (before, after) = (version(&self.names.old)?, version(&self.new)?);
            if let (Some(before), Some(after)) = (&before, &after) {
                if before.attributes != after.attributes {
                    return Err(format!("{path}: an attribute of the whole file"));
                }
                self.imports(path, before, after, choice)?;
            }
            let place = |item: &Item| Placed {
                path: path.to_owned(),
                item: item.clone(),
            };
            old.extend(before.iter().flat_map(|source| source.items.iter().map(place)));
            new.extend(after.iter().flat_map(|source| source.items.iter().map(place)));
        }
        let (pairs, removed, added) = pair(old, new);
        for (before, after) in &pairs {
            // In a module with another `cfg` the same code may no longer be compiled.
            if before.item.kind != Kind::Import
                && key(&before.path, &before.item).0 != key(&after.path, &after.item).0
                && gates(&self.names.old, before)? != gates(&self.new, after)?
            {
                return Err(format!("{}: moved to a module with another cfg", describe(before)));
            }
            // The same for the `impl` around it, when it is not that one's `cfg` that changed.
            let around = |workspace: &Workspace<'_>, placed: &Placed| {
                let source = workspace.source(&placed.path)?;
                let is_header = |item: &&Item| item.kind == Kind::Impl && item.range.start < placed.item.range.start;
                let header = source.items.iter().rfind(is_header);
                let attributes = header.map_or_default(|item| item.attributes.clone());
                Ok::<_, String>(attributes.into_iter().filter(|text| text.contains("cfg")).collect::<Vec<_>>())
            };
            let is_inside = before.item.owner.is_some() && !matches!(before.item.kind, Kind::Impl | Kind::Trait);
            if is_inside && around(&self.names.old, before)? != around(&self.new, after)? {
                return Err(format!("{}: moved to an impl with another cfg", describe(before)));
            }
        }
        *self.new_fields.borrow_mut() = new_fields(&pairs);
        for (before, after) in &pairs {
            let found = self.changed(before, after, choice)?;
            choice.add(|| describe(before), &found);
        }
        for before in &removed {
            let found = self.removed(before)?;
            choice.add(|| format!("{} (removed)", describe(before)), &found);
        }
        for after in &added {
            let found = self.added(after, choice)?;
            choice.add(|| format!("{} (new)", describe(after)), &found);
        }
        Ok(())
    }
}
