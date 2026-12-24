//! Which tests can a change to the Rust sources affect?
//!
//! The map says which tests entered each region of the code. This module says which regions a
//! change can matter to:
//!
//! - **A changed function**: where its two versions first differ ([`crate::compare`]). A removed
//!   one: its start.
//! - **A changed type**: every place that builds a value of it, since nothing about a type shows
//!   without a value. That covers its fields, attributes, derives, `Drop` and `Deref`. A type
//!   that can also appear without being written out (`Default`, `Deserialize`, `repr`) counts
//!   wherever it or a type that holds it is named.
//! - **A changed constant, alias or macro**: every place that names it, through other constants
//!   and types.
//! - **A new name** can only matter to unchanged code that already says that name and meant
//!   something else: a method another one now shadows, an overridden default method, an import.
//!
//! Functions the map does not know are followed to their callers by name. What none of this can
//! answer is an error, and the caller runs every test.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use crate::compare::Comparison;
use crate::git::Snapshot;
use crate::map::{Map, TestSet};
use crate::syntax::{Binding, Item, Kind, Nested, Range, Scope, Shape, Source, Step};

/// Tests, or why every test must run.
type Reached = std::result::Result<TestSet, String>;

/// Derives that only look at values that exist.
const OBSERVING_DERIVES: &[&str] = &[
    "Debug",
    "Clone",
    "Copy",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Hash",
    "Serialize",
    "Error",
];

/// Functions outside the workspace that build a value of whatever type is asked for.
const BUILDING_WORDS: &[&str] = &[
    "Default",
    "default",
    "unwrap_or_default",
    "or_default",
    "take",
    "resize",
    "from_str",
    "from_value",
    "from_slice",
    "from_reader",
    "from_value",
    "deserialize",
    "Deserialize",
    "parse",
    "try_parse",
    "parse_from",
    "try_parse_from",
    "from_arg_matches",
    "zeroed",
    "transmute",
    "assume_init",
    "uninit",
    "read_unaligned",
    "read_volatile",
    "read",
    "cast",
];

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
];

/// Traits every file sees without an import, among those with methods.
const PRELUDE_TRAITS: &[&str] = &[
    "Iterator",
    "IntoIterator",
    "Extend",
    "DoubleEndedIterator",
    "ExactSizeIterator",
    "FromIterator",
    "Into",
    "From",
    "TryFrom",
    "TryInto",
    "AsRef",
    "AsMut",
    "Clone",
    "Default",
    "Drop",
    "Eq",
    "Ord",
    "PartialEq",
    "PartialOrd",
    "ToOwned",
    "ToString",
    "Fn",
    "FnMut",
    "FnOnce",
    "Future",
    "IntoFuture",
];

/// The methods of the traits that are usually imported only for them.
const TRAIT_METHODS: &[(&str, &[&str])] = &[
    ("fmt::Write", &["write_str", "write_char", "write_fmt"]),
    (
        "io::Write",
        &["write", "flush", "write_all", "write_fmt", "write_vectored", "by_ref"],
    ),
    (
        "io::Read",
        &[
            "read",
            "read_exact",
            "read_to_end",
            "read_to_string",
            "read_vectored",
            "bytes",
            "chain",
            "take",
            "by_ref",
        ],
    ),
    (
        "io::BufRead",
        &[
            "fill_buf",
            "consume",
            "read_until",
            "read_line",
            "lines",
            "split",
            "skip_until",
        ],
    ),
    ("io::Seek", &["seek", "rewind", "stream_position", "seek_relative"]),
    ("io::IsTerminal", &["is_terminal"]),
    ("str::FromStr", &["from_str"]),
    ("error::Error", &["source", "description", "cause"]),
    ("hash::Hash", &["hash", "hash_slice"]),
    (
        "hash::Hasher",
        &["finish", "write", "write_u8", "write_u32", "write_u64", "write_usize"],
    ),
    ("hash::BuildHasher", &["build_hasher", "hash_one"]),
    ("borrow::Borrow", &["borrow"]),
    ("fd::AsRawFd", &["as_raw_fd"]),
    ("fd::FromRawFd", &["from_raw_fd"]),
    ("fd::IntoRawFd", &["into_raw_fd"]),
    ("fd::AsFd", &["as_fd"]),
    ("ffi::OsStrExt", &["as_bytes", "from_bytes"]),
    ("ffi::OsStringExt", &["into_vec", "from_vec"]),
    (
        "process::CommandExt",
        &["exec", "pre_exec", "process_group", "uid", "gid", "arg0", "groups"],
    ),
    (
        "process::ExitStatusExt",
        &["signal", "core_dumped", "from_raw", "stopped_signal", "continued", "into_raw"],
    ),
    ("fs::PermissionsExt", &["mode", "set_mode", "from_mode"]),
    ("fs::OpenOptionsExt", &["mode", "custom_flags"]),
];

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

/// One version's view of an item.
#[derive(Clone, Debug)]
struct Placed
{
    path: String,
    item: Item,
}

/// Parsed sources and the words of each text, kept for as long as the texts are.
#[derive(Debug, Default)]
pub struct Cache
{
    parsed: RefCell<HashMap<*const u8, Rc<Source>>>,
    words: RefCell<HashMap<*const u8, (Rc<str>, Rc<HashSet<u64>>)>>,
    /// By source and where the function starts.
    bodies: RefCell<HashMap<(*const u8, u32), Option<Rc<Scope>>>>,
}

impl Cache
{
    fn parse(&self, path: &str, text: &Rc<str>) -> std::result::Result<Rc<Source>, String>
    {
        if let Some(source) = self.parsed.borrow().get(&text.as_ptr()) {
            return Ok(Rc::clone(source));
        }
        // Keeps the text, and so its address, alive.
        self.has_word(text, "");
        let source = Rc::new(Source::parse(text).map_err(|error| format!("{path}: {error}"))?);
        self.parsed.borrow_mut().insert(text.as_ptr(), Rc::clone(&source));
        Ok(source)
    }

    fn body(&self, text: &Rc<str>, source: &Source, item: &Item) -> Option<Rc<Scope>>
    {
        let mut bodies = self.bodies.borrow_mut();
        bodies
            .entry((text.as_ptr(), item.code.start))
            .or_insert_with(|| source.body(item).map(Rc::new))
            .clone()
    }

    /// Whether `text` has `word` as a whole word, comments and strings included.
    fn has_word(&self, text: &Rc<str>, word: &str) -> bool
    {
        let words = {
            let mut words = self.words.borrow_mut();
            let (_, words) = words.entry(text.as_ptr()).or_insert_with(|| {
                let all = text.split(|letter: char| !letter.is_alphanumeric() && letter != '_');
                (
                    Rc::clone(text),
                    Rc::new(all.filter(|word| !word.is_empty()).map(hash).collect()),
                )
            });
            Rc::clone(words)
        };
        words.contains(&hash(word))
    }
}

