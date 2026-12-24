//! From a changed name to the code it can matter to.
//!
//! Coverage says who ran a function. It says nothing about who used a constant, held a value
//! of a type, or called a method that another one now shadows. Those are followed by name
//! through the old version of the sources, always to more places rather than fewer. What builds
//! a value of a type is in [`crate::values`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use crate::map::TestSet;
use crate::reach::Recording;
use crate::sources::{Placed, Workspace, module_path};
use crate::syntax::{Item, Kind, Range, Source, Token};

/// Tests, or why every test must run.
pub type Reached = Result<TestSet, String>;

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

/// A name that was followed: a node of a graph.
#[derive(Debug)]
struct Name
{
    /// The tests at the places that say the name.
    found: Reached,
    leads_to: Vec<String>,
}

#[derive(Debug, Default)]
struct Followed
{
    names: HashMap<String, Name>,
    /// The ones being looked into, innermost last.
    stack: Vec<String>,
}

/// The old version of the sources and what ran in it.
#[derive(Debug)]
pub struct Names<'a>
{
    pub old: Workspace<'a>,
    pub recording: Recording<'a>,
    /// Older recordings. A test takes some paths only sometimes, such as a retry, so one
    /// recording can miss what another saw.
    pub earlier: Vec<Recording<'a>>,
    followed: RefCell<Followed>,
    pub building_words: RefCell<HashMap<String, Rc<BTreeSet<String>>>>,
    aliases: RefCell<HashMap<String, BTreeSet<String>>>,
}

pub fn of_item(placed: &Placed) -> String
{
    format!("{} {}", placed.path, placed.item.code.start)
}

/// What to call an item in a message.
pub fn describe(placed: &Placed) -> String
{
    let item = &placed.item;
    let owner = item.owner_name().filter(|_| !matches!(item.kind, Kind::Impl | Kind::Trait));
    let owner = owner.map_or_default(|owner| format!("{owner}::"));
    let kind = match item.kind {
        Kind::Fn | Kind::Import => "",
        Kind::Type => "type ",
        Kind::Alias => "alias ",
        Kind::Const => "constant ",
        Kind::Impl => "impl for ",
        Kind::Trait => "trait ",
        Kind::Macro | Kind::MacroCall => "macro ",
        Kind::Other => "item ",
    };
    format!("{}: {kind}{owner}{}", placed.path, item.name)
}

