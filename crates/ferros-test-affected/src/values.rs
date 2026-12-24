//! From a type to the places that build a value of it.
//!
//! Nothing about a type shows without a value: not its fields, its derives, its `Drop`. So a
//! change to a type matters only to the tests that reached one of these places.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use crate::map::TestSet;
use crate::names::{Names, Reached, describe, infers, is_ours, last_part, of_item, qualifies, union};
use crate::sources::Placed;
use crate::syntax::{Item, Kind, Range, Shape, Source, Token};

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

/// By derive, the functions outside the workspace that build a value with it, of whatever type
/// is asked for, and the bounds of the workspace's own functions that can.
const BUILDING: &[(&str, &[&str], &[&str])] = &[
    (
        "Default",
        &["default", "unwrap_or_default", "or_default", "take"],
        &["Default"],
    ),
    (
        "Deserialize",
        &[
            "Deserialize",
            "deserialize",
            "from_str",
            "from_value",
            "from_slice",
            "from_reader",
        ],
        &["Deserialize", "DeserializeOwned"],
    ),
];

/// The same for any other derive, of which clap's are used, and for raw memory.
const BUILDING_OTHERWISE: (&[&str], &[&str]) = (
    &[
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
        // What clap makes of a type without a value of it.
        "command",
        "command_for_update",
        "augment_args",
        "augment_subcommands",
        "value_variants",
        "to_possible_value",
    ],
    &["Parser", "Args", "Subcommand", "CommandFactory", "ValueEnum"],
);

/// Words that say something about a type without a value of it.
const MEASURING: &[&str] = &[
    "size_of",
    "size_of_val",
    "align_of",
    "align_of_val",
    "offset_of",
    "type_name",
    "needs_drop",
    "TypeId",
    "MaybeUninit",
    "Layout",
];

/// What gives a value its type where it is built without a word for the type.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Hint
{
    Type(String),
    Field(String),
    /// A function, whether it is one of a type or trait, and that type's name.
    Function(String, bool, Option<String>),
}

impl Hint
{
    fn name(&self) -> &str
    {
        match self {
            Self::Type(name) | Self::Field(name) | Self::Function(name, ..) => name,
        }
    }

    /// Whether the token says this.
    fn fits(&self, source: &Source, index: usize, item: &Item) -> bool
    {
        if source.neighbor(index, 0) != self.name() {
            return false;
        }
        let (before, after) = (source.neighbor(index, -1), source.neighbor(index, 1));
        match self {
            Self::Type(_) => true,
            // `value.field`, `field: value`, or `field` alone in a literal.
            Self::Field(_) => before == "." || after == ":" || (matches!(before, "{" | ",") && matches!(after, "}" | ",")),
            Self::Function(_, false, _) => before != "." && matches!(after, "(" | ":" | ")" | ","),
            Self::Function(_, true, owner) => {
                before == "."
                    || owner
                        .as_ref()
                        .map_or(before == ":", |owner| qualifies(source, index, item, owner))
            }
        }
    }
}

/// Whether a word of [`MEASURING`] is used as such, and is not a field or a type of ours.
fn is_measure(source: &Source, at: usize) -> bool
{
    let path = source.neighbor(at, 1) == ":" && source.neighbor(at, 2) == ":";
    match source.neighbor(at, 0) {
        "TypeId" => path && source.neighbor(at, 3) == "of",
        "MaybeUninit" | "Layout" => path || source.neighbor(at, 1) == "<",
        _ => !matches!(source.neighbor(at, -1), "." | "fn") && (path || matches!(source.neighbor(at, 1), "(" | "!")),
    }
}

/// The function whose `::<...>` a token is in, as in `read::<Type>`.
fn given_to(source: &Source, index: usize) -> Option<&str>
{
    const FARTHEST: usize = 24;
    let from = index.saturating_sub(FARTHEST);
    let ends = |at: usize| matches!(source.neighbor(at, 0), ";" | "{" | "}" | ")");
    (from..index)
        .rev()
        .take_while(|at| !ends(*at))
        .find(|at| source.neighbor(*at, 0) == "<" && source.neighbor(*at, -1) == ":" && source.neighbor(*at, -2) == ":")
        .map(|at| source.neighbor(at, -3))
}

impl Names<'_>
{
    /// The tests that reach a place which builds a value of the type `name`, as `path` means
    /// it. Nothing about a type shows without a value.
    pub fn built(&self, name: &str, path: &str) -> Reached
    {
        let types = self.old.types(name, path);
        if types.is_empty() {
            return Err(format!("the type {name} is not in the workspace"));
        }
        union(
            types
                .iter()
                .flat_map(|of| [self.written(of, None, false), self.unwritten(of)]),
        )
    }

