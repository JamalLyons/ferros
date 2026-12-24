//! What a new, removed or changed import can matter to.

use std::collections::BTreeSet;

use super::{Choice, Chooser};
use crate::map::TestSet;
use crate::names::{Reached, is_ours, is_within, last_part};
use crate::sources::{Placed, Workspace, is_code, module_path};
use crate::std_names::{PRELUDE, TRAIT_METHODS};
use crate::syntax::{Binding, Item, Kind, Source};

impl Chooser<'_>
{
    pub(super) fn imports(&self, path: &str, before: &Source, after: &Source, choice: &mut Choice) -> Result<(), String>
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

/// Every place that says a name, also as a macro's.
fn said<'a>(source: &'a Source, name: &'a str) -> impl Iterator<Item = usize> + 'a
{
    source.mentions(name).chain(source.macro_calls(name))
}