impl<'a> Names<'a>
{
    pub fn new(old: Workspace<'a>, recording: Recording<'a>, earlier: Vec<Recording<'a>>) -> Self
    {
        Self {
            old,
            recording,
            earlier,
            followed: RefCell::default(),
            building_words: RefCell::default(),
            aliases: RefCell::default(),
        }
    }

    /// The answer for a name that others lead to. `find` runs once per key; what it follows in
    /// turn becomes an edge and is an empty answer to it, and the outermost caller gets the
    /// union of all that can be reached. So a cycle ends, and `find` may only add up answers.
    pub fn follow(&self, key: &str, find: impl FnOnce() -> Reached) -> Reached
    {
        let outermost = {
            let mut followed = self.followed.borrow_mut();
            let within = followed.stack.last().cloned();
            if let Some(name) = within.as_ref().and_then(|within| followed.names.get_mut(within)) {
                name.leads_to.push(key.to_owned());
            }
            within.is_none()
        };
        if !self.followed.borrow().names.contains_key(key) {
            {
                let mut followed = self.followed.borrow_mut();
                followed.names.insert(
                    key.to_owned(),
                    Name {
                        found: Ok(TestSet::default()),
                        leads_to: Vec::new(),
                    },
                );
                followed.stack.push(key.to_owned());
            }
            let found = find();
            let mut followed = self.followed.borrow_mut();
            followed.stack.pop();
            if let Some(name) = followed.names.get_mut(key) {
                name.found = found;
            }
        }
        if !outermost {
            return Ok(TestSet::default());
        }
        let followed = self.followed.borrow();
        let (mut all, mut seen, mut next) = (TestSet::default(), BTreeSet::new(), vec![key]);
        while let Some(key) = next.pop() {
            if let Some(name) = followed.names.get(key).filter(|_| seen.insert(key)) {
                all.extend(name.found.as_ref().map_err(Clone::clone)?);
                next.extend(name.leads_to.iter().map(String::as_str));
            }
        }
        Ok(all)
    }

    // ---- Places ----

    /// The tests that reached the statement around a byte offset of a function.
    pub fn reached(&self, path: &str, at: u32) -> Reached
    {
        let source = self.old.source(path)?;
        let item = source.item_at(at).filter(|item| item.kind == Kind::Fn);
        let item = item.ok_or_else(|| format!("{path}: not in a function"))?;
        match self.recording.reached(&self.old, path, item, at, false)? {
            Some(mut found) => {
                for recording in &self.earlier {
                    found.extend(&recording.reached(&self.old, path, item, at, true)?.unwrap_or_default());
                }
                Ok(found)
            }
            None => self.callers(&Placed {
                path: path.to_owned(),
                item: item.clone(),
            }),
        }
    }

    /// The tests that reach code which can call a function the map does not know.
    fn callers(&self, of: &Placed) -> Reached
    {
        let item = &of.item;
        // The test itself is chosen by name.
        if item.name == "main" || item.is_test() {
            return Ok(TestSet::default());
        }
        if item
            .of_trait()
            .is_some_and(|of_trait| self.old.find(Kind::Trait, of_trait).is_empty())
        {
            // Another crate's code calls it, with a value.
            let owner = item.owner_name().unwrap_or_default();
            return self
                .built(owner, &of.path)
                .map_err(|error| format!("{} is not in the map, and {error}", describe(of)));
        }
        self.follow(&format!("callers {}", of_item(of)), || {
            let owners = item.owner_name().map(|owner| self.with_aliases(owner)).transpose()?;
            let names = match &item.owner {
                None => self.with_aliases(&item.name)?,
                Some(_) => BTreeSet::from([item.name.clone()]),
            };
            let is_named = Cell::new(false);
            let mut found = union(names.iter().map(|name| {
                self.at_mentions(name, &of.path, false, |_, source, index, place| {
                    let after_dot = source.neighbor(index, -1) == ".";
                    let calls = match &owners {
                        None => item.owner.is_some() || !after_dot,
                        Some(owners) => {
                            let is_of = |owner: &String| qualifies(source, index, place, owner);
                            after_dot || item.in_trait() || item.of_trait().is_some() || owners.iter().any(is_of)
                        }
                    };
                    is_named.set(is_named.get() || calls);
                    calls
                })
            }))?;
            // As in `#[serde(default = "name")]`.
            if let Some(tests) = self.in_strings(&item.name, &of.path)? {
                found.extend(&tests);
            } else if !is_named.get() {
                return Err(format!("{} is not in the map, and nothing names it", describe(of)));
            }
            Ok(found)
        })
    }

    /// The tests that a string which is a name can matter to, or a path that ends in it, as an
    /// attribute of serde may have; `None` when there is no such string.
    pub fn in_strings(&self, name: &str, of: &str) -> Result<Option<TestSet>, String>
    {
        let mut found: Option<TestSet> = None;
        for (path, text) in self.old.saying(&BTreeSet::from([name.to_owned()])) {
            if !self.old.can_see(path, of) {
                continue;
            }
            let source = self.old.cache.parse(path, text)?;
            let says = |text: &str| text.starts_with('"') && last_part(text.trim_matches('"')) == name;
            for token in source
                .tokens
                .iter()
                .filter(|token| !token.ident && says(source.text(token.range)))
            {
                found
                    .get_or_insert_default()
                    .extend(&self.place(path, &source, token.range.start)?);
            }
        }
        Ok(found)
    }

    /// The tests that a use at a byte offset can matter to.
    pub fn place(&self, path: &str, source: &Source, at: u32) -> Reached
    {
        let Some(item) = source.item_at(at) else {
            return Ok(TestSet::default());
        };
        let placed = Placed {
            path: path.to_owned(),
            item: item.clone(),
        };
        match item.kind {
            Kind::Fn if item.is_const => union([self.reached(path, at), self.named_in_constants(&placed)].into_iter()),
            Kind::Fn => self.reached(path, at),
            Kind::Const | Kind::Alias => self.named(&placed),
            Kind::Macro | Kind::MacroCall => self.expanded(&placed),
            // Its layout, or what a field means.
            Kind::Type => union([self.built(&item.name, path), self.measured(&placed)].into_iter()),
            Kind::Import => Ok(TestSet::default()),
            Kind::Impl | Kind::Trait => {
                // What the header says holds for every function below it.
                let below =
                    |other: &&Item| other.kind == Kind::Fn && other.owner == item.owner && source.body(other).is_some();
                union(
                    source
                        .items
                        .iter()
                        .filter(below)
                        .map(|item| self.reached(path, item.code.start)),
                )
            }
            Kind::Other => Err(format!("{}: names a changed item", describe(&placed))),
        }
    }

    /// The tests that reach the places that say `name`, can see the file `of` that has the item
    /// of that name, and that `counts` accepts: by path, source, token and the item around it.
    pub fn at_mentions(
        &self,
        name: &str,
        of: &str,
        is_macro: bool,
        counts: impl Fn(&str, &Source, usize, &Item) -> bool,
    ) -> Reached
    {
        self.at_places(name, of, is_macro, counts, |path, source, at, _| self.place(path, source, at))
    }

    /// [`Self::at_mentions`], with the tests that `find` gives for a path, source, byte offset
    /// and the item around it.
    fn at_places(
        &self,
        name: &str,
        of: &str,
        is_macro: bool,
        counts: impl Fn(&str, &Source, usize, &Item) -> bool,
        find: impl Fn(&str, &Source, u32, &Item) -> Reached,
    ) -> Reached
    {
        let words = BTreeSet::from([name.to_owned()]);
        let mut found = TestSet::default();
        for (path, text) in self
            .old
            .saying(&words)
            .into_iter()
            .filter(|(path, _)| self.old.can_see(path, of))
        {
            let source = self.old.cache.parse(path, text)?;
            let places: Vec<usize> = if is_macro {
                source.macro_calls(name).collect()
            } else {
                source.mentions(name).collect()
            };
            for index in places {
                let Some(at) = source.tokens.get(index).map(|token| token.range.start) else {
                    continue;
                };
                let Some(item) = source.item_at(at).filter(|item| item.kind != Kind::Import) else {
                    continue;
                };
                let defines = item.name == name && is_definition(&source, index);
                if !defines && counts(path, &source, index, item) {
                    found.extend(&find(path, &source, at, item)?);
                }
            }
        }
        Ok(found)
    }

    /// The tests that enter a function which uses `of` and also something that gets its type from
    /// how it is used, such as `parse()`: with another type, that can already fail or give
    /// something else before `of` is reached.
    pub fn inferring(&self, of: &Placed) -> Reached
    {
        let item = &of.item;
        let owners = item.owner_name().map(|owner| self.with_aliases(owner)).transpose()?;
        let counts = |_: &str, source: &Source, index: usize, place: &Item| {
            let after_dot = source.neighbor(index, -1) == ".";
            let is_of = |owner: &String| qualifies(source, index, place, owner);
            let uses = match &owners {
                None => !after_dot,
                Some(owners) => after_dot || item.in_trait() || item.of_trait().is_some() || owners.iter().any(is_of),
            };
            uses && place.kind == Kind::Fn && infers(source, place)
        };
        self.at_places(&item.name, &of.path, false, counts, |path, _, _, place| {
            self.reached(path, place.code.start)
        })
    }

    // ---- Constants, aliases and macros ----

    /// The tests that reach code which names an item.
    pub fn named(&self, of: &Placed) -> Reached
    {
        let (path, item) = (&of.path, &of.item);
        // Of a type: `Type::NAME`. Of a trait: `Anything::NAME`.
        let owners = match &item.owner {
            Some(owner) if !owner.is_trait && owner.of_trait.is_none() => self.with_aliases(&owner.type_name)?,
            _ => BTreeSet::new(),
        };
        // A macro has no `pub`: `#[macro_export]`, an import or the order of modules shows it.
        let private =
            item.owner.is_none() && item.kind != Kind::Macro && !self.old.source(path)?.text(item.code).starts_with("pub");
        let within = module_path(path);
        self.follow(&format!("named {}", of_item(of)), || {
            let mut found = TestSet::default();
            for name in self.with_aliases(&item.name)? {
                found.extend(
                    &self.at_mentions(&name, path, item.kind == Kind::Macro, |file, source, index, place| {
                        if private && !file.starts_with(within) {
                            return false;
                        }
                        if item.owner.is_none() {
                            return self.old.can_mean(file, source, index, &name, path);
                        }
                        if owners.is_empty() {
                            return source.neighbor(index, -1) == ":";
                        }
                        // A method also follows a dot.
                        let is_method = item.kind == Kind::Fn && source.neighbor(index, -1) == ".";
                        is_method || owners.iter().any(|owner| qualifies(source, index, place, owner))
                    })?,
                );
            }
            Ok(found)
        })
    }

    /// The tests that reach code which names a constant whose value a `const fn` can have made
    /// in the compiler, where coverage does not see it run.
    pub fn named_in_constants(&self, of: &Placed) -> Reached
    {
        self.follow(&format!("compiled {}", of_item(of)), || {
            let words = BTreeSet::from([of.item.name.clone()]);
            let owners = of.item.owner_name().map(|owner| self.with_aliases(owner)).transpose()?;
            let mut found = TestSet::default();
            for (path, text) in self
                .old
                .saying(&words)
                .into_iter()
                .filter(|(path, _)| self.old.can_see(path, &of.path))
            {
                let source = self.old.cache.parse(path, text)?;
                let is_used = |index: &usize| {
                    let before = source.neighbor(*index, -1);
                    let qualified = before == ":" && source.neighbor(*index, -2) == ":";
                    let item = source.tokens.get(*index).and_then(|token| source.item_at(token.range.start));
                    // `Other::new` is not `Type::new`.
                    let is_of_type = |owners: &BTreeSet<String>| {
                        let is_of = |item| owners.iter().any(|owner| qualifies(&source, *index, item, owner));
                        before == "." || item.is_some_and(is_of)
                    };
                    !is_definition(&source, *index)
                        && (qualified || source.neighbor(*index, 1) == "(")
                        && owners.as_ref().is_none_or(is_of_type)
                };
                for index in source.mentions(&of.item.name).filter(is_used) {
                    let Some(at) = source.tokens.get(index).map(|token| token.range.start) else {
                        continue;
                    };
                    let Some(item) = source.item_at(at).filter(|item| item.kind != Kind::Import) else {
                        continue;
                    };
                    if item.kind != Kind::Fn {
                        found.extend(&self.place(path, &source, at)?);
                        continue;
                    }
                    if item.is_const {
                        found.extend(&self.named_in_constants(&Placed {
                            path: path.clone(),
                            item: item.clone(),
                        })?);
                    }
                    if source.is_in_constant(item, index) || source.is_in_length(index) {
                        found.extend(&self.reached(path, at)?);
                    }
                }
            }
            Ok(found)
        })
    }

    /// The tests that a macro's definition, or a call of one in item position, can matter to:
    /// those that ran code written in it, and those that reach what it defines.
    pub fn expanded(&self, of: &Placed) -> Reached
    {
        self.follow(&format!("macro {}", of_item(of)), || {
            let mut parts = vec![of.clone()];
            let is_call = of.item.kind == Kind::MacroCall;
            if is_call {
                parts.extend(self.old.find(Kind::Macro, &of.item.name));
            }
            let mut found = if is_call { TestSet::default() } else { self.named(of)? };
            let (mut ran_somewhere, mut defines) = (false, false);
            for part in &parts {
                if let Some(ran) = self.recording.ran_in(&self.old, &part.path, &part.item)? {
                    found.extend(&ran);
                    ran_somewhere = true;
                }
            }
            for part in &parts {
                let source = self.old.source(&part.path)?;
                // The code of its functions was seen running.
                for name in defined_names(&source, part.item.code, !ran_somewhere) {
                    found.extend(&self.at_mentions(&name, &part.path, false, |_, _, _, item| item.code != part.item.code)?);
                    defines = true;
                }
            }
            if is_call && !ran_somewhere && !defines {
                Err(format!("{}: what it expands to is not known", describe(of)))
            } else {
                Ok(found)
            }
        })
    }

    /// A name and its other names: aliases of a type, and imports as another name, also of each
    /// other.
    pub fn with_aliases(&self, name: &str) -> Result<BTreeSet<String>, String>
    {
        if let Some(known) = self.aliases.borrow().get(name) {
            return Ok(known.clone());
        }
        let (mut names, mut waiting) = (BTreeSet::from([name.to_owned()]), vec![name.to_owned()]);
        while let Some(next) = waiting.pop() {
            for alias in self.aliases_of(&next)? {
                if names.insert(alias.clone()) {
                    waiting.push(alias);
                }
            }
        }
        self.aliases.borrow_mut().insert(name.to_owned(), names.clone());
        Ok(names)
    }

    fn aliases_of(&self, name: &str) -> Result<BTreeSet<String>, String>
    {
        let mut names = BTreeSet::new();
        for (path, text) in self.old.saying(&BTreeSet::from([name.to_owned()])) {
            let source = self.old.cache.parse(path, text)?;
            let renamed = source
                .uses
                .iter()
                .filter(|binding| binding.name != "_" && last_part(&binding.path) == name);
            names.extend(renamed.map(|binding| binding.name.clone()));
            let mentions = |item: &&Item| {
                source
                    .tokens_in(item.code)
                    .iter()
                    .any(|token| source.text(token.range) == name)
            };
            let aliases = source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Alias && item.owner.is_none());
            // Only `type New = Name<...>`: a longer type is another one.
            let direct = |item: &&Item| {
                let words = source.spaced(item.code);
                words.split_once("= ").is_some_and(|(_, is)| {
                    is.split(" <").next().is_some_and(|path| {
                        last_part(&path.replace(' ', "")) == name || path.trim_end_matches(" ;").ends_with(name)
                    })
                })
            };
            names.extend(aliases.filter(mentions).filter(direct).map(|item| item.name.clone()));
        }
        Ok(names)
    }

