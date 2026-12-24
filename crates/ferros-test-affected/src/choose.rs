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

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::compare::Comparison;
use crate::git::Snapshot;
use crate::map::{Map, TestSet};
use crate::names::{Names, Reached, defined_names, describe, first_fallible, is_ours, is_within, last_part, union};
use crate::reach::{Recording, key};
use crate::scopes::Scope;
use crate::sources::{Cache, Placed, Workspace, is_code, module_path, package};
use crate::std_names::{COMMON_METHODS, PRELUDE, TRAIT_METHODS};
use crate::syntax::{Binding, Item, Kind, Range, Shape, Source};

/// Derives whose impl can only do what the unchanged code already assumed.
const PLAIN_DERIVES: &[&str] = &[
    "Debug",
    "Clone",
    "Copy",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Hash",
    "Default",
    "Serialize",
];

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
        let found = self.names.quoted(name)?;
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

    // ---- Changed items ----

    fn changed(&self, before: &Placed, after: &Placed, choice: &mut Choice) -> Reached
    {
        let (old, new) = (self.names.old.source(&before.path)?, self.new.source(&after.path)?);
        // Whether something is `pub` changes only what compiles, but see `uncovered`.
        let code = |source: &Source, item: &Item| source.spaced(source.without_qualifiers(item.code));
        let same_code = code(&old, &before.item) == code(&new, &after.item);
        let same_attributes = before.item.attributes == after.item.attributes;
        let docs = |item: &Item| item.shape.as_ref().map_or_default(|shape| shape.docs.clone());
        let same_docs = docs(&before.item) == docs(&after.item);
        // Moved to another file, or into an `impl` for something else, the same words may mean
        // something else.
        let header = |item: &Item| item.owner.as_ref().map(|owner| owner.header.clone());
        let elsewhere = before.path != after.path || header(&before.item) != header(&after.item);
        let moved = elsewhere && before.item.kind == Kind::Fn;
        if same_code && same_attributes && same_docs && !moved {
            return self.uncovered(before, &old, after, &new);
        }
        if !same_attributes
            && [before, after]
                .iter()
                .any(|placed| placed.item.attributes.iter().any(|text| text.contains("cfg")))
        {
            return Err(format!("{}: a cfg attribute", describe(before)));
        }
        match before.item.kind {
            Kind::Fn => {
                choice.name_test(after);
                let mut found = self.changed_function(before, &old, after, &new, moved || same_code || !same_attributes)?;
                if before.item.is_const && !same_code {
                    found.extend(&self.names.named_in_constants(before)?);
                }
                Ok(found)
            }
            Kind::Type => self.changed_type(before, after),
            // Of a trait's impl: whoever has a value may see it, without a word for it. And who
            // has none may name the type, or read the alias through the trait.
            Kind::Alias if before.item.of_trait().is_some() => {
                let owner = before.item.owner_name().unwrap_or_default();
                let mut found = union([self.names.built(owner, &before.path), self.names.named(before)].into_iter())?;
                for of in self.names.old.types(owner, &before.path) {
                    found.extend(&self.names.type_named(&of)?);
                }
                Ok(found)
            }
            Kind::Const | Kind::Alias => {
                let ty = |source: &Source, item: &Item| {
                    let code = source.spaced(source.without_visibility(item.code));
                    code.split(" = ").next().map(str::to_owned)
                };
                let mut found = self.names.named(before)?;
                if before.item.kind == Kind::Alias || ty(&old, &before.item) != ty(&new, &after.item) {
                    found.extend(&self.names.inferring(before)?);
                }
                Ok(found)
            }
            Kind::MacroCall if choice.name_file(after) => Ok(TestSet::default()),
            Kind::Macro | Kind::MacroCall => self.names.expanded(before),
            Kind::Import | Kind::Impl if same_attributes => Ok(TestSet::default()),
            _ => Err(describe(before)),
        }
    }

    /// The tests that reach a call which a method takes over, or no longer does, because it can be
    /// seen from more places, or fewer: until then a trait's method of that name ran.
    fn uncovered(&self, before: &Placed, old: &Source, after: &Placed, new: &Source) -> Reached
    {
        // The module that everyone who sees the item is in; the shorter, the more places.
        let seen_from = |placed: &Placed, source: &Source| -> String {
            let item = &placed.item;
            let visibility = source.spaced(Range {
                start: item.code.start,
                end: source.without_visibility(item.code).start,
            });
            let module = module_path(&placed.path);
            match visibility.as_str() {
                "" => module.to_owned(),
                "pub" => String::new(),
                "pub ( crate )" => module.split('/').take(3).collect::<Vec<_>>().join("/"),
                _ => module.rsplit_once('/').map_or(module, |(outer, _)| outer).to_owned(),
            }
        };
        let item = &after.item;
        let is_inherent = item.owner_name().is_some() && item.of_trait().is_none() && !item.in_trait();
        let (was, is) = (seen_from(before, old), seen_from(after, new));
        // Through a glob import it can take a name that needs none.
        if item.owner.is_none() && was != is && PRELUDE.contains(&&*item.name) {
            return self.names.in_scope(&item.name, after);
        }
        if !is_inherent || was == is {
            return Ok(TestSet::default());
        }
        let of_trait = |place: &Placed| place.item.in_trait() || place.item.of_trait().is_some();
        if !COMMON_METHODS.contains(&&*item.name) && !self.names.old.find(Kind::Fn, &item.name).iter().any(of_trait) {
            return Ok(TestSet::default());
        }
        let (wider, narrower) = if was.len() < is.len() { (before, is) } else { (after, was) };
        self.names.shadowed(wider, Some(&narrower))
    }

    fn changed_function(&self, before: &Placed, old: &Source, after: &Placed, new: &Source, whole: bool) -> Reached
    {
        let start = || self.names.reached(&before.path, before.item.code.start);
        let (Some(was), Some(is)) = (old.body(&before.item), new.body(&after.item)) else {
            // A required trait method, or a default one that came or went: the impls' own
            // functions and the callers changed with it.
            return if old.body(&before.item).is_some() {
                start()
            } else {
                Ok(TestSet::default())
            };
        };
        let signature = |source: &Source, item: &Item, body: &Scope| {
            source.spaced(source.without_qualifiers(Range {
                start: item.code.start,
                end: body.range.start,
            }))
        };
        if signature(old, &before.item, &was) != signature(new, &after.item, &is) {
            return union([start(), self.names.inferring(before)].into_iter());
        }
        // The map has a statement with a `cfg` only from the builds that had it.
        if whole || cfgs(old, before.item.code) != cfgs(new, after.item.code) {
            return start();
        }
        let is_new_variant = |path: &[&str]| {
            let [around @ .., of, name] = path else { return false };
            // `io::ErrorKind` is not ours, nor is one that an import takes from elsewhere.
            let foreign = around.first().map_or_else(
                || new.uses.iter().any(|binding| binding.name == *of && !is_ours(&binding.path)),
                |root| !is_ours(root),
            );
            let of = if *of == "Self" {
                after.item.owner_name().unwrap_or_default()
            } else {
                of
            };
            let has_it = |place: &Placed| {
                let shape = place.item.shape.as_ref().filter(|shape| shape.is_enum);
                shape.is_some_and(|shape| shape.parts.iter().any(|(variant, _)| variant == name))
            };
            let types = self.new.find(Kind::Type, of);
            !foreign && !self.names.old.says(name) && types.iter().any(has_it)
        };
        let is_new = |of: &str, field: &str| self.new_fields.borrow().get(of).is_some_and(|fields| fields.contains(field));
        let idle = new.idle_parts(&after.item, &is_new);
        let mut comparison = Comparison {
            old,
            new,
            idle: &idle,
            is_new_variant: &is_new_variant,
            places: Vec::new(),
        };
        comparison.scopes(&was, &is);
        // A `parse()` before the first difference may now be of another type, and fail.
        let last = comparison.places.iter().max().copied();
        let own = self.names.building_words("Deserialize")?;
        let earlier = first_fallible(old, &before.item, &own).filter(|at| last.is_some_and(|last| *at < last));
        let places = comparison.places.iter().copied().chain(earlier);
        union(places.map(|at| self.names.reached(&before.path, at)))
    }

    fn changed_type(&self, before: &Placed, after: &Placed) -> Reached
    {
        let (Some(was), Some(is)) = (&before.item.shape, &after.item.shape) else {
            return Err(describe(before));
        };
        // Its size and layout, which can matter without a value.
        let measured = || {
            let repr = |item: &Item| -> Vec<String> {
                let all = item.attributes.iter();
                all.filter(|text| text.starts_with("# [ repr")).cloned().collect()
            };
            if was.layout() == is.layout() && repr(&before.item) == repr(&after.item) {
                Ok(TestSet::default())
            } else {
                self.names.measured(before)
            }
        };
        let retyped = was.layout() != is.layout();
        let built = || {
            let written = self.names.written(before, None, retyped);
            let mut found = union([written, self.names.unwritten(before), measured()].into_iter())?;
            // serde writes and reads values of another type with it.
            if before.item.attributes.iter().any(|text| text.contains("remote")) {
                found.extend(&self.names.type_named(before)?);
                found.extend(&self.names.in_strings(&before.item.name, &before.path)?.unwrap_or_default());
            }
            Ok(found)
        };
        // A variant without a number has the one above it plus one.
        let renumbers = |(name, _): &&(String, String)| was.parts.iter().any(|(part, _)| part == name);
        if was.docs != is.docs
            || was.numbers.iter().any(|number| !is.numbers.contains(number))
            || is
                .numbers
                .iter()
                .filter(renumbers)
                .any(|number| !was.numbers.contains(number))
        {
            return built();
        }
        let others = |item: &Item| -> Vec<String> {
            item.attributes
                .iter()
                .filter(|text| !text.starts_with("# [ derive"))
                .cloned()
                .collect()
        };
        let lost = was.derives.iter().any(|name| !is.derives.contains(name));
        let gained = is
            .derives
            .iter()
            .any(|name| !was.derives.contains(name) && !PLAIN_DERIVES.contains(&name.as_str()));
        if lost
            || gained
            || was.generics != is.generics
            || (was.is_enum, was.is_union) != (is.is_enum, is.is_union)
            || others(&before.item) != others(&after.item)
        {
            return built();
        }
        let without_default = |shape: &Shape| -> Vec<String> {
            shape
                .parts
                .iter()
                .map(|(_, text)| text.replace("# [ default ] ", ""))
                .collect()
        };
        if without_default(was) == without_default(is) {
            // At most which variant `Default` picks.
            return if was.parts == is.parts {
                Ok(TestSet::default())
            } else {
                self.names.unwritten(before)
            };
        }
        let mut kept = is.parts.iter();
        if was.parts.iter().all(|part| kept.any(|other| other == part)) {
            // Only new parts. Whoever writes out a value had to change too; a derive did not. A
            // new variant changes nothing for values of the others, except their numbers.
            let renumbered = is.fieldless && !is.parts.starts_with(&was.parts);
            return if renumbered {
                built()
            } else {
                union([self.names.unwritten(before), measured()].into_iter())
            };
        }
        let names = |shape: &Shape| -> Vec<String> { shape.parts.iter().map(|(name, _)| name.clone()).collect() };
        if was.is_enum && names(was) == names(is) {
            // Values of the other variants are what they were.
            let changed = was.parts.iter().zip(&is.parts).filter(|(before, after)| before != after);
            let changed = changed.map(|((name, _), _)| name.clone()).collect();
            let written = self.names.written(before, Some(&changed), retyped);
            return union([written, self.names.unwritten(before), measured()].into_iter());
        }
        built()
    }

    // ---- Removed and new items ----

    fn removed(&self, before: &Placed) -> Reached
    {
        let item = &before.item;
        match item.kind {
            Kind::Fn if self.names.old.source(&before.path)?.body(item).is_some() => {
                self.names.reached(&before.path, item.code.start)
            }
            // Its users changed too, or their words now mean something else.
            Kind::Trait => self.names.in_scope(&item.name, before),
            Kind::Macro => self.macro_calls(before),
            // Whoever read it through the trait now gets the trait's own, or another.
            Kind::Const | Kind::Alias if item.of_trait().is_some() => self.names.named(before),
            Kind::Const | Kind::Alias | Kind::Type if item.owner.is_none() => self.names.in_scope(&item.name, before),
            _ => Ok(TestSet::default()),
        }
    }

    fn added(&self, after: &Placed, choice: &mut Choice) -> Reached
    {
        choice.name_test(after);
        let item = &after.item;
        match item.kind {
            Kind::MacroCall if choice.name_file(after) => Ok(TestSet::default()),
            Kind::MacroCall => {
                let names = defined_names(&*self.new.source(&after.path)?, item.code, true);
                union(names.iter().map(|name| self.names.in_scope(name, after)))
            }
            Kind::Fn if item.owner.is_some() => self.added_method(after),
            Kind::Macro => self.macro_calls(after),
            Kind::Const if item.owner.is_some() => self.names.shadowed(after, None),
            Kind::Fn | Kind::Const | Kind::Alias | Kind::Type | Kind::Trait => self.names.in_scope(&item.name, after),
            Kind::Import | Kind::Impl | Kind::Other => Ok(TestSet::default()),
        }
    }

    /// The tests that reach a call of a macro with the name of a new or removed one.
    fn macro_calls(&self, of: &Placed) -> Reached
    {
        self.names.at_mentions(&of.item.name, &of.path, true, |_, _, _, _| true)
    }

    fn added_method(&self, after: &Placed) -> Reached
    {
        let item = &after.item;
        let old = &self.names.old;
        let owner = item.owner_name().unwrap_or_default();
        if item.in_trait() {
            let is_new = old.find(Kind::Trait, owner).is_empty();
            return if is_new {
                Ok(TestSet::default())
            } else {
                self.names.shadowed(after, None)
            };
        }
        // No old code has a value of a new type.
        let existed = |workspace: &Workspace<'_>| {
            !workspace.types(owner, &after.path).is_empty() || !workspace.find(Kind::Alias, owner).is_empty()
        };
        if !existed(old) && existed(&self.new) {
            return Ok(TestSet::default());
        }
        let Some(of_trait) = item.of_trait() else {
            return self.names.shadowed(after, None);
        };
        let header = item.owner.as_ref().map(|owner| owner.header.as_str());
        let same_impl =
            |other: &Item| other.kind == Kind::Impl && other.owner.as_ref().map(|owner| owner.header.as_str()) == header;
        let was_impl = old.source(&after.path).is_ok_and(|source| source.items.iter().any(same_impl));
        if was_impl && !old.find(Kind::Trait, of_trait).is_empty() {
            // The trait's own method ran before, unless the trait gained it only now.
            let defaults = old.find(Kind::Fn, &item.name);
            let defaults = defaults
                .iter()
                .filter(|place| place.item.in_trait() && place.item.owner_name() == Some(of_trait));
            return union(defaults.map(|place| self.names.reached(&place.path, place.item.code.start)));
        }
        if was_impl || matches!(of_trait, "Drop" | "Deref" | "DerefMut") {
            return self.names.built(owner, &after.path);
        }
        self.names.shadowed(after, None)
    }

    // ---- Imports ----

    fn imports(&self, path: &str, before: &Source, after: &Source, choice: &mut Choice) -> Result<(), String>
    {
        let was: BTreeSet<&Binding> = before.bindings.iter().collect();
        let is: BTreeSet<&Binding> = after.bindings.iter().collect();
        for binding in was.symmetric_difference(&is) {
            // A module that is new, or gone, has no unchanged code.
            let kept = |source: &Source| {
                source
                    .items
                    .iter()
                    .any(|item| item.modules == binding.modules && item.kind != Kind::Import)
            };
            if kept(before) && kept(after) {
                let found = self.import(path, before, after, binding)?;
                choice.add(|| format!("{path}: the import {}", binding.path), &found);
            }
        }
        Ok(())
    }

    /// A source and those of its child modules that take all of a parent's names, which gives them
    /// its private imports too.
    fn inheriting(&self, path: &str) -> Result<Vec<String>, String>
    {
        let old = &self.names.old;
        let mut found = vec![path.to_owned()];
        let is_below = |file: &&String| is_code(file) && *file != path && is_within(file, module_path(path));
        for file in old.files.keys().filter(is_below) {
            let takes_all = |binding: &Binding| binding.name == "*" && is_ours(&binding.path);
            if old.source(file)?.uses.iter().any(takes_all) {
                found.push(file.clone());
            }
        }
        Ok(found)
    }

    /// The tests that a new, removed or changed import can matter to.
    fn import(&self, path: &str, before: &Source, after: &Source, binding: &Binding) -> Reached
    {
        let old = &self.names.old;
        let inheriting = self.inheriting(path)?;
        let whole_file = || {
            let mut found = TestSet::default();
            for file in &inheriting {
                let source = old.source(file)?;
                let functions = source.items.iter().filter(|item| item.kind == Kind::Fn);
                for item in functions.filter(|item| source.body(item).is_some()) {
                    found.extend(&self.names.reached(file, item.code.start)?);
                }
            }
            Ok(found)
        };
        let name = last_part(&binding.path);
        if name == "*" {
            return whole_file();
        }
        // Only its visibility changed.
        let same = |source: &Source| {
            let is_same = |other: &Binding| {
                (&other.name, &other.path, &other.modules) == (&binding.name, &binding.path, &binding.modules)
            };
            source.bindings.iter().any(is_same)
        };
        if same(before) && same(after) {
            return Ok(TestSet::default());
        }
        // A trait brings its methods: calls of that name may now go to it, or away from it, if
        // the same type has another method of the name.
        let traits = old.find(Kind::Trait, name);
        let mut methods: BTreeSet<String> = BTreeSet::new();
        for of_trait in &traits {
            let source = old.source(&of_trait.path)?;
            let own = source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Fn && item.in_trait() && item.owner_name() == Some(name));
            methods.extend(own.map(|item| item.name.clone()));
        }
        let known = TRAIT_METHODS.iter().find(|(known, _)| binding.path.ends_with(known));
        methods.extend(known.iter().flat_map(|(_, names)| names.iter().map(ToString::to_string)));
        let mut found = TestSet::default();
        for method in methods.iter().filter(|method| self.competes(name, method)) {
            for file in &inheriting {
                let source = old.source(file)?;
                for index in source.mentions(method).filter(|index| source.neighbor(*index, -1) == ".") {
                    found.extend(&self.mention(file, &source, index)?);
                }
            }
        }
        if self.is_one_item(name) && Self::follows(before, after, binding) {
            return Ok(found);
        }
        let used = |source: &Source| {
            let mut places = said(source, &binding.name).filter_map(|index| source.tokens.get(index));
            places.any(|token| {
                source
                    .item_at(token.range.start)
                    .is_some_and(|item| item.kind != Kind::Import)
            })
        };
        let is_foreign = !is_ours(&binding.path)
            && [Kind::Type, Kind::Alias, Kind::Const, Kind::Fn, Kind::Macro]
                .iter()
                .all(|kind| old.find(*kind, name).is_empty());
        if methods.is_empty() && !used(before) && !used(after) && name.starts_with(char::is_uppercase) && is_foreign {
            // An import nobody names is a trait's, for its methods, and this one is not known.
            return whole_file();
        }
        let module = module_path(path).rsplit('/').next().unwrap_or_default();
        let files = old.files.keys().filter(|file| {
            is_code(file)
                && (*file == path || is_within(file, module_path(path)) || (binding.public && old.can_see(file, path)))
        });
        for file in files {
            let source = old.source(file)?;
            // After a dot it is a field or method, and in this file a longer path says itself
            // what it means, unless it goes through this module.
            let can_mean = |index: &usize| {
                let before = source.neighbor(*index, -1);
                let qualified = before == ":" && source.neighbor(*index, -2) == ":";
                let through = source.neighbor(*index, -3);
                before != "."
                    && (file != path || !qualified || matches!(through, "super" | "self" | "crate") || through == module)
            };
            // A child module may import it under another name.
            let renamed = source
                .uses
                .iter()
                .filter(|import| *file != path && last_part(&import.path) == binding.name);
            let names: BTreeSet<&String> = renamed.map(|import| &import.name).chain([&binding.name]).collect();
            for name in names.iter().filter(|name| **name != "_") {
                for index in said(&source, name).filter(can_mean) {
                    found.extend(&self.mention(file, &source, index)?);
                }
            }
        }
        Ok(found)
    }

    /// Whether an import that only one version has, of the one item `name`, leaves what unchanged
    /// code means as it was: the other version gets that item from an import too, defines it in
    /// this file, or cannot have meant another one by the name.
    fn follows(before: &Source, after: &Source, binding: &Binding) -> bool
    {
        let name = last_part(&binding.path);
        let other = if before.bindings.contains(binding) { after } else { before };
        let here = || other.bindings.iter().filter(|import| import.modules == binding.modules);
        if !is_ours(&binding.path) {
            return false;
        }
        let mut others = here().filter(|import| import.name == binding.name).peekable();
        if others.peek().is_some() {
            return others.all(|import| is_ours(&import.path) && last_part(&import.path) == name);
        }
        let own = |item: &Item| item.name == name && item.owner.is_none() && item.modules == binding.modules;
        let foreign_glob = here().any(|import| import.name == "*" && !is_ours(&import.path));
        // A macro may come from around the file, as `debug!` does from a `#[macro_use]`.
        let elsewhere = foreign_glob || PRELUDE.contains(&name) || other.macro_calls(name).next().is_some();
        binding.name == name && (!elsewhere || other.items.iter().any(own))
    }

    /// Whether a type that implements a trait has another method of the name of one of its own.
    fn competes(&self, of_trait: &str, method: &str) -> bool
    {
        let old = &self.names.old;
        let methods = old.find(Kind::Fn, method);
        let words = BTreeSet::from([of_trait.to_owned()]);
        old.saying(&words).into_iter().any(|(path, text)| {
            let Ok(source) = old.cache.parse(path, text) else {
                return true;
            };
            let mut owners = source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Impl && item.of_trait() == Some(of_trait));
            owners.any(|header| {
                let owner = header.owner_name().unwrap_or_default();
                let is_other =
                    |placed: &Placed| placed.item.owner_name() == Some(owner) && placed.item.of_trait() != Some(of_trait);
                old.types(owner, path).is_empty() || methods.iter().any(is_other)
            })
        })
    }

    fn mention(&self, path: &str, source: &Source, index: usize) -> Reached
    {
        source.tokens.get(index).map_or_else(
            || Ok(TestSet::default()),
            |token| self.names.place(path, source, token.range.start),
        )
    }

    /// Whether a name stands for one and the same item of the workspace in both versions.
    fn is_one_item(&self, name: &str) -> bool
    {
        let kinds = [Kind::Type, Kind::Alias, Kind::Const, Kind::Fn, Kind::Macro, Kind::Trait];
        let count = |workspace: &Workspace<'_>| -> usize {
            let found = kinds.iter().flat_map(|kind| workspace.find(*kind, name));
            found
                .filter(|place| place.item.owner.is_none() || place.item.kind == Kind::Trait)
                .count()
        };
        count(&self.names.old) == 1 && count(&self.new) == 1
    }
}