fn hash(word: &str) -> u64
{
    let mut hasher = DefaultHasher::new();
    word.hash(&mut hasher);
    hasher.finish()
}

/// The names a choice follows: a graph whose nodes are found once.
#[derive(Debug, Default)]
struct Names
{
    nodes: HashMap<String, Name>,
    /// The ones being looked into, innermost last.
    stack: Vec<String>,
}

#[derive(Debug)]
struct Name
{
    /// The tests at the places that say the name.
    found: Reached,
    leads_to: Vec<String>,
}

impl Default for Name
{
    fn default() -> Self
    {
        Self {
            found: Ok(TestSet::default()),
            leads_to: Vec::new(),
        }
    }
}

pub struct Chooser<'a>
{
    cache: &'a Cache,
    pub map: &'a Map,
    /// The sources the map was recorded from.
    pub recorded: &'a Snapshot,
    pub old: &'a Snapshot,
    pub new: &'a Snapshot,
    names: RefCell<Names>,
    /// See [`Self::building_words`].
    building: RefCell<Option<Rc<BTreeSet<String>>>>,
}

impl<'a> Chooser<'a>
{
    pub fn new(cache: &'a Cache, map: &'a Map, recorded: &'a Snapshot, old: &'a Snapshot, new: &'a Snapshot) -> Self
    {
        Self {
            cache,
            map,
            recorded,
            old,
            new,
            names: RefCell::default(),
            building: RefCell::default(),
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

    /// The test functions of one source that are new or changed, as [`Choice::named`].
    pub fn new_tests(&self, path: &str) -> BTreeSet<(String, String)>
    {
        let mut choice = Choice::default();
        let source = |snapshot: &Snapshot| snapshot.get(path).and_then(|text| self.parse(path, text).ok());
        let before: BTreeSet<String> = source(self.old)
            .iter()
            .flat_map(|source| {
                source
                    .items
                    .iter()
                    .filter(|item| item.is_test())
                    .map(|item| source.spaced(item.code))
            })
            .collect();
        for (source, item) in source(self.new)
            .iter()
            .flat_map(|source| source.items.iter().map(move |item| (source, item)))
        {
            if item.is_test() && !before.contains(&source.spaced(item.code)) {
                name_test(
                    &Placed {
                        path: path.to_owned(),
                        item: item.clone(),
                    },
                    &mut choice,
                );
            }
        }
        choice.named
    }

    fn collect<'p>(&self, paths: impl IntoIterator<Item = &'p str>, choice: &mut Choice) -> std::result::Result<(), String>
    {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for path in paths {
            let before = self.old.get(path).map(|text| self.parse(path, text)).transpose()?;
            let after = self.new.get(path).map(|text| self.parse(path, text)).transpose()?;
            if let (Some(before), Some(after)) = (&before, &after) {
                if before.attributes != after.attributes {
                    return Err(format!("{path}: an attribute of the whole file"));
                }
                let found = self.imports(path, before, after)?;
                add(choice, format!("{path}: imports"), &found);
            }
            let place = |source: &Source| {
                source
                    .items
                    .iter()
                    .map(|item| Placed {
                        path: path.to_owned(),
                        item: item.clone(),
                    })
                    .collect::<Vec<_>>()
            };
            old.extend(before.iter().flat_map(|source| place(source)));
            new.extend(after.iter().flat_map(|source| place(source)));
        }
        let (pairs, removed, added) = pair(old, new);
        for (before, after) in &pairs {
            let found = self.changed(before, after, choice)?;
            add(choice, describe(before), &found);
        }
        for before in &removed {
            let found = self.removed(before)?;
            add(choice, format!("{} (removed)", describe(before)), &found);
        }
        for after in &added {
            let found = self.added(after, choice)?;
            add(choice, format!("{} (new)", describe(after)), &found);
        }
        Ok(())
    }

    fn parse(&self, path: &str, text: &Rc<str>) -> std::result::Result<Rc<Source>, String>
    {
        self.cache.parse(path, text)
    }

    fn old_source(&self, path: &str) -> std::result::Result<Rc<Source>, String>
    {
        self.old.get(path).map_or_else(
            || Err(format!("{path} is not in the old version")),
            |text| self.parse(path, text),
        )
    }

    // ---- Changed, removed and new items ----

    fn changed(&self, before: &Placed, after: &Placed, choice: &mut Choice) -> Reached
    {
        let (old, new) = (
            self.old_source(&before.path)?,
            self.parse(&after.path, self.new.get(&after.path).ok_or("a lost path")?)?,
        );
        let same_code = old.spaced(before.item.code) == new.spaced(after.item.code);
        let same_attributes = before.item.attributes == after.item.attributes;
        if same_code && same_attributes && before.path == after.path {
            return Ok(TestSet::default());
        }
        let what = || describe(before);
        if !same_attributes
            && [before, after]
                .iter()
                .any(|placed| placed.item.attributes.iter().any(|text| text.contains("cfg")))
        {
            return Err(format!("{}: a cfg attribute", what()));
        }
        match before.item.kind {
            Kind::Fn => {
                name_test(after, choice);
                let mut found = self.changed_function(before, &old, after, &new, same_code || !same_attributes)?;
                if before.item.is_const && !same_code {
                    found.extend(&self.named(&before.item.name, before)?);
                }
                Ok(found)
            }
            Kind::Type => self.changed_type(before, after),
            Kind::Const | Kind::Alias | Kind::Macro if same_code && same_attributes => Ok(TestSet::default()),
            Kind::Const | Kind::Alias => self.named(&before.item.name, before),
            Kind::Macro => self.expanded(before),
            Kind::Import | Kind::Impl if same_attributes => Ok(TestSet::default()),
            Kind::Trait if same_code && same_attributes => Ok(TestSet::default()),
            Kind::MacroCall if name_file(after, choice) => Ok(TestSet::default()),
            Kind::MacroCall => self.expanded(before),
            _ => Err(what()),
        }
    }

    fn changed_function(&self, before: &Placed, old: &Source, after: &Placed, new: &Source, whole: bool) -> Reached
    {
        let start = before.item.code.start;
        let (Some(was), Some(is)) = (old.body(&before.item), new.body(&after.item)) else {
            // A required trait method, or a default method that came or went: the impls' own
            // functions and the callers changed with it.
            return if old.body(&before.item).is_some() {
                self.reached(&before.path, start)
            } else {
                Ok(TestSet::default())
            };
        };
        let signature = |source: &Source, item: &Item, body: &Scope| {
            source.spaced(Range {
                start: item.code.start,
                end: body.range.start,
            })
        };
        if whole || signature(old, &before.item, &was) != signature(new, &after.item, &is) {
            return self.reached(&before.path, start);
        }
        let known = |name: &str| self.old.values().any(|text| self.cache.has_word(text, name));
        let mut comparison = Comparison {
            old,
            new,
            known: &known,
            places: Vec::new(),
        };
        comparison.scopes(&was, &is);
        self.union(comparison.places.iter().map(|at| self.reached(&before.path, *at)))
    }

    fn changed_type(&self, before: &Placed, after: &Placed) -> Reached
    {
        let (Some(was), Some(is)) = (&before.item.shape, &after.item.shape) else {
            return Err(describe(before));
        };
        if was == is && before.item.attributes == after.item.attributes {
            return Ok(TestSet::default());
        }
        let others = |item: &Item| -> Vec<String> {
            item.attributes
                .iter()
                .filter(|text| !text.starts_with("# [ derive"))
                .cloned()
                .collect()
        };
        let name = &before.item.name;
        let lost = was.derives.iter().any(|name| !is.derives.contains(name));
        let gained = is
            .derives
            .iter()
            .any(|name| !was.derives.contains(name) && !PLAIN_DERIVES.contains(&name.as_str()));
        let whole = lost
            || gained
            || was.generics != is.generics
            || (was.is_enum, was.is_union) != (is.is_enum, is.is_union)
            || others(&before.item) != others(&after.item);
        if whole {
            return self.built(name);
        }
        let without_default = |parts: &[(String, String)]| -> Vec<String> {
            parts.iter().map(|(_, text)| text.replace("# [ default ] ", "")).collect()
        };
        if without_default(&was.parts) == without_default(&is.parts) {
            // Only which variant `Default` picks.
            return self.unwritten(name);
        }
        let mut kept = is.parts.iter();
        if was.parts.iter().all(|part| kept.any(|other| other == part)) {
            // Only new parts. Whoever writes out a value had to change too; a derive did not. A
            // new variant changes nothing for values of the others, except their numbers.
            let renumbered = is.fieldless && !is.parts.starts_with(&was.parts);
            return if renumbered { self.built(name) } else { self.unwritten(name) };
        }
        let names = |shape: &Shape| shape.parts.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
        if was.is_enum && names(was) == names(is) {
            // Values of the other variants are what they were.
            let changed = was.parts.iter().zip(&is.parts).filter(|(before, after)| before != after);
            let changed: BTreeSet<String> = changed.map(|(before, _)| before.0.clone()).collect();
            let mut found = self.unwritten(name)?;
            found.extend(&self.written(name, Some(&changed))?);
            return Ok(found);
        }
        self.built(name)
    }

    fn removed(&self, before: &Placed) -> Reached
    {
        match before.item.kind {
            Kind::Fn => {
                let old = self.old_source(&before.path)?;
                if old.body(&before.item).is_none() {
                    return Ok(TestSet::default());
                }
                self.reached(&before.path, before.item.code.start)
            }
            // Its users changed too, or their words now mean something else.
            Kind::Const | Kind::Alias | Kind::Type | Kind::Macro | Kind::Trait
                if before.item.owner.is_none() || before.item.kind == Kind::Trait =>
            {
                self.in_scope(&before.item.name, before)
            }
            _ => Ok(TestSet::default()),
        }
    }

    fn added(&self, after: &Placed, choice: &mut Choice) -> Reached
    {
        name_test(after, choice);
        let item = &after.item;
        match item.kind {
            Kind::MacroCall if name_file(after, choice) => Ok(TestSet::default()),
            Kind::MacroCall => {
                let source = self.parse(&after.path, self.new.get(&after.path).ok_or("a lost path")?)?;
                self.union(
                    defined_names(&source, item.code, true)
                        .iter()
                        .map(|name| self.in_scope(name, after)),
                )
            }
            Kind::Fn if item.owner.is_some() => self.added_method(after),
            Kind::Const if item.owner.is_some() => {
                let owner = item.owner_name().unwrap_or_default();
                self.at_mentions(&item.name, |source, index, item| qualifies(source, index, item, owner))
            }
            Kind::Fn | Kind::Const | Kind::Alias | Kind::Type | Kind::Macro | Kind::Trait => {
                self.in_scope(&item.name, after)
            }
            Kind::Import | Kind::Impl | Kind::Other => Ok(TestSet::default()),
        }
    }

    fn added_method(&self, after: &Placed) -> Reached
    {
        let item = &after.item;
        let (name, owner) = (item.name.as_str(), item.owner_name().unwrap_or_default());
        if item.in_trait() {
            return if self.find(Kind::Trait, owner).is_empty() {
                Ok(TestSet::default())
            } else {
                self.shadowed(name, None, None)
            };
        }
        let is_new_type = self.find(Kind::Type, owner).is_empty()
            && self.find(Kind::Alias, owner).is_empty()
            && self
                .new
                .values()
                .any(|text| self.cache.has_word(text, owner) && self.defines(text, owner));
        if is_new_type {
            return Ok(TestSet::default());
        }
        let Some(of_trait) = item.of_trait() else {
            return self.shadowed(name, Some(owner), None);
        };
        let traits = self.find(Kind::Trait, of_trait);
        let header = item.owner.as_ref().map(|owner| owner.header.as_str()).unwrap_or_default();
        let existed = self.old.get(&after.path).is_some_and(|text| {
            self.cache.has_word(text, of_trait)
                && self.parse(&after.path, text).is_ok_and(|source| {
                    source.items.iter().any(|item| {
                        item.kind == Kind::Impl && item.owner.as_ref().is_some_and(|owner| owner.header == header)
                    })
                })
        });
        if existed && !traits.is_empty() {
            // The trait's own method ran before, unless the trait gained it only now.
            let defaults = self.find(Kind::Fn, name);
            let defaults = defaults
                .iter()
                .filter(|place| place.item.in_trait() && place.item.owner_name() == Some(of_trait));
            return self.union(defaults.map(|place| self.reached(&place.path, place.item.code.start)));
        }
        if existed || matches!(of_trait, "Drop" | "Deref" | "DerefMut") {
            return self.built(owner);
        }
        self.shadowed(name, Some(owner), Some(of_trait))
    }

    // ---- Following names ----

    /// The tests that reach code which names `name`, wherever the item `of` is visible.
    fn named(&self, name: &str, of: &Placed) -> Reached
    {
        let owner = of
            .item
            .owner
            .as_ref()
            .filter(|_| !of.item.in_trait() && of.item.of_trait().is_none());
        let owned = of.item.owner.is_some();
        let scope = scope_of(&of.path);
        let private = !of.item.public && !owned && of.item.kind != Kind::Macro && self.is_private(of);
        let mut owners = BTreeSet::new();
        if let Some(owner) = owner {
            owners = self.aliases(&owner.type_name)?;
            owners.insert(owner.type_name.clone());
        }
        let within = owner.map_or(if private { scope } else { "" }, |owner| owner.type_name.as_str());
        self.follow(format!("named {name} {within}"), || {
            self.at_mentions_in(
                name,
                |path| !private || path.starts_with(scope),
                |source, index, item| match owners.is_empty() {
                    true => !owned || source.neighbor(index, -1) == ":",
                    // A method also follows a dot.
                    false => {
                        source.neighbor(index, -1) == "." || owners.iter().any(|owner| qualifies(source, index, item, owner))
                    }
                },
            )
        })
    }

    fn is_private(&self, of: &Placed) -> bool
    {
        self.old_source(&of.path)
            .is_ok_and(|source| !source.text(of.item.code).starts_with("pub"))
    }

    /// The tests that reach code which says `name` and may see an item of that name where `of`
    /// is: a new or removed one changes what the word means.
    fn in_scope(&self, name: &str, of: &Placed) -> Reached
    {
        let module = module_name(&of.path, &of.item);
        self.at_mentions_in(
            name,
            |path| {
                path == of.path
                    || self.old_source(path).is_ok_and(|source| {
                        source
                            .bindings
                            .iter()
                            .any(|binding| binding.name == "*" && glob_reaches(binding, path, &of.path, &module))
                    })
            },
            |source, index, _| source.neighbor(index, -1) != ".",
        )
    }

    /// The tests that reach a call which a new method `name` of `owner` can take over.
    fn shadowed(&self, name: &str, owner: Option<&str>, of_trait: Option<&str>) -> Reached
    {
        let imported = of_trait.filter(|of_trait| !PRELUDE_TRAITS.contains(of_trait));
        let calls = self.at_mentions_in(
            name,
            |path| {
                imported.is_none_or(|of_trait| self.old.get(path).is_some_and(|text| self.cache.has_word(text, of_trait)))
            },
            |source, index, item| {
                source.neighbor(index, -1) == "." || owner.is_none_or(|owner| qualifies(source, index, item, owner))
            },
        )?;
        if calls.is_empty() {
            return Ok(calls);
        }
        // A call on a value of the type needs such a value.
        match owner.map(|owner| self.built(owner)) {
            Some(Ok(built)) if owner.is_some_and(|owner| !self.find(Kind::Type, owner).is_empty()) => {
                Ok(intersection(&calls, &built))
            }
            _ => Ok(calls),
        }
    }

    /// The tests that reach a place which builds a value of the type `name`.
    fn built(&self, name: &str) -> Reached
    {
        let mut found = self.written(name, None)?;
        found.extend(&self.unwritten(name)?);
        Ok(found)
    }

    /// The tests that reach a place which writes out a value of the type `name`, or of one of
    /// its variants `only`.
    fn written(&self, name: &str, only: Option<&BTreeSet<String>>) -> Reached
    {
        let key = only.map(|only| only.iter().cloned().collect::<Vec<_>>().join("|"));
        self.follow(format!("written {name} {}", key.unwrap_or_default()), || {
            let types = self.find(Kind::Type, name);
            if types.is_empty() {
                return Err(format!("the type {name} is not in the workspace"));
            }
            let shapes = || types.iter().filter_map(|place| place.item.shape.as_ref());
            let variants: BTreeSet<&str> = shapes()
                .filter(|shape| shape.is_enum)
                .flat_map(|shape| shape.parts.iter().map(|(name, _)| name.as_str()))
                .filter(|variant| only.is_none_or(|only| only.contains(*variant)))
                .collect();
            let structs = shapes().any(|shape| !shape.is_enum);
            let mut names = self.aliases(name)?;
            names.insert(name.to_owned());
            let mut found = TestSet::default();
            for (path, text) in self.old.iter().filter(|(path, _)| is_code(path)) {
                if !names.iter().any(|name| self.cache.has_word(text, name)) {
                    continue;
                }
                let source = self.parse(path, text)?;
                let imported = |variant: &str| {
                    source.bindings.iter().any(|binding| {
                        let mut parts = binding.path.rsplit("::");
                        let last = parts.next();
                        parts.next().is_some_and(|of| names.contains(of))
                            && (last == Some("*") || last == Some(variant) || binding.name == variant)
                    })
                };
                let is_type = |word: &str, at: u32| {
                    let owner = || source.item_at(at).and_then(Item::owner_name);
                    names.contains(word) || (word == "Self" && owner().is_some_and(|owner| names.contains(owner)))
                };
                for place in &source.expressions {
                    let word = source.text(place.name);
                    let qualifier = place.qualifier.map(|range| source.text(range));
                    let at = place.name.start;
                    let builds = (structs && is_type(word, at))
                        || (variants.contains(word) && qualifier.map_or_else(|| imported(word), |of| is_type(of, at)));
                    if builds {
                        found.extend(&self.place(path, &source, at)?);
                    }
                }
            }
            Ok(found)
        })
    }

    /// The tests that reach a place where a value of the type `name` can come into being
    /// without being written out: a derive builds it, or it is read from raw memory.
    ///
    /// Such a value gets its type from somewhere: from the type's name in the same function or
    /// in the signature of one it calls, or from a field that holds it. So this is every place
    /// that names the type, or that names such a field and says a word that builds a value.
    fn unwritten(&self, name: &str) -> Reached
    {
        self.follow(format!("unwritten {name}"), || {
            let types = self.find(Kind::Type, name);
            let shapes = || types.iter().filter_map(|place| place.item.shape.as_ref());
            let raw = types.iter().any(|place| {
                let is_repr = place.item.attributes.iter().any(|text| text.starts_with("# [ repr"));
                is_repr || place.item.shape.as_ref().is_some_and(|shape| shape.is_union)
            });
            let builders: BTreeSet<&str> = shapes()
                .flat_map(|shape| shape.derives.iter().map(String::as_str))
                .filter(|name| !OBSERVING_DERIVES.contains(name))
                .collect();
            if builders.is_empty() && !raw {
                return Ok(TestSet::default());
            }
            let mut found = self.type_named(name)?;
            let words = self.building_words()?;
            let mut names = self.aliases(name)?;
            names.insert(name.to_owned());
            for (holder, field) in self.holders(&names)? {
                let shape = holder.item.shape.as_ref();
                let derives_too =
                    shape.is_some_and(|shape| shape.derives.iter().any(|name| builders.contains(name.as_str())));
                if raw || derives_too {
                    found.extend(&self.unwritten(&holder.item.name)?);
                }
                found.extend(&self.says_both(&field, &words)?);
            }
            Ok(found)
        })
    }

    /// Words that build a value of whatever type is asked for: the known ones, and the names of
    /// the workspace's own functions that are generic over such a type.
    fn building_words(&self) -> std::result::Result<Rc<BTreeSet<String>>, String>
    {
        if let Some(words) = &*self.building.borrow() {
            return Ok(Rc::clone(words));
        }
        let mut words: BTreeSet<String> = BUILDING_WORDS.iter().map(ToString::to_string).collect();
        let bounds = ["Default", "Deserialize", "DeserializeOwned", "Parser", "Args"];
        for (path, text) in self.old.iter().filter(|(path, _)| is_code(path)) {
            if !bounds.iter().any(|bound| self.cache.has_word(text, bound)) {
                continue;
            }
            let source = self.parse(path, text)?;
            for item in source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Fn && item.owner.as_ref().is_none_or(|owner| owner.of_trait.is_none()))
            {
                let end = source.body(item).map_or(item.code.end, |body| body.range.start);
                let signature = source.spaced(Range {
                    start: item.code.start,
                    end,
                });
                if bounds.iter().any(|bound| signature.split(' ').any(|word| word == *bound)) {
                    words.insert(item.name.clone());
                }
            }
        }
        let words = Rc::new(words);
        *self.building.borrow_mut() = Some(Rc::clone(&words));
        Ok(words)
    }

    /// The types with a field or variant whose own type says one of `names`, and its name.
    fn holders(&self, names: &BTreeSet<String>) -> std::result::Result<Vec<(Placed, String)>, String>
    {
        let mut holders = Vec::new();
        for (path, text) in self.old.iter().filter(|(path, _)| is_code(path)) {
            if !names.iter().any(|name| self.cache.has_word(text, name)) {
                continue;
            }
            for item in &self.parse(path, text)?.items {
                let parts = item.shape.iter().flat_map(|shape| &shape.parts);
                for (field, _) in parts.filter(|(_, text)| text.split(' ').any(|word| names.contains(word))) {
                    holders.push((
                        Placed {
                            path: path.clone(),
                            item: item.clone(),
                        },
                        field.clone(),
                    ));
                }
            }
        }
        Ok(holders)
    }

    /// The tests that reach a building word in a function that also says `field`. A tuple
    /// field's number says too little, so then every such word counts in functions of any kind.
    fn says_both(&self, field: &str, words: &BTreeSet<String>) -> Reached
    {
        self.follow(format!("field {field}"), || {
            let mut found = TestSet::default();
            for (path, text) in self
                .old
                .iter()
                .filter(|(path, text)| is_code(path) && self.cache.has_word(text, field))
            {
                let source = self.parse(path, text)?;
                for item in source.items.iter().filter(|item| item.kind == Kind::Fn) {
                    let tokens = source.tokens_in(item.code);
                    if !tokens.iter().any(|token| source.text(token.range) == field) {
                        continue;
                    }
                    for token in tokens
                        .iter()
                        .filter(|token| token.ident && words.contains(source.text(token.range)))
                    {
                        found.extend(&self.reached(path, token.range.start)?);
                    }
                }
            }
            Ok(found)
        })
    }

    /// The tests that reach a function which names the type `name`, or, in one of its impls,
    /// `Self`.
    fn type_named(&self, name: &str) -> Reached
    {
        self.follow(format!("type {name}"), || {
            let mut found =
                self.at_mentions(name, |_, _, item| !matches!(item.kind, Kind::Impl | Kind::Trait | Kind::Type))?;
            for (path, text) in self
                .old
                .iter()
                .filter(|(path, text)| is_code(path) && self.cache.has_word(text, name))
            {
                let source = self.parse(path, text)?;
                let own = source
                    .items
                    .iter()
                    .filter(|item| item.kind == Kind::Fn && item.owner_name() == Some(name));
                for item in own {
                    if source
                        .tokens_in(item.range)
                        .iter()
                        .any(|token| token.ident && source.text(token.range) == "Self")
                    {
                        found.extend(&self.reached(path, item.code.start)?);
                    }
                }
            }
            Ok(found)
        })
    }

    /// Other names of the type `name`: aliases, and imports under another name.
    fn aliases(&self, name: &str) -> std::result::Result<BTreeSet<String>, String>
    {
        let mut aliases = BTreeSet::new();
        for (path, text) in self
            .old
            .iter()
            .filter(|(path, text)| is_code(path) && self.cache.has_word(text, name))
        {
            let source = self.parse(path, text)?;
            let renamed = source
                .bindings
                .iter()
                .filter(|binding| binding.name != name && last_part(&binding.path) == name);
            aliases.extend(
                renamed
                    .filter(|binding| binding.name != "_")
                    .map(|binding| binding.name.clone()),
            );
            let mentions = |item: &&Item| {
                source
                    .tokens_in(item.code)
                    .iter()
                    .any(|token| source.text(token.range) == name)
            };
            let of = source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Alias && item.name != name && item.owner.is_none());
            aliases.extend(of.filter(mentions).map(|item| item.name.clone()));
        }
        Ok(aliases)
    }