    /// The tests that reach a string of ferros-tests that says `name`, such as a fixture's; `None`
    /// when no string does.
    pub fn quoted(&self, name: &str) -> Result<Option<TestSet>, String>
    {
        let words = BTreeSet::from([name.to_owned()]);
        let mut found: Option<TestSet> = None;
        for (path, text) in self
            .old
            .saying(&words)
            .into_iter()
            .filter(|(path, _)| path.starts_with("crates/ferros-tests/"))
        {
            let source = self.old.cache.parse(path, text)?;
            let quotes = |text: &str| text.starts_with(['"', 'r']) && text.contains(name);
            for token in source
                .tokens
                .iter()
                .filter(|token| !token.ident && quotes(source.text(token.range)))
            {
                found
                    .get_or_insert_default()
                    .extend(&self.place(path, &source, token.range.start)?);
            }
        }
        Ok(found)
    }

    // ---- Words that now mean something else ----

    /// The tests that reach code which says the name of a new or removed item, in a place that
    /// may see it.
    pub fn in_scope(&self, name: &str, of: &Placed) -> Reached
    {
        let words = BTreeSet::from([name.to_owned()]);
        let mut found = TestSet::default();
        for (path, text) in self
            .old
            .saying(&words)
            .into_iter()
            .filter(|(path, _)| self.old.is_in_scope(path, of))
        {
            let source = self.old.cache.parse(path, text)?;
            for index in source.mentions(name) {
                let Some(at) = source.tokens.get(index).map(|token| token.range.start) else {
                    continue;
                };
                let Some(item) = source.item_at(at).filter(|item| item.kind != Kind::Import) else {
                    continue;
                };
                // After a dot it is a field or method.
                if !is_definition(&source, index) && source.neighbor(index, -1) != "." && item.name != name {
                    found.extend(&self.place(path, &source, at)?);
                }
            }
        }
        Ok(found)
    }