    /// The tests that reach a place which writes out a value of a type, or of one of its
    /// variants `only`. `retyped`: a part has another type now, which what comes before the
    /// value in the same function may take from it.
    pub fn written(&self, of: &Placed, only: Option<&BTreeSet<String>>, retyped: bool) -> Reached
    {
        let variants_key = only.map_or_default(|only| only.iter().cloned().collect::<Vec<_>>().join("|"));
        self.follow(&format!("written {} {variants_key} {retyped}", of_item(of)), || {
            let Some(shape) = &of.item.shape else {
                return Err(describe(of));
            };
            let is_wanted = |variant: &&str| only.is_none_or(|only| only.contains(*variant));
            let variants: BTreeSet<&str> = shape
                .parts
                .iter()
                .map(|(name, _)| name.as_str())
                .filter(|_| shape.is_enum)
                .filter(is_wanted)
                .collect();
            let names = self.with_aliases(&of.item.name)?;
            let mut found = TestSet::default();
            for (name, text) in &shape.parts {
                if (!shape.is_enum || is_wanted(&name.as_str()))
                    && let Some((_, from)) = text.split_once("# [ from ] ")
                {
                    found.extend(&self.converted(of, from)?);
                }
            }
            // A file can name a variant without its type.
            let said = names
                .iter()
                .cloned()
                .chain(variants.iter().map(ToString::to_string))
                .collect();
            for (path, text) in self.old.saying(&said) {
                if !self.old.can_see(path, &of.path) {
                    continue;
                }
                let source = self.old.cache.parse(path, text)?;
                // By an import of this file, or of a module around it that this one imports all of.
                let mut uses = source.uses.clone();
                if uses.iter().any(|binding| binding.name == "*" && is_ours(&binding.path)) {
                    for around in self.old.around(path) {
                        uses.extend(self.old.source(&around)?.uses.iter().cloned());
                    }
                }
                let imported = |variant: &str| {
                    uses.iter().any(|binding| {
                        let mut parts = binding.path.rsplit("::");
                        let last = parts.next();
                        parts.next().is_some_and(|of| names.contains(of))
                            && (last == Some("*") || last == Some(variant) || binding.name == variant)
                    })
                };
                let is_type = |range: Range| {
                    let word = source.text(range);
                    if word == "Self" {
                        return source
                            .item_at(range.start)
                            .and_then(Item::owner_name)
                            .is_some_and(|owner| names.contains(owner));
                    }
                    let index = source.tokens.partition_point(|token| token.range.start < range.start);
                    names.contains(word) && self.old.can_mean(path, &source, index, word, &of.path)
                };
                for place in &source.expressions {
                    let is_variant = || {
                        let word = source.text(place.name);
                        variants.contains(word) && place.qualifier.map_or_else(|| imported(word), is_type)
                    };
                    if (!shape.is_enum && is_type(place.name)) || is_variant() {
                        found.extend(&self.place(path, &source, place.name.start)?);
                        let around = source.item_at(place.name.start).filter(|_| retyped);
                        if let Some(item) = around.filter(|item| item.kind == Kind::Fn && infers(&source, item)) {
                            found.extend(&self.reached(path, item.code.start)?);
                        }
                    }
                }
            }
            Ok(found)
        })
    }

    /// The tests that can have a value which thiserror's `#[from]` made of one of the type that
    /// the tokens `from` start with: whoever had that one, or, when it is of another crate, whoever
    /// entered a function that names the error and has a `?`.
    fn converted(&self, of: &Placed, from: &str) -> Reached
    {
        let path: String = from.split([')', '}', ',', '<']).next().unwrap_or_default().replace(' ', "");
        let root = path.split("::").next().unwrap_or_default();
        let source = self.old.source(&of.path)?;
        let import = source.uses.iter().find(|binding| binding.name == root);
        let full = import.map_or(&path, |binding| &binding.path);
        let is_foreign = full.contains("::") && !is_ours(full);
        let types = self.old.types(last_part(&path), &of.path);
        if !is_foreign && !types.is_empty() {
            return union(
                types
                    .iter()
                    .flat_map(|of| [self.written(of, None, false), self.unwritten(of)]),
            );
        }
        let mut names = self.with_aliases(&of.item.name)?;
        for (path, text) in self.old.saying(&names.clone()) {
            let source = self.old.cache.parse(path, text)?;
            let says = |item: &&Item| {
                let mut words = source.tokens_in(item.code).iter().map(|token| source.text(token.range));
                item.kind == Kind::Alias && item.owner.is_none() && words.any(|word| names.contains(word))
            };
            // `type Result<T> = std::result::Result<T, Error>`
            let aliases: Vec<String> = source.items.iter().filter(says).map(|item| item.name.clone()).collect();
            for alias in aliases {
                names.extend(self.with_aliases(&alias)?);
            }
        }
        let mut found = TestSet::default();
        for (path, text) in self.old.saying(&names) {
            if !self.old.can_see(path, &of.path) {
                continue;
            }
            let source = self.old.cache.parse(path, text)?;
            for item in source.items.iter().filter(|item| item.kind == Kind::Fn) {
                // Also in its body, where a closure can return the error.
                let tokens = source.tokens_in(item.code);
                let names_it = tokens.iter().any(|token| names.contains(source.text(token.range)));
                let converts = |token: &Token| matches!(source.text(token.range), "?" | "from" | "into");
                if names_it && tokens.iter().any(converts) {
                    found.extend(&self.reached(path, item.code.start)?);
                }
            }
        }
        Ok(found)
    }

