//! Render coroutine state machines: the values of `async fn`s and `async` blocks.
//!
//! rustc describes a coroutine as a Rust enum (`{async_fn_env#0}`, `{async_block_env#2}`)
//! whose variants are named by their index (`0`, `1`, ...) and whose payload structs are
//! named after the state: `Unresumed` (holding the captured upvars), `Returned`,
//! `Panicked`, and `Suspend0`, `Suspend1`, ... (one per `.await`, holding the locals live
//! across it, the awaited future as `__awaitee`, and the upvars). This module renders the
//! state by name with the fields that are live in it, instead of the raw discriminant.

use std::sync::Arc;

use super::PrettyPrinter;
use super::enums::{VariantPayload, active_variant};
use crate::values::format::{ValueFormatter, ValueView};
use crate::values::tree::{self, Children};
use crate::values::types::{RustEnum, Type, TypeId, TypeKind, TypeTable, Variant};

/// The suffix of a coroutine's payload struct for the state before its first poll.
const UNRESUMED: &str = "Unresumed";

/// The segments rustc names a coroutine type's environment with, by coroutine kind, as in
/// `crate::f::{async_fn_env#0}`. The resume function's symbol calls the same coroutine
/// `crate::f::{closure#0}`.
static ENV_KINDS: [&str; 6] = [
    "async_fn_env",
    "async_block_env",
    "async_closure_env",
    "async_gen_fn_env",
    "async_gen_block_env",
    "coroutine_env",
];

/// The state a coroutine is in: the payload struct name of its active variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::values) enum State
{
    /// Created but not polled yet: holds its captured upvars.
    Unresumed,
    /// Finished: its upvars and locals are gone.
    Returned,
    /// A poll panicked: its upvars and locals are gone.
    Panicked,
    /// Suspended at its `n`th `.await` (or `yield`), counted from zero.
    Suspend(u32),
}

impl State
{
    fn parse(name: &str) -> Option<Self>
    {
        match name {
            UNRESUMED => Some(Self::Unresumed),
            "Returned" => Some(Self::Returned),
            "Panicked" => Some(Self::Panicked),
            _ => {
                let index = name.strip_prefix("Suspend")?;
                if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                index.parse().ok().map(Self::Suspend)
            }
        }
    }

    /// Whether the state holds live fields: upvars before the first poll, and locals and
    /// upvars at a suspension point. A finished or panicked coroutine's payload still
    /// describes the upvars, but their bytes are no longer meaningful.
    const fn is_live(self) -> bool
    {
        matches!(self, Self::Unresumed | Self::Suspend(_))
    }
}