    /// The tests that reach a call which a new method or constant can take over. `beyond`: only
    /// calls outside this module, which could not see it before.
    pub fn shadowed(&self, new: &Placed, beyond: Option<&str>) -> Reached
    {
        let item = &new.item;
        // What an impl sets for its trait is also read through the trait: `P::LIMIT`.
        let through_trait = item.in_trait() || (item.kind != Kind::Fn && item.of_trait().is_some());
        let owner = item.owner_name().filter(|_| !through_trait);
        let owners = owner.map(|owner| self.with_aliases(owner)).transpose()?;
        let imported = item
            .of_trait()
            .filter(|of_trait| !through_trait && !PRELUDE_TRAITS.contains(of_trait));
        let private = item.of_trait().is_none() && !item.in_trait() && !item.public;
        let words = BTreeSet::from([item.name.clone()]);
        let mut calls = TestSet::default();
        for (path, text) in self.old.saying(&words) {
            let sees = beyond.is_none_or(|module| !is_within(path, module))
                && self.old.can_see(path, &new.path)
                && imported.is_none_or(|of_trait| self.old.cache.has_word(text, of_trait))
                && (!private
                    || crate::sources::package(path).map(|(name, _)| name)
                        == crate::sources::package(&new.path).map(|(name, _)| name));
            if !sees {
                continue;
            }
            let source = self.old.cache.parse(path, text)?;
            for index in source.mentions(&item.name) {
                let Some(at) = source.tokens.get(index).map(|token| token.range.start) else {
                    continue;
                };
                let Some(place) = source.item_at(at).filter(|item| item.kind != Kind::Import) else {
                    continue;
                };
                let is_call = item.kind == Kind::Fn && source.neighbor(index, -1) == ".";
                if is_call
                    || owners.as_ref().map_or_else(
                        || source.neighbor(index, -1) == ":",
                        |owners| owners.iter().any(|owner| qualifies(&source, index, place, owner)),
                    )
                {
                    calls.extend(&self.place(path, &source, at)?);
                }
            }
        }
        let Some(owner) = owner.filter(|_| item.takes_self && !calls.is_empty()) else {
            return Ok(calls);
        };
        if self.old.types(owner, &new.path).is_empty() {
            return Ok(calls);
        }
        // It is called on a value of the type, so there was one.
        let built = self.built(owner, &new.path)?;
        let mut both = TestSet::default();
        calls
            .iter()
            .filter(|test| built.contains(*test))
            .for_each(|test| both.insert(test));
        Ok(both)
    }
}