    /// The tests that reach a place where a value of a type can come into being without being
    /// written out: a derive builds it, or it is read from raw memory.
    ///
    /// Somebody asks for such a value with a word that builds one of any type, such as
    /// `default` or `from_str`, and it gets its type from something the same function says: the
    /// type's name, a field that holds it, or a function that takes or returns it. Or it is
    /// part of a bigger value that comes into being this way.
    pub fn unwritten(&self, of: &Placed) -> Reached
    {
        self.follow(&format!("unwritten {}", of_item(of)), || {
            let Some(shape) = &of.item.shape else {
                return Err(describe(of));
            };
            let raw = shape.is_union || of.item.attributes.iter().any(|text| text.starts_with("# [ repr"));
            let builders = |shape: &Shape| -> BTreeSet<String> {
                shape
                    .derives
                    .iter()
                    .filter(|name| !OBSERVING_DERIVES.contains(&name.as_str()))
                    .map(|name| {
                        // The others work together: clap's `Args` is in a `Subcommand` in a `Parser`.
                        let is_known = BUILDING.iter().any(|(derive, _, _)| derive == name);
                        if is_known { name.clone() } else { String::new() }
                    })
                    .collect()
            };
            let own = builders(shape);
            if own.is_empty() && !raw {
                return Ok(TestSet::default());
            }
            // Memory can be read as the type without a word for it.
            let mut found = if raw { self.type_named(of)? } else { TestSet::default() };
            let mut hints = self.functions_with(of)?;
            hints.extend(self.with_aliases(&of.item.name)?.into_iter().map(Hint::Type));
            for (holder, field) in self.holders(of)? {
                // `#[serde(default)]` asks for a default while the holder is read.
                let says_default = || {
                    let parts = holder.item.shape.iter().flat_map(|shape| &shape.parts);
                    let mut texts = parts.map(|(_, text)| text).chain(&holder.item.attributes);
                    texts.any(|text| text.contains("serde") && text.contains("default"))
                };
                if raw
                    || (own.contains("Default") && says_default())
                    || holder
                        .item
                        .shape
                        .as_ref()
                        .is_some_and(|shape| !own.is_disjoint(&builders(shape)))
                {
                    found.extend(&self.unwritten(&holder)?);
                }
                // A tuple field has only a number: then the type's own name stands for it.
                let is_number = field.starts_with(|letter: char| letter.is_ascii_digit());
                let is_variant = holder.item.shape.as_ref().is_some_and(|shape| shape.is_enum);
                hints.insert(match (is_number, is_variant) {
                    (true, _) => Hint::Type(holder.item.name),
                    (_, true) => Hint::Type(field),
                    _ => Hint::Field(field),
                });
            }
            let mut words = BTreeSet::new();
            for (derive, _, _) in BUILDING {
                if own.contains(*derive) {
                    words.extend(self.building_words(derive)?.iter().cloned());
                }
            }
            if raw || own.contains("") {
                words.extend(self.building_words("")?.iter().cloned());
            }
            found.extend(&self.building(of, &hints, &words)?);
            Ok(found)
        })
    }