/// The state `variant` of the coroutine named `enum_name` stands for, and its payload
/// struct, or `None` when the variant is not a coroutine state.
pub(in crate::values) fn coroutine_state<'v>(
    variant: &'v Variant,
    enum_name: &str,
    types: &TypeTable,
) -> Option<(State, VariantPayload<'v>)>
{
    let [member] = variant.members.as_slice() else {
        return None;
    };
    let ty = types.get(member.ty?)?;
    if ty.declaration || !matches!(ty.kind, TypeKind::Struct(_)) {
        return None;
    }
    let state = State::parse(ty.name.as_deref()?.strip_prefix(enum_name)?.strip_prefix("::")?)?;
    Some((state, VariantPayload::new(member, ty)))
}

/// Whether `layout`, the enum named `enum_name`, is a coroutine: every variant is a state,
/// and one is `Unresumed`.
fn is_coroutine(layout: &RustEnum, enum_name: &str, types: &TypeTable) -> bool
{
    layout.discriminant.is_some()
        && layout
            .variants
            .iter()
            .all(|variant| coroutine_state(variant, enum_name, types).is_some())
        && layout
            .variants
            .iter()
            .any(|variant| coroutine_state(variant, enum_name, types).is_some_and(|(state, _)| state == State::Unresumed))
}

/// The coroutine type whose resume function `function`, a demangled symbol
/// (`crate::f::{closure#0}`), is: `crate::f::{async_fn_env#0}` or another [`ENV_KINDS`]
/// spelling that names a coroutine in `types`.
pub(super) fn coroutine_for_resume(function: &str, types: &TypeTable) -> Option<TypeId>
{
    let (parent, closure) = function.rsplit_once("::")?;
    let index = closure.strip_prefix("{closure#")?.strip_suffix('}')?;
    if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    ENV_KINDS.iter().find_map(|kind| {
        let name = format!("{parent}::{{{kind}#{index}}}");
        let id = types.type_named(&name)?;
        let ty = types.get(id)?;
        let TypeKind::Enum(layout) = &ty.kind else {
            return None;
        };
        is_coroutine(layout, &name, types).then_some(id)
    })
}

/// The coroutine `value` is in and that state's payload, when `value` is a coroutine.
fn active_state<'t>(
    value: ValueView<'_>,
    ty: &'t Type,
    formatter: &ValueFormatter<'_>,
) -> Option<Result<(State, VariantPayload<'t>), String>>
{
    let TypeKind::Enum(layout) = &ty.kind else {
        return None;
    };
    let name = ty.name.as_deref()?;
    let types = formatter.types();
    let variant = match active_variant(value, layout, types, formatter.endian()) {
        Ok(variant) => variant,
        Err(error) => return Some(Err(format!("coroutine state: {error}"))),
    };
    Some(coroutine_state(variant, name, types).ok_or_else(|| "coroutine state unknown".to_owned()))
}

pub(super) struct CoroutinePrinter;

impl PrettyPrinter for CoroutinePrinter
{
    fn matches(&self, ty: &Type, types: &TypeTable) -> bool
    {
        let (TypeKind::Enum(layout), Some(name)) = (&ty.kind, ty.name.as_deref()) else {
            return false;
        };
        is_coroutine(layout, name, types)
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let Some(ty) = formatter.types().get(value.ty) else {
            return formatter.unavailable("coroutine type unknown");
        };
        let (state, payload) = match active_state(value, &ty, formatter) {
            Some(Ok(active)) => active,
            Some(Err(reason)) => return formatter.unavailable(reason),
            None => return formatter.unavailable("coroutine layout unknown"),
        };
        let name = payload.name().unwrap_or("?").to_owned();
        if !state.is_live() || payload.fields().is_empty() {
            return name;
        }
        let Some(payload_view) = value.member(payload.member, formatter.types()) else {
            return formatter.unavailable("coroutine state layout or bytes unknown");
        };
        formatter.format_members(payload_view, payload.fields(), Some(&name))
    }

    // The live state's fields, at the offsets `format` reads them from.
    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let ty: Arc<Type> = formatter.types().get(value.ty)?;
        let (state, payload) = active_state(value, &ty, formatter)?.ok()?;
        if !state.is_live() {
            return None;
        }
        let place = tree::place_of(value);
        Children::fields(tree::fields(
            &place,
            payload.fields(),
            payload.member.offset?,
            formatter.types(),
        ))
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn parses_every_state_name()
    {
        assert_eq!(State::parse("Unresumed"), Some(State::Unresumed));
        assert_eq!(State::parse("Returned"), Some(State::Returned));
        assert_eq!(State::parse("Panicked"), Some(State::Panicked));
        assert_eq!(State::parse("Suspend0"), Some(State::Suspend(0)));
        assert_eq!(State::parse("Suspend12"), Some(State::Suspend(12)));
        assert_eq!(State::parse("Suspend"), None);
        assert_eq!(State::parse("Suspend-1"), None);
        assert_eq!(State::parse("Some"), None);
    }

    #[test]
    fn only_unresumed_and_suspended_states_are_live()
    {
        assert!(State::Unresumed.is_live());
        assert!(State::Suspend(3).is_live());
        assert!(!State::Returned.is_live());
        assert!(!State::Panicked.is_live());
    }
}