    /// The items of a kind and name in the old version.
    fn find(&self, kind: Kind, name: &str) -> Vec<Placed>
    {
        let files = self
            .old
            .iter()
            .filter(|(path, text)| is_code(path) && self.cache.has_word(text, name));
        let sources = files.filter_map(|(path, text)| Some((path, self.parse(path, text).ok()?)));
        sources
            .flat_map(|(path, source)| {
                let items = source.items.iter().filter(|item| item.kind == kind && item.name == name);
                items
                    .map(|item| Placed {
                        path: path.clone(),
                        item: item.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn defines(&self, text: &Rc<str>, name: &str) -> bool
    {
        self.parse("", text)
            .is_ok_and(|source| source.items.iter().any(|item| item.kind == Kind::Type && item.name == name))
    }

    fn at_mentions(&self, name: &str, counts: impl Fn(&Source, usize, &Item) -> bool) -> Reached
    {
        self.at_mentions_in(name, |_| true, counts)
    }

    /// The tests that reach the places in `files` that say `name` and `counts` accepts.
    fn at_mentions_in(
        &self,
        name: &str,
        files: impl Fn(&str) -> bool,
        counts: impl Fn(&Source, usize, &Item) -> bool,
    ) -> Reached
    {
        let mut found = TestSet::default();
        for (path, text) in self
            .old
            .iter()
            .filter(|(path, text)| is_code(path) && self.cache.has_word(text, name))
        {
            if !files(path) {
                continue;
            }
            let source = self.parse(path, text)?;
            for index in source.mentions(name) {
                let Some(token) = source.tokens.get(index) else { continue };
                let Some(item) = source.item_at(token.range.start) else {
                    continue;
                };
                // Its own definition, not a use.
                let defines = item.name == name && source.neighbor(index, -1) != "." && is_definition(&source, index);
                if !defines && item.kind != Kind::Import && counts(&source, index, item) {
                    found.extend(&self.place(path, &source, token.range.start)?);
                }
            }
        }
        Ok(found)
    }

    /// The tests that a use at a byte offset of the old version can matter to.
    fn place(&self, path: &str, source: &Source, at: u32) -> Reached
    {
        let Some(item) = source.item_at(at) else {
            return Ok(TestSet::default());
        };
        let placed = || Placed {
            path: path.to_owned(),
            item: item.clone(),
        };
        match item.kind {
            Kind::Fn => self.reached(path, at),
            Kind::Const | Kind::Alias => self.named(&item.name, &placed()),
            Kind::Macro | Kind::MacroCall => self.expanded(&placed()),
            // Its layout, or what a field means.
            Kind::Type => self.built(&item.name),
            Kind::Import => Ok(TestSet::default()),
            Kind::Impl | Kind::Trait => {
                // The header: what is said there holds for every function below it.
                let header =
                    |other: &&Item| other.kind == Kind::Fn && other.owner == item.owner && source.body(other).is_some();
                self.union(
                    source
                        .items
                        .iter()
                        .filter(header)
                        .map(|item| self.reached(path, item.code.start)),
                )
            }
            Kind::Other => Err(format!("{}: names a changed item", describe(&placed()))),
        }
    }

    /// The tests that a macro call in item position, or a macro's definition, can matter to:
    /// those that ran code written in either, and those that reach what they define.
    fn expanded(&self, of: &Placed) -> Reached
    {
        self.follow(format!("macro {} {} {}", of.path, of.item.name, of.item.code.start), || {
            let mut parts = vec![of.clone()];
            if of.item.kind == Kind::MacroCall {
                parts.extend(self.find(Kind::Macro, &of.item.name));
            }
            let mut found = if of.item.kind == Kind::Macro {
                self.named(&of.item.name, of)?
            } else {
                TestSet::default()
            };
            let mut is_known = of.item.kind == Kind::Macro;
            for part in &parts {
                let source = self.old_source(&part.path)?;
                if let Some(ran) = self.ran_in(&part.path, &source, &part.item)? {
                    found.extend(&ran);
                    is_known = true;
                }
                for name in defined_names(
                    &source,
                    part.item.code,
                    !is_known || of.item.kind == Kind::Macro && found.is_empty(),
                ) {
                    found.extend(&self.at_mentions(&name, |_, _, item| item.code != part.item.code)?);
                    is_known = true;
                }
            }
            if is_known {
                Ok(found)
            } else {
                Err(format!("{}: what it expands to is not known", describe(of)))
            }
        })
    }

    /// The tests that entered any region written in an item, or `None` when it has none.
    fn ran_in(&self, path: &str, old: &Source, item: &Item) -> std::result::Result<Option<TestSet>, String>
    {
        let Some(text) = self.recorded.get(path) else {
            return Ok(None);
        };
        let recorded = self.parse(path, text)?;
        let code = old.spaced(item.code);
        let same = |other: &&Item| other.kind == item.kind && other.name == item.name;
        // The same call when there are several, else the one there is.
        let then = recorded
            .items
            .iter()
            .filter(same)
            .find(|other| recorded.spaced(other.code) == code);
        let Some(then) = then.or_else(|| recorded.items.iter().find(same)) else {
            return Ok(None);
        };
        let mut found: Option<TestSet> = None;
        for (_, set) in self.map.regions(path, then.code) {
            found.get_or_insert_default().extend(set);
        }
        Ok(found)
    }

    /// The answer for a name that others lead to. `find` runs once per key; what it follows in
    /// turn becomes an edge, and the outermost caller gets the union of all it can reach, so a
    /// cycle ends and costs nothing extra.
    fn follow(&self, key: String, find: impl FnOnce() -> Reached) -> Reached
    {
        let outermost = {
            let mut names = self.names.borrow_mut();
            let within = names.stack.last().cloned();
            if let Some(node) = within.as_ref().and_then(|within| names.nodes.get_mut(within)) {
                node.leads_to.push(key.clone());
            }
            within.is_none()
        };
        let is_new = !self.names.borrow().nodes.contains_key(&key);
        if is_new {
            {
                let mut names = self.names.borrow_mut();
                names.nodes.insert(key.clone(), Name::default());
                names.stack.push(key.clone());
            }
            let found = find();
            let mut names = self.names.borrow_mut();
            names.stack.pop();
            if let Some(node) = names.nodes.get_mut(&key) {
                node.found = found;
            }
        }
        if !outermost {
            return Ok(TestSet::default());
        }
        let names = self.names.borrow();
        let (mut all, mut seen, mut next) = (TestSet::default(), BTreeSet::new(), vec![key.as_str()]);
        while let Some(key) = next.pop() {
            if let Some(node) = names.nodes.get(key).filter(|_| seen.insert(key)) {
                all.extend(node.found.as_ref().map_err(Clone::clone)?);
                next.extend(node.leads_to.iter().map(String::as_str));
            }
        }
        Ok(all)
    }

    fn union(&self, sets: impl Iterator<Item = Reached>) -> Reached
    {
        let mut all = TestSet::default();
        for set in sets {
            all.extend(&set?);
        }
        Ok(all)
    }

    // ---- Places to tests ----

    /// The tests that reached the statement around a byte offset of the old version.
    fn reached(&self, path: &str, at: u32) -> Reached
    {
        let old = self.old_source(path)?;
        let Some(item) = old.item_at(at).filter(|item| item.kind == Kind::Fn) else {
            return Err(format!("{path}: not in a function"));
        };
        let placed = Placed {
            path: path.to_owned(),
            item: item.clone(),
        };
        let Some(text) = self.recorded.get(path) else {
            return self.callers(&placed);
        };
        let recorded = self.parse(path, text)?;
        let is_same = |other: &&Item| other.kind == Kind::Fn && key(path, other) == key(path, item);
        let Some(then) = recorded.items.iter().find(is_same) else {
            return self.callers(&placed);
        };
        let unchanged = Rc::ptr_eq(&old, &recorded) || recorded.spaced(then.code) == old.spaced(item.code);
        // The same token of the recorded version; its start when the function changed since.
        let at = if unchanged {
            let index = old
                .tokens_in(Range {
                    start: item.code.start,
                    end: at,
                })
                .len();
            recorded
                .tokens_in(then.code)
                .get(index)
                .map_or(then.code.start, |token| token.range.start)
        } else {
            then.code.start
        };
        let mut regions = self.map.regions(path, then.code).peekable();
        if regions.peek().is_none() {
            return self.callers(&placed);
        }
        let entry = regions.next().map(|(_, set)| set.clone()).unwrap_or_default();
        let Some(body) = self.cache.body(text, &recorded, then).filter(|body| at > body.range.start) else {
            return Ok(entry);
        };
        Ok(self.reached_in(path, &body, at, entry))
    }

    /// The tests that reached the step of `scope` around `at`; `before` reached the scope.
    fn reached_in(&self, path: &str, scope: &Scope, at: u32, mut before: TestSet) -> TestSet
    {
        for step in &scope.steps {
            if at < step.range.start && at > scope.range.start {
                return before;
            }
            if let Some(entered) = self.entered(path, step) {
                before = entered;
            }
            if at <= scope.range.start && !step.range.contains(at) {
                return before;
            }
            if step.range.contains(at) {
                let inner = step
                    .nested
                    .iter()
                    .flat_map(Nested::scopes)
                    .find(|scope| scope.range.contains(at));
                return match inner {
                    Some(inner) if !step.is_item => self.reached_in(path, inner, at, before),
                    _ => before,
                };
            }
        }
        if scope.steps.is_empty() {
            return self
                .entered(
                    path,
                    &Step {
                        range: scope.range,
                        nested: Vec::new(),
                        is_item: false,
                    },
                )
                .unwrap_or(before);
        }
        before
    }

    /// The tests that entered a region of the step itself, or `None` when it has none.
    fn entered(&self, path: &str, step: &Step) -> Option<TestSet>
    {
        let mut found: Option<TestSet> = None;
        for (at, set) in self.map.regions(path, step.range) {
            if !step.nested.iter().any(|nested| nested.range().contains(at)) {
                found.get_or_insert_default().extend(set);
            }
        }
        found
    }

    /// The tests that reach code which can call a function the map does not know.
    fn callers(&self, of: &Placed) -> Reached
    {
        let item = &of.item;
        if let Some(of_trait) = item.of_trait()
            && self.find(Kind::Trait, of_trait).is_empty()
        {
            // Another crate's code calls it, with a value.
            let owner = item.owner_name().unwrap_or_default();
            return self
                .built(owner)
                .map_err(|error| format!("{} is not in the map, and {error}", describe(of)));
        }
        if item.name == "main" || item.is_test() {
            return Ok(TestSet::default());
        }
        self.follow(format!("callers {}", item.name), || {
            self.at_mentions(&item.name, |_, _, _| true)
        })
    }

    // ---- Imports ----

    fn imports(&self, path: &str, before: &Source, after: &Source) -> Reached
    {
        let was: BTreeSet<&Binding> = before.bindings.iter().collect();
        let is: BTreeSet<&Binding> = after.bindings.iter().collect();
        let mut found = TestSet::default();
        for binding in was.symmetric_difference(&is) {
            // A module that is new, or gone, has no unchanged code.
            let kept = |source: &Source| {
                source
                    .items
                    .iter()
                    .any(|item| item.modules == binding.modules && item.kind != Kind::Import)
            };
            if !kept(before) || !kept(after) {
                continue;
            }
            found.extend(&self.import(path, before, after, binding)?);
        }
        Ok(found)
    }

    fn import(&self, path: &str, before: &Source, after: &Source, binding: &Binding) -> Reached
    {
        let name = last_part(&binding.path);
        if name == "*" {
            return self.whole_file(path, before);
        }
        // Only its visibility changed, or it is bound twice.
        let same = |source: &Source| {
            source.bindings.iter().any(|other| {
                (&other.name, &other.path) == (&binding.name, &binding.path) && other.modules == binding.modules
            })
        };
        if same(before) && same(after) {
            return Ok(TestSet::default());
        }
        let traits: Vec<Placed> = self.find(Kind::Trait, name);
        let mut found = TestSet::default();
        let mut methods: Vec<String> = Vec::new();
        for place in &traits {
            let source = self.old_source(&place.path)?;
            let own = source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Fn && item.in_trait() && item.owner_name() == Some(name));
            methods.extend(own.map(|item| item.name.clone()));
        }
        let known = TRAIT_METHODS.iter().find(|(known, _)| binding.path.ends_with(known));
        methods.extend(known.iter().flat_map(|(_, names)| names.iter().map(ToString::to_string)));
        let here = |file: &str| file == path;
        for method in &methods {
            found.extend(&self.at_mentions_in(method, here, |source, index, _| source.neighbor(index, -1) == ".")?);
        }
        if self.is_one_item(name) {
            return Ok(found);
        }
        let says = |source: &Source| {
            source.mentions(&binding.name).any(|index| {
                source
                    .tokens
                    .get(index)
                    .and_then(|token| source.item_at(token.range.start))
                    .is_some_and(|item| item.kind != Kind::Import)
            })
        };
        let workspace = traits.is_empty() && known.is_none();
        if workspace && !says(before) && !says(after) && name.starts_with(char::is_uppercase) && !self.is_ours(name) {
            // An import nobody names is a trait's, for its methods, and this one is not known.
            return self.whole_file(path, before);
        }
        let everywhere = binding.public;
        found.extend(&self.at_mentions_in(
            &binding.name,
            |file| everywhere || file == path,
            |source, index, _| source.neighbor(index, -1) != ".",
        )?);
        Ok(found)
    }

    /// Whether a name stands for one and the same item of the workspace in both versions, so
    /// that an import of it can only have followed the item to another module.
    fn is_one_item(&self, name: &str) -> bool
    {
        let count = |snapshot: &Snapshot| {
            let files = snapshot
                .iter()
                .filter(|(path, text)| is_code(path) && self.cache.has_word(text, name));
            let sources = files.filter_map(|(path, text)| self.parse(path, text).ok());
            sources
                .map(|source| {
                    let own =
                        |item: &&Item| item.name == name && item.owner.as_ref().is_none_or(|_| item.kind == Kind::Trait);
                    let kinds =
                        |item: &&Item| !matches!(item.kind, Kind::Import | Kind::Impl | Kind::MacroCall | Kind::Other);
                    source.items.iter().filter(own).filter(kinds).count()
                })
                .sum::<usize>()
        };
        count(self.old) == 1 && count(self.new) == 1
    }

    fn is_ours(&self, name: &str) -> bool
    {
        [Kind::Type, Kind::Alias, Kind::Const, Kind::Fn, Kind::Macro]
            .iter()
            .any(|kind| !self.find(*kind, name).is_empty())
    }

    fn whole_file(&self, path: &str, source: &Source) -> Reached
    {
        let functions = source
            .items
            .iter()
            .filter(|item| item.kind == Kind::Fn && source.body(item).is_some());
        self.union(functions.map(|item| self.reached(path, item.code.start)))
    }
}

fn add(choice: &mut Choice, what: String, found: &TestSet)
{
    if !found.is_empty() {
        choice.reasons.push((what, found.len()));
        choice.tests.extend(found);
    }
}

fn intersection(one: &TestSet, other: &TestSet) -> TestSet
{
    let mut both = TestSet::default();
    one.iter()
        .filter(|test| other.contains(*test))
        .for_each(|test| both.insert(test));
    both
}

/// A changed or new test function: the map may not have it.
fn name_test(placed: &Placed, choice: &mut Choice)
{
    if placed.item.is_test()
        && let Some((package, _)) = package(&placed.path)
    {
        choice.named.insert((package.to_owned(), placed.item.name.clone()));
    }
}

/// A macro call among tests may define tests: all of its file's run. False elsewhere.
fn name_file(placed: &Placed, choice: &mut Choice) -> bool
{
    let tests = placed.path.contains("/tests/")
        || placed.path.ends_with("tests.rs")
        || placed.item.modules.iter().any(|name| name == "tests");
    if tests && let Some((package, path)) = package(&placed.path) {
        choice.files.insert((package.to_owned(), path.to_owned()));
        return true;
    }
    false
}

/// A source's package and its path from the package's folder.
pub fn package(path: &str) -> Option<(&str, &str)>
{
    path.strip_prefix("crates/")?.split_once('/')
}

/// Whether the map covers a source: the workspace's own code and tests, not the debuggees,
/// build scripts, benchmarks or the source lints.
pub fn is_code(path: &str) -> bool
{
    package(path)
        .is_some_and(|(package, path)| package != "ferros-lints" && (path.starts_with("src/") || path.starts_with("tests/")))
}

fn describe(placed: &Placed) -> String
{
    let owner = placed
        .item
        .owner_name()
        .filter(|_| placed.item.kind != Kind::Impl && placed.item.kind != Kind::Trait);
    let owner = owner.map(|owner| format!("{owner}::")).unwrap_or_default();
    let kind = match placed.item.kind {
        Kind::Fn => "",
        Kind::Type => "type ",
        Kind::Alias => "alias ",
        Kind::Const => "constant ",
        Kind::Impl => "impl for ",
        Kind::Trait => "trait ",
        Kind::Macro | Kind::MacroCall => "macro ",
        Kind::Import => "import ",
        Kind::Other => "item ",
    };
    format!("{}: {kind}{owner}{}", placed.path, placed.item.name)
}

/// The module a file is, from its crate's root: `crates/a/src/b/mod.rs` is `crates/a/src/b`.
fn module_path(path: &str) -> &str
{
    let path = path.strip_suffix(".rs").unwrap_or(path);
    path.strip_suffix("/mod")
        .or_else(|| path.strip_suffix("/lib"))
        .or_else(|| path.strip_suffix("/main"))
        .unwrap_or(path)
}

fn module_name(path: &str, item: &Item) -> String
{
    item.modules
        .last()
        .cloned()
        .unwrap_or_else(|| module_path(path).rsplit('/').next().unwrap_or_default().to_owned())
}

/// The paths a private item of a file is visible in start with this.
fn scope_of(path: &str) -> &str
{
    module_path(path)
}

/// Whether a glob import in `path` can bring in names of the file `of`, whose module is `module`.
fn glob_reaches(binding: &Binding, path: &str, of: &str, module: &str) -> bool
{
    let from = binding.path.trim_end_matches("::*").rsplit("::").next().unwrap_or_default();
    match from {
        "super" | "self" => module_path(path).starts_with(module_path(of)) || module_path(of).starts_with(module_path(path)),
        "crate" | "prelude" => true,
        // A crate's root goes by the crate's name.
        _ => from == module || module == "src" || module.replace('-', "_") == from,
    }
}

/// What identifies an item across versions of one module.
fn key(path: &str, item: &Item) -> (String, Kind, String, String)
{
    let mut module = module_path(path).to_owned();
    for name in &item.modules {
        module.push('/');
        module.push_str(name);
    }
    (
        module,
        item.kind,
        item.owner.as_ref().map(|owner| owner.header.clone()).unwrap_or_default(),
        item.name.clone(),
    )
}

/// Matches the items of two versions: in the same module, then, for what is left, wherever one
/// of the same name and owner is. Returns the pairs, the removed and the new ones.
fn pair(old: Vec<Placed>, new: Vec<Placed>) -> (Vec<(Placed, Placed)>, Vec<Placed>, Vec<Placed>)
{
    type Loose = (Kind, String, Option<String>, Option<String>, bool);
    let loose = |placed: &Placed| -> Loose {
        let item = &placed.item;
        (
            item.kind,
            item.name.clone(),
            item.owner_name().map(str::to_owned),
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
    pairs: &mut Vec<(Placed, Placed)>,
) -> (Vec<Placed>, Vec<Placed>)
{
    let mut waiting: BTreeMap<K, std::collections::VecDeque<Placed>> = BTreeMap::new();
    for placed in old {
        waiting.entry(key(&placed)).or_default().push_back(placed);
    }
    let mut added = Vec::new();
    for placed in new {
        match waiting.get_mut(&key(&placed)).and_then(std::collections::VecDeque::pop_front) {
            Some(before) => pairs.push((before, placed)),
            None => added.push(placed),
        }
    }
    (waiting.into_values().flatten().collect(), added)
}

/// Whether the name at a token is qualified with `owner`, or with `Self` in one of its impls.
fn qualifies(source: &Source, index: usize, item: &Item, owner: &str) -> bool
{
    if source.neighbor(index, -1) != ":" {
        return false;
    }
    match source.neighbor(index, -3) {
        "Self" => item.owner_name() == Some(owner) || item.in_trait(),
        // `<T as Trait>::name` and `Type::<T>::name`.
        ">" => true,
        name => name == owner,
    }
}

/// The names that tokens which are not parsed as items define.
fn defined_names(source: &Source, range: Range, functions: bool) -> BTreeSet<String>
{
    let mut names = BTreeSet::new();
    let mut previous = "";
    for token in source.tokens_in(range) {
        let word = source.text(token.range);
        if token.ident
            && word != "fn"
            && (matches!(previous, "static" | "const" | "struct" | "enum" | "type") || (functions && previous == "fn"))
        {
            names.insert(word.to_owned());
        }
        previous = word;
    }
    names
}

/// Whether the token is the name an item defines.
fn is_definition(source: &Source, index: usize) -> bool
{
    matches!(
        source.neighbor(index, -1),
        "fn" | "const" | "static" | "type" | "struct" | "enum" | "union" | "trait" | "mut" | "!"
    )
}

fn last_part(path: &str) -> &str
{
    path.rsplit("::").next().unwrap_or(path)
}
