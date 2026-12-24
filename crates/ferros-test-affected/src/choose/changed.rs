//! What a changed item can matter to: a function, a type, a constant, an alias or a macro.

use super::{Choice, Chooser};
use crate::compare::Comparison;
use crate::map::TestSet;
use crate::names::{Reached, describe, first_fallible, is_ours, union};
use crate::scopes::Scope;
use crate::sources::{Placed, module_path};
use crate::std_names::{COMMON_METHODS, PRELUDE};
use crate::syntax::{Item, Kind, Range, Shape, Source};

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

impl Chooser<'_>
{
    pub(super) fn changed(&self, before: &Placed, after: &Placed, choice: &mut Choice) -> Reached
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
