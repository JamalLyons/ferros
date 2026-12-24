//! Where two versions of a function first differ, as places in the old one.
//!
//! Until control reaches a place that differs, both versions do the same, so only the tests
//! that reached one of these places in the old version can notice the change.

use crate::scopes::{Arm, Nested, Scope, Step};
use crate::syntax::{Range, Source};

/// Compares two function bodies.
pub struct Comparison<'a>
{
    pub old: &'a Source,
    pub new: &'a Source,
    /// Parts of the new source that count as not there.
    pub idle: &'a [Range],
    /// Whether a path, by its names, is an enum variant only the new version has.
    pub is_new_variant: &'a dyn Fn(&[&str]) -> bool,
    /// Byte offsets in the old source.
    pub places: Vec<u32>,
}

impl Comparison<'_>
{
    pub fn scopes(&mut self, old: &Scope, new: &Scope)
    {
        let kept: Vec<&Step> = new.steps.iter().filter(|step| !self.is_idle(step.range.start)).collect();
        for index in 0.. {
            match (old.steps.get(index), kept.get(index).copied()) {
                (None, None) => return,
                (Some(before), Some(after)) if self.same(before.range, after.range) => {}
                (Some(before), Some(after)) if self.same_outside_nested(before, after) => self.nested(before, after),
                // An item is visible in the whole scope, also above it.
                (Some(before), after) if before.is_item || after.is_some_and(|after| after.is_item) => {
                    return self.places.push(old.range.start);
                }
                (None, Some(after)) if after.is_item => return self.places.push(old.range.start),
                (Some(before), _) => return self.places.push(before.range.start),
                // Something new at the end: whoever reached the last statement may reach it.
                (None, Some(_)) => {
                    return self
                        .places
                        .push(old.steps.last().map_or(old.range.start, |last| last.range.start));
                }
            }
        }
    }

    fn is_idle(&self, at: u32) -> bool
    {
        self.idle.iter().any(|range| range.contains(at))
    }

    fn same(&self, old: Range, new: Range) -> bool
    {
        let before = self.old.tokens_in(old).iter().map(|token| self.old.text(token.range));
        let after = self
            .new
            .tokens_in(new)
            .iter()
            .filter(|token| !self.is_idle(token.range.start));
        before.eq(after.map(|token| self.new.text(token.range)))
    }

    fn same_outside_nested(&self, old: &Step, new: &Step) -> bool
    {
        let kinds = old
            .nested
            .iter()
            .map(std::mem::discriminant)
            .eq(new.nested.iter().map(std::mem::discriminant));
        !old.is_item && !new.is_item && kinds && outside(self.old, old, &[]).eq(outside(self.new, new, self.idle))
    }

    fn nested(&mut self, old: &Step, new: &Step)
    {
        for pair in old.nested.iter().zip(&new.nested) {
            match pair {
                (Nested::Scope(old), Nested::Scope(new)) => self.scopes(old, new),
                (Nested::Arms(_, old), Nested::Arms(_, new)) => self.arms(old, new),
                _ => {}
            }
        }
    }

    /// A value an earlier, unchanged arm takes does not see what changed below it.
    fn arms(&mut self, old: &[Arm], new: &[Arm])
    {
        let mut new = new.iter().peekable();
        let mut old = old.iter();
        loop {
            while new.next_if(|arm| self.is_novel(arm)).is_some() {}
            let rest = old.as_slice();
            match (old.next(), new.next()) {
                (Some(before), Some(after)) if self.same(before.pattern, after.pattern) => {
                    self.scopes(&before.body, &after.body);
                }
                // The old arms took every value, so nothing is left for one below them.
                (None, _) => return,
                (Some(_), _) => return self.places.extend(rest.iter().map(|arm| arm.body.range.start)),
            }
        }
    }

    /// Whether the pattern is one path to a new enum variant: no value the old version built
    /// matches it. A constant, also a new one, can equal an old value.
    fn is_novel(&self, arm: &Arm) -> bool
    {
        let mut path = Vec::new();
        let mut tokens = self.new.tokens_in(arm.pattern).iter().peekable();
        while let Some(token) = tokens.next_if(|token| token.ident || self.new.text(token.range) == ":") {
            if token.ident {
                path.push(self.new.text(token.range));
            }
        }
        let alternative = tokens.any(|token| self.new.text(token.range) == "|");
        !alternative && (self.is_new_variant)(&path)
    }
}

/// The words of a step without its nested parts.
fn outside<'a>(source: &'a Source, step: &'a Step, idle: &'a [Range]) -> impl Iterator<Item = &'a str>
{
    source
        .tokens_in(step.range)
        .iter()
        .filter(|token| !idle.iter().any(|range| range.contains(token.range.start)))
        .filter(|token| !step.nested.iter().any(|nested| nested.range().contains(token.range.start)))
        .map(|token| source.text(token.range))
}