/// What takes its type from how its result is used.
const INFERRING: &[&str] = &[
    "parse",
    "into",
    "try_into",
    "collect",
    "default",
    "unwrap_or_default",
    "sum",
    "product",
    "from_str",
    "from_slice",
    "from_value",
    "from_reader",
    "deserialize",
    "read_unaligned",
    "transmute",
    "zeroed",
];

/// Those of [`INFERRING`] that can fail with one type and not with another.
const FALLIBLE: &[&str] = &[
    "parse",
    "try_into",
    "from_str",
    "from_slice",
    "from_value",
    "from_reader",
    "deserialize",
];

/// The first place in a function that can fail by a type it gets from what comes after it.
/// `own`: functions of the workspace that are generic over what they read.
pub fn first_fallible(source: &Source, item: &Item, own: &BTreeSet<String>) -> Option<u32>
{
    let from = source.tokens.partition_point(|token| token.range.start < item.code.start);
    let mut tokens = source.tokens_in(item.code).iter().zip(from..);
    let is_one = |(token, index): &(&Token, usize)| {
        let word = source.text(token.range);
        (FALLIBLE.contains(&word) || own.contains(word))
            && source.neighbor(*index, 1) == "("
            && source.neighbor(*index, -1) != "fn"
    };
    tokens.find(is_one).map(|(token, _)| token.range.start)
}