    /// The tests that reach one of `words` in a function that also says one of `hints`, or is
    /// one of the type's own and says `Self`.
    fn building(&self, of: &Placed, hints: &BTreeSet<Hint>, words: &BTreeSet<String>) -> Reached
    {
        let names: BTreeSet<String> = hints.iter().map(|hint| hint.name().to_owned()).collect();
        let mut found = TestSet::default();
        for (path, text) in self
            .old
            .saying(&names)
            .into_iter()
            .filter(|(path, _)| self.old.can_see(path, &of.path))
        {
            let source = self.old.cache.parse(path, text)?;
            for item in source
                .items
                .iter()
                .filter(|item| matches!(item.kind, Kind::Fn | Kind::Const | Kind::MacroCall))
            {
                let own = item.owner_name() == Some(&of.item.name);
                let from = source.tokens.partition_point(|token| token.range.start < item.code.start);
                let tokens = source.tokens_in(item.code);
                let hinted = tokens
                    .iter()
                    .zip(from..)
                    .filter(|(token, _)| token.ident)
                    .any(|(token, index)| {
                        let word = source.text(token.range);
                        (own && word == "Self")
                            || (names.contains(word) && hints.iter().any(|hint| hint.fits(&source, index, item)))
                    });
                if !hinted {
                    continue;
                }
                for (token, index) in tokens.iter().zip(from..).filter(|(token, _)| token.ident) {
                    if words.contains(source.text(token.range)) && self.builds(&source, index, of, own) {
                        found.extend(&self.place(path, &source, token.range.start)?);
                    }
                }
            }
        }
        Ok(found)
    }

    /// The tests that reach a place which asks for a type's size, layout or name, itself or
    /// through a function it is given to as `::<Type>`. That takes no value.
    pub fn measured(&self, of: &Placed) -> Reached
    {
        self.follow(&format!("measured {}", of_item(of)), || {
            let mut found = TestSet::default();
            let measuring: RefCell<HashMap<String, bool>> = RefCell::default();
            for name in self.with_aliases(&of.item.name)? {
                found.extend(&self.at_mentions(&name, &of.path, false, |path, source, index, item| {
                    // Few files say one of the words at all.
                    let measures = |path: &str, source: &Source| {
                        *measuring
                            .borrow_mut()
                            .entry(path.to_owned())
                            .or_insert_with(|| MEASURING.iter().any(|word| source.text.contains(word)))
                    };
                    let from = source.tokens.partition_point(|token| token.range.start < item.code.start);
                    let says = |(token, at): (&Token, usize)| {
                        MEASURING.contains(&source.text(token.range)) && is_measure(source, at)
                    };
                    matches!(item.kind, Kind::Fn | Kind::Const | Kind::Macro | Kind::MacroCall)
                        && self.old.can_mean(path, source, index, &name, &of.path)
                        && (measures(path, source) && source.tokens_in(item.code).iter().zip(from..).any(says)
                            || given_to(source, index).is_some_and(|name| {
                                [Kind::Fn, Kind::Type]
                                    .iter()
                                    .any(|kind| !self.old.find(*kind, name).is_empty())
                            }))
                })?);
            }
            for (holder, _) in self.holders(of)? {
                found.extend(&self.measured(&holder)?);
            }
            Ok(found)
        })
    }

    /// Whether a building word is used, and can build the type `of`; `own`: in one of its impls.
    fn builds(&self, source: &Source, index: usize, of: &Placed, own: bool) -> bool
    {
        let (word, before, after) = (
            source.neighbor(index, 0),
            source.neighbor(index, -1),
            source.neighbor(index, 1),
        );
        if before == "." {
            // `Option::take` leaves `None`; `Cell::take` a default value.
            return matches!(after, "(" | ":") && (word != "take" || source.text.contains("Cell"));
        }
        if before != ":" {
            // Not a variable of that name, or the definition of such a function.
            return before != "fn" && (after == "(" || after == ":");
        }
        // `Other::default` builds that type, and `Other::from_str` is not serde's.
        match source.neighbor(index, -3) {
            "Self" => own,
            ">" | "Default" | "Deserialize" => true,
            of_type if !of_type.starts_with(char::is_uppercase) => true,
            of_type => {
                of_type == of.item.name
                    || self.old.find(Kind::Type, of_type).is_empty()
                    || self.builds_a_parameter(of_type, word)
            }
        }
    }

    /// Whether `of_type::name` is generic over a type it can build a value of.
    fn builds_a_parameter(&self, of_type: &str, name: &str) -> bool
    {
        let bounds = || BUILDING.iter().flat_map(|(_, _, bounds)| *bounds).chain(BUILDING_OTHERWISE.1);
        self.old.find(Kind::Fn, name).iter().any(|place| {
            let header = place.item.owner.as_ref().map_or("", |owner| &owner.header);
            let signature = self.old.source(&place.path).map_or_default(|source| {
                let code = source.spaced(place.item.code);
                code.split(" {").next().unwrap_or_default().to_owned()
            });
            let mut words = header.split(' ').chain(signature.split(' '));
            place.item.owner_name() == Some(of_type) && words.any(|word| bounds().any(|bound| word == *bound))
        })
    }

