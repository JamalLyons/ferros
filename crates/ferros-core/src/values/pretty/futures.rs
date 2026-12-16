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
use crate::types::SourceLocation;
use crate::values::format::{ValueFormatter, ValueView};
use crate::values::path::Place;
use crate::values::tree::{self, Child, Children};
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

// ---- Async call chains ----
/// The most coroutines [`coroutine_chain`] walks: a bound on malformed or cyclic chains.
const MAX_CHAIN: usize = 256;

/// The most pointers [`coroutine_chain`] follows from one awaited future to the coroutine
/// it holds (`Pin<Box<dyn Future>>`, `&mut F`, ...).
const MAX_INDIRECTION: usize = 8;

/// The name rustc gives an awaited future inside a suspended coroutine's state.
const AWAITEE: &str = "__awaitee";

/// What a field of a suspended coroutine's state holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldRole
{
    /// A local live across the suspension point.
    Local,
    /// A captured upvar (an argument of an `async fn`, a capture of an `async` block): a
    /// field the `Unresumed` state also holds.
    Upvar,
    /// The future the coroutine awaits (`__awaitee`).
    Awaitee,
}

/// One coroutine of a chain of awaited futures, as [`coroutine_chain`] reads it.
pub(crate) struct CoroutineFrame
{
    /// The coroutine's type name (`crate::f::{async_fn_env#0}`).
    pub(crate) type_name: String,
    /// The source function the coroutine runs: see [`coroutine_function`].
    pub(crate) function: String,
    /// The name of its state (`Unresumed`, `Suspend0`, ...).
    pub(crate) state_name: String,
    /// For a suspended coroutine, which suspension point (`n` of `Suspendn`).
    pub(crate) suspend_index: Option<u32>,
    /// Where DWARF declares the state: for a suspended coroutine, the `.await`.
    pub(crate) source: Option<SourceLocation>,
    /// The live fields of the state, in DWARF order, with what each holds. Empty for a
    /// finished or panicked coroutine.
    pub(crate) fields: Vec<(Child, FieldRole)>,
}

/// The chain of coroutines `root` holds, outermost first: `root` itself (through any
/// pointers to it), then the coroutine its `__awaitee` holds, and so on while each is
/// suspended. Empty when `root` holds no coroutine.
pub(crate) fn coroutine_chain(root: Place, formatter: &mut ValueFormatter<'_>) -> Vec<CoroutineFrame>
{
    let mut chain = Vec::new();
    let mut next = Some(root);
    while let Some(place) = next.take()
        && chain.len() < MAX_CHAIN
    {
        let Some(place) = coroutine_place(place, formatter) else {
            break;
        };
        let Some(frame) = coroutine_frame(&place, formatter) else {
            break;
        };
        next = frame
            .fields
            .iter()
            .find(|(_, role)| *role == FieldRole::Awaitee)
            .map(|(child, _)| child.place.clone());
        chain.push(frame);
    }
    chain
}

/// The function a coroutine named `type_name` runs: the `async fn` itself for an
/// `async fn`'s coroutine (`crate::f::{async_fn_env#0}` is `crate::f`), and for any other
/// kind the enclosing function and the coroutine's own segment without `_env`
/// (`crate::main::{async_block_env#1}` is `crate::main::{async_block#1}`). Generic
/// arguments after the segment are kept. A name of no known kind is returned as is.
pub(crate) fn coroutine_function(type_name: &str) -> String
{
    // The innermost coroutine segment: an `async` block inside an `async fn` names both.
    let found = ENV_KINDS
        .iter()
        .filter_map(|kind| Some((type_name.rfind(&format!("::{{{kind}#"))?, *kind)))
        .max_by_key(|&(at, _)| at);
    let Some((at, kind)) = found else {
        return type_name.to_owned();
    };
    let (parent, rest) = type_name.split_at(at);
    let Some(close) = rest.find('}') else {
        return type_name.to_owned();
    };
    let (env, generics) = rest.split_at(close + 1);
    if kind.ends_with("fn_env") {
        format!("{parent}{generics}")
    } else {
        format!("{parent}{}{generics}", env.replacen("_env#", "#", 1))
    }
}

/// `place` when its type is a coroutine, else the coroutine it points to through at most
/// [`MAX_INDIRECTION`] pointers.
fn coroutine_place(mut place: Place, formatter: &mut ValueFormatter<'_>) -> Option<Place>
{
    for _ in 0..=MAX_INDIRECTION {
        let types = formatter.types();
        let id = types.strip_aliases(place.ty);
        let ty = types.get(id)?;
        if let (TypeKind::Enum(layout), Some(name)) = (&ty.kind, ty.name.as_deref())
            && is_coroutine(layout, name, types)
        {
            place.ty = id;
            return Some(place);
        }
        place = tree::children(&place, formatter)?.into_pointee()?;
    }
    None
}

/// The state, source location and live fields of the coroutine at `place`.
fn coroutine_frame(place: &Place, formatter: &mut ValueFormatter<'_>) -> Option<CoroutineFrame>
{
    let ty = formatter.types().get(place.ty)?;
    let TypeKind::Enum(layout) = &ty.kind else {
        return None;
    };
    let type_name = ty.name.clone()?;
    let bytes = tree::load(place, formatter)?;
    let view = ValueView {
        ty: place.ty,
        bytes: &bytes,
        address: tree::address(place),
    };
    let types = formatter.types();
    let variant = active_variant(view, layout, types, formatter.endian()).ok()?;
    let (state, payload) = coroutine_state(variant, &type_name, types)?;
    let state_name = payload.name().unwrap_or("?").to_owned();
    let upvars: Vec<String> = layout
        .variants
        .iter()
        .filter_map(|variant| coroutine_state(variant, &type_name, types))
        .find(|(state, _)| *state == State::Unresumed)
        .map(|(_, unresumed)| unresumed.fields().iter().filter_map(|field| field.name.clone()).collect())
        .unwrap_or_default();
    let suspended = matches!(state, State::Suspend(_));
    let fields = if state.is_live() {
        tree::fields(place, payload.fields(), payload.member.offset?, types)
            .into_iter()
            .map(|child| {
                let role = if suspended && child.name == AWAITEE {
                    FieldRole::Awaitee
                } else if upvars.contains(&child.name) {
                    FieldRole::Upvar
                } else {
                    FieldRole::Local
                };
                (child, role)
            })
            .collect()
    } else {
        Vec::new()
    };
    let suspend_index = match state {
        State::Suspend(index) => Some(index),
        _ => None,
    };
    Some(CoroutineFrame {
        function: coroutine_function(&type_name),
        type_name,
        state_name,
        suspend_index,
        source: variant.source.clone(),
        fields,
    })
}

// ---- Printer ----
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
    fn names_the_function_a_coroutine_runs()
    {
        assert_eq!(coroutine_function("app::leaf::{async_fn_env#0}"), "app::leaf");
        assert_eq!(
            coroutine_function("app::Foo::run::{async_fn_env#0}<u32>"),
            "app::Foo::run<u32>"
        );
        assert_eq!(
            coroutine_function("app::main::{async_block_env#2}"),
            "app::main::{async_block#2}"
        );
        assert_eq!(
            coroutine_function("app::main::{closure#0}::{async_closure_env#0}"),
            "app::main::{closure#0}::{async_closure#0}"
        );
        assert_eq!(
            coroutine_function("app::f::{async_fn_env#0}::{async_block_env#1}"),
            "app::f::{async_fn_env#0}::{async_block#1}"
        );
        assert_eq!(coroutine_function("app::Plain"), "app::Plain");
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