/// Whether a function says a word whose result can have a type from elsewhere in it.
pub fn infers(source: &Source, item: &Item) -> bool
{
    let from = source.tokens.partition_point(|token| token.range.start < item.code.start);
    let mut tokens = source.tokens_in(item.code).iter().zip(from..);
    tokens.any(|(token, index)| INFERRING.contains(&source.text(token.range)) && source.neighbor(index, 1) == "(")
}

/// Whether a path of an import starts in this workspace.
pub fn is_ours(path: &str) -> bool
{
    let root = path.split("::").next().unwrap_or_default();
    matches!(root, "crate" | "self" | "super") || root.starts_with("ferros")
}

/// Whether a source is of a module or one below it.
pub fn is_within(path: &str, module: &str) -> bool
{
    let inner = module_path(path);
    inner == module || inner.strip_prefix(module).is_some_and(|rest| rest.starts_with('/'))
}

pub fn union(sets: impl Iterator<Item = Reached>) -> Reached
{
    let mut all = TestSet::default();
    for set in sets {
        all.extend(&set?);
    }
    Ok(all)
}

/// Whether the name at a token is qualified with `owner`, or with `Self` in one of its impls.
pub fn qualifies(source: &Source, index: usize, item: &Item, owner: &str) -> bool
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

/// The names that tokens which are not parsed as items define, functions if asked.
pub fn defined_names(source: &Source, range: Range, functions: bool) -> BTreeSet<String>
{
    let mut names = BTreeSet::new();
    let mut previous = "";
    for token in source.tokens_in(range) {
        let word = source.text(token.range);
        let defines = matches!(previous, "static" | "const" | "struct" | "enum" | "type") || (functions && previous == "fn");
        if token.ident && word != "fn" && defines {
            names.insert(word.to_owned());
        }
        previous = word;
    }
    names
}

/// Whether the token is the name an item defines.
fn is_definition(source: &Source, index: usize) -> bool
{
    let before = |by: isize| source.neighbor(index, -by);
    match before(1) {
        "fn" | "static" | "type" | "struct" | "enum" | "union" | "trait" => true,
        // Not `*const Type` or `&raw const PLACE`.
        "const" => !matches!(before(2), "*" | "raw"),
        "mut" => before(2) == "static",
        "!" => before(2) == "macro_rules",
        _ => false,
    }
}

/// The last name of a path.
pub fn last_part(path: &str) -> &str
{
    path.rsplit("::").next().unwrap_or(path)
}