    /// The functions a value of a type can be given to or come from. A method of a value says
    /// nothing about the value's own type: that has to be known before.
    fn functions_with(&self, of: &Placed) -> Result<BTreeSet<Hint>, String>
    {
        let names = self.with_aliases(&of.item.name)?;
        let mut functions = BTreeSet::new();
        for (path, text) in self
            .old
            .saying(&names)
            .into_iter()
            .filter(|(path, _)| self.old.can_see(path, &of.path))
        {
            let source = self.old.cache.parse(path, text)?;
            for item in source.items.iter().filter(|item| item.kind == Kind::Fn && !item.is_test()) {
                let own = item.owner_name() == Some(&of.item.name);
                let signature = source.signature(item);
                let mut words = signature.iter().map(|token| source.text(token.range));
                if words.any(|word| names.contains(word) || (own && word == "Self")) {
                    let owner = item.owner_name().filter(|_| !item.in_trait() && item.of_trait().is_none());
                    functions.insert(Hint::Function(
                        item.name.clone(),
                        item.owner.is_some(),
                        owner.map(str::to_owned),
                    ));
                }
            }
        }
        Ok(functions)
    }

    /// The tests that reach a function which names a type or, in one of its impls, `Self`.
    pub fn type_named(&self, of: &Placed) -> Reached
    {
        let mut found = TestSet::default();
        for name in self.with_aliases(&of.item.name)? {
            found.extend(&self.at_mentions(&name, &of.path, false, |path, source, index, item| {
                let in_function = !matches!(item.kind, Kind::Impl | Kind::Trait | Kind::Type);
                in_function && self.old.can_mean(path, source, index, &name, &of.path)
            })?);
        }
        let words = BTreeSet::from([of.item.name.clone()]);
        for (path, text) in self
            .old
            .saying(&words)
            .into_iter()
            .filter(|(path, _)| self.old.can_see(path, &of.path))
        {
            let source = self.old.cache.parse(path, text)?;
            let says_self = |item: &&Item| {
                source
                    .tokens_in(item.range)
                    .iter()
                    .any(|token| token.ident && source.text(token.range) == "Self")
            };
            let own = source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Fn && item.owner_name() == Some(&of.item.name));
            for item in own.filter(says_self) {
                found.extend(&self.reached(path, item.code.start)?);
            }
        }
        Ok(found)
    }

    /// The fields and variants whose own type says a type's name, and the types they are in.
    fn holders(&self, of: &Placed) -> Result<Vec<(Placed, String)>, String>
    {
        let names = self.with_aliases(&of.item.name)?;
        let mut holders = Vec::new();
        for (path, text) in self
            .old
            .saying(&names)
            .into_iter()
            .filter(|(path, _)| self.old.can_see(path, &of.path))
        {
            for item in &self.old.cache.parse(path, text)?.items {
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

    /// Words that build a value by one derive ("" for the others): the known ones, and the names
    /// of the workspace's own functions that are generic over a type with it.
    pub fn building_words(&self, derive: &str) -> Result<Rc<BTreeSet<String>>, String>
    {
        if let Some(words) = self.building_words.borrow().get(derive) {
            return Ok(Rc::clone(words));
        }
        let known = BUILDING.iter().find(|(name, _, _)| *name == derive);
        let (words, bounds) = known.map_or(BUILDING_OTHERWISE, |(_, words, bounds)| (*words, *bounds));
        let own_words = words;
        let mut words: BTreeSet<String> = words.iter().map(ToString::to_string).collect();
        let bounds: BTreeSet<String> = bounds.iter().map(ToString::to_string).collect();
        for (path, text) in self.old.saying(&bounds) {
            let source = self.old.cache.parse(path, text)?;
            for item in source
                .items
                .iter()
                .filter(|item| item.kind == Kind::Fn && item.of_trait().is_none())
            {
                let signature = source.signature(item);
                let asks =
                    |tokens: &[Token], of: &dyn Fn(&str) -> bool| tokens.iter().any(|token| of(source.text(token.range)));
                // Or the bound is on the `impl` around it.
                let header = item.owner.as_ref().map_or("", |owner| &owner.header);
                let by_header = header.split(' ').any(|word| bounds.contains(word))
                    && asks(source.tokens_in(item.code), &|word| own_words.contains(&word));
                if by_header || asks(signature, &|word| bounds.contains(word)) {
                    words.insert(item.name.clone());
                }
            }
        }
        let words = Rc::new(words);
        self.building_words.borrow_mut().insert(derive.to_owned(), Rc::clone(&words));
        Ok(words)
    }
}
