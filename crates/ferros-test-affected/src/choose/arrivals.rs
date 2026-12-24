//! What a new or removed item can matter to: unchanged code that says its name and meant, or now
//! means, something else.

use super::{Choice, Chooser};
use crate::map::TestSet;
use crate::names::{Reached, defined_names, union};
use crate::sources::{Placed, Workspace};
use crate::syntax::{Item, Kind};

impl Chooser<'_>
{
    pub(super) fn removed(&self, before: &Placed) -> Reached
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

    pub(super) fn added(&self, after: &Placed, choice: &mut Choice) -> Reached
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
}
