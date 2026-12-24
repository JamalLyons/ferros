//! From a place in the code to the tests that reached it, by the recorded map.

use std::rc::Rc;

use crate::git::Snapshot;
use crate::map::{Map, TestSet};
use crate::scopes::{Nested, Scope, Step};
use crate::sources::{Workspace, module_path};
use crate::syntax::{Item, Kind, Range, Source};

/// A map and the sources it was recorded from.
#[derive(Debug)]
pub struct Recording<'a>
{
    pub map: &'a Map,
    pub sources: &'a Snapshot,
}

/// What identifies an item across versions of its module.
pub fn key(path: &str, item: &Item) -> (String, Kind, String, String)
{
    let mut module = module_path(path).to_owned();
    for name in &item.modules {
        module.push('/');
        module.push_str(name);
    }
    let owner = item.owner.as_ref().map_or_default(|owner| owner.header.clone());
    (module, item.kind, owner, item.name.clone())
}

impl Recording<'_>
{
    /// The tests that reached the statement around a byte offset of a function in `old`, or
    /// `None` when the map does not know the function.
    ///
    /// The map's own version of the function may differ, when it changed since. Then every
    /// test that entered it counts; `only_unchanged` leaves such a function out.
    pub fn reached(
        &self,
        old: &Workspace<'_>,
        path: &str,
        item: &Item,
        at: u32,
        only_unchanged: bool,
    ) -> Result<Option<TestSet>, String>
    {
        let Some(text) = self.sources.get(path) else { return Ok(None) };
        let source = old.source(path)?;
        let recorded = old.cache.parse(path, text)?;
        let is_same = |other: &&Item| other.kind == Kind::Fn && key(path, other) == key(path, item);
        // Several when each has a `cfg` of its own.
        let all: Vec<&Item> = recorded.items.iter().filter(is_same).collect();
        let same_code = |other: &&&Item| recorded.spaced(other.code) == source.spaced(item.code);
        let twin = if Rc::ptr_eq(&source, &recorded) {
            all.iter().find(|other| other.range == item.range)
        } else {
            all.iter().find(same_code)
        };
        let unchanged = twin.is_some();
        if only_unchanged && !unchanged {
            return Ok(None);
        }
        let Some(then) = twin.or_else(|| all.first()).copied() else {
            return Ok(None);
        };
        if !unchanged && all.len() > 1 {
            let mut found: Option<TestSet> = None;
            for (_, entered) in all.iter().filter_map(|other| self.map.regions(path, other.code).next()) {
                found.get_or_insert_default().extend(entered);
            }
            return Ok(found);
        }
        let at = if unchanged {
            // The same token, wherever it was.
            let index = source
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
        // The first region is the signature's, which everyone who calls it enters.
        let Some((_, entered)) = self.map.regions(path, then.code).next() else {
            return Ok(None);
        };
        if at == then.code.start {
            return Ok(Some(entered.clone()));
        }
        let body = old.cache.body(text, &recorded, then).filter(|body| at > body.range.start);
        Ok(Some(body.map_or_else(
            || entered.clone(),
            |body| self.within(path, &recorded, &body, at, entered.clone()),
        )))
    }

    /// The tests that reached the step of `scope` around `at`; `before` reached the scope.
    fn within(&self, path: &str, source: &Source, scope: &Scope, at: u32, mut before: TestSet) -> TestSet
    {
        for (number, step) in scope.steps.iter().enumerate() {
            if at < step.range.start && at > scope.range.start {
                return before;
            }
            // A build without the step, by its `cfg`, goes on after it. An item runs when called.
            let gated = {
                let mut words = source.tokens_in(step.range).iter().map(|token| source.text(token.range));
                words.next() == Some("#") && words.nth(1).is_some_and(|word| word.starts_with("cfg"))
            };
            if let Some(entered) = self.entered(path, step).filter(|_| !step.is_item) {
                if gated && !step.range.contains(at) {
                    before.extend(&entered);
                } else {
                    before = entered;
                }
            }
            if step.range.contains(at) {
                // Whoever got further, inside the step or after it, was here. When the map disagrees,
                // as when a `fork` loses the counts of a part, it cannot tell the inside apart.
                let mut further = TestSet::default();
                for later in scope.steps.iter().skip(number).filter(|later| !later.is_item) {
                    for (_, entered) in self.map.regions(path, later.range) {
                        further.extend(entered);
                    }
                }
                if further.iter().any(|test| !before.contains(test)) {
                    before.extend(&further);
                    return before;
                }
                let mut inner = step.nested.iter().flat_map(Nested::scopes);
                return match inner.find(|scope| scope.range.contains(at)) {
                    Some(inner) if !step.is_item => self.within(path, source, inner, at, before),
                    _ => before,
                };
            }
            if at <= scope.range.start {
                return before;
            }
        }
        if scope.steps.is_empty() {
            let whole = Step {
                range: scope.range,
                nested: Vec::new(),
                is_item: false,
            };
            return self.entered(path, &whole).unwrap_or(before);
        }
        before
    }

    /// The tests that entered a region of the step itself, outside its nested parts, or `None`
    /// when it has no such region. Whoever reached the step entered one of them, since what is
    /// evaluated first is evaluated unconditionally.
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

    /// The tests that entered any region written in an item that is not a function, or `None`
    /// when it has none: the code of a macro.
    pub fn ran_in(&self, old: &Workspace<'_>, path: &str, item: &Item) -> Result<Option<TestSet>, String>
    {
        let Some(text) = self.sources.get(path) else { return Ok(None) };
        let code = old.source(path)?.spaced(item.code);
        let recorded = old.cache.parse(path, text)?;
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
}