/// The `cfg` attributes inside a function, in order.
fn cfgs(source: &Source, range: Range) -> Vec<String>
{
    let words = source.spaced(range);
    words
        .match_indices("# [ cfg")
        .filter_map(|(at, _)| words.get(at..)?.split(" ]").next().map(str::to_owned))
        .collect()
}

/// Every place that says a name, also as a macro's.
fn said<'a>(source: &'a Source, name: &'a str) -> impl Iterator<Item = usize> + 'a
{
    source.mentions(name).chain(source.macro_calls(name))
}

/// The `cfg` attributes of the modules around an item, inline ones and those of other files.
fn gates(workspace: &Workspace<'_>, placed: &Placed) -> Result<Vec<String>, String>
{
    let module = key(&placed.path, &placed.item).0;
    let mut found = Vec::new();
    let names: Vec<&str> = module.split('/').collect();
    // From below `crates/<package>/src`.
    for depth in 3..names.len() {
        let parent = &*names.iter().take(depth).copied().collect::<Vec<_>>().join("/");
        let name = names.get(depth).copied().unwrap_or_default();
        // The file that declares `name` is the parent module's, or one of those around it.
        for file in std::iter::successors(Some(parent), |inner| inner.rsplit_once('/').map(|(outer, _)| outer)) {
            for path in ["", "/mod", "/lib", "/main"].map(|end| format!("{file}{end}.rs")) {
                if !workspace.files.contains_key(&path) {
                    continue;
                }
                let source = workspace.source(&path)?;
                let declares = |item: &&Item| item.kind == Kind::Import && item.name == name && key(&path, item).0 == parent;
                let attributes = source.items.iter().filter(declares).flat_map(|item| &item.attributes);
                found.extend(attributes.filter(|text| text.contains("cfg")).cloned());
            }
        }
    }
    Ok(found)
}

/// The fields that structs gained and that no derive looks at: only code that says a field's
/// name can tell it is there.
fn new_fields(pairs: &Pairs) -> BTreeMap<String, BTreeSet<String>>
{
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut looked_at = BTreeSet::new();
    for (before, after) in pairs {
        let (Some(was), Some(is)) = (&before.item.shape, &after.item.shape) else {
            continue;
        };
        let blind = is
            .derives
            .iter()
            .all(|name| matches!(name.as_str(), "Clone" | "Copy" | "Default"));
        if was.is_enum || is.is_enum || !blind {
            looked_at.insert(&after.item.name);
            continue;
        }
        let is_new = |name: &String| was.parts.iter().all(|(other, _)| other != name);
        let new = is.parts.iter().map(|(name, _)| name.clone()).filter(is_new);
        found.entry(after.item.name.clone()).or_default().extend(new);
    }
    // Two types of one name: the literals do not say which.
    found.retain(|name, _| !looked_at.contains(name));
    found
}

type Pairs = Vec<(Placed, Placed)>;

/// Matches the items of two versions: in the same module, then, for what is left, wherever one
/// of the same name and owner is. Returns the pairs, the removed and the new ones.
fn pair(old: Vec<Placed>, new: Vec<Placed>) -> (Pairs, Vec<Placed>, Vec<Placed>)
{
    type Loose = (Kind, String, Option<String>, Option<String>, bool);
    let loose = |placed: &Placed| -> Loose {
        let item = &placed.item;
        let owner = item.owner_name().map(str::to_owned);
        (
            item.kind,
            item.name.clone(),
            owner,
            item.of_trait().map(str::to_owned),
            item.in_trait(),
        )
    };
    let mut pairs = Vec::new();
    let (old, new) = pair_by(old, new, |placed| key(&placed.path, &placed.item), &mut pairs);
    let (old, new) = pair_by(old, new, loose, &mut pairs);
    (pairs, old, new)
}

fn pair_by<K: Ord>(
    old: Vec<Placed>,
    new: Vec<Placed>,
    key: impl Fn(&Placed) -> K,
    pairs: &mut Pairs,
) -> (Vec<Placed>, Vec<Placed>)
{
    let mut waiting: BTreeMap<K, VecDeque<Placed>> = BTreeMap::new();
    for placed in old {
        waiting.entry(key(&placed)).or_default().push_back(placed);
    }
    let mut added = Vec::new();
    for placed in new {
        match waiting.get_mut(&key(&placed)).and_then(VecDeque::pop_front) {
            Some(before) => pairs.push((before, placed)),
            None => added.push(placed),
        }
    }
    (waiting.into_values().flatten().collect(), added)
}

#[cfg(test)]
mod tests;
