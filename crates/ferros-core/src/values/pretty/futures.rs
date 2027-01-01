//! Render coroutine state machines: the values of `async fn`s and `async` blocks.
//!
//! rustc describes a coroutine as a Rust enum (`{async_fn_env#0}`, `{async_block_env#2}`)
//! whose variants are named by their index (`0`, `1`, ...) and whose payload structs are
//! named after the state: `Unresumed` (holding the captured upvars), `Returned`,
//! `Panicked`, and `Suspend0`, `Suspend1`, ... (one per `.await`, holding the locals live
//! across it, the awaited future as `__awaitee`, and the upvars). This module renders the
//! state by name with the fields that are live in it, instead of the raw discriminant.
//!
//! # Map of this file
//!
//! - `---- Coroutine states ----`: `CoroutineState`, `coroutine_state`, `is_coroutine`,
//!   `is_coroutine_type`, `resume_function`, `coroutine_for_resume`, `active_state`.
//! - `---- Async call chains ----`: `FieldRole`, `CoroutineFrame`, `coroutine_chain`,
//!   `coroutine_function`, `coroutine_place`, `field_roles`, `coroutine_frame`.
//! - `---- Moved upvars ----`: `moves_upvars`, `survives_move`, `ResumeLayout`,
//!   `resume_layout`.
//! - `---- Printer ----`: `CoroutinePrinter`.
//! - `---- Tests ----`: `mod tests`.

use std::collections::HashSet;
use std::sync::Arc;

use super::PrettyPrinter;
use super::dyn_trait::foreign_pointee;
use super::enums::{VariantPayload, active_variant, variant_for_tag};
use crate::symbols::BinaryImage;
use crate::symbols::functions::find_top;
use crate::types::{Address, SourceLocation};
use crate::values::format::{ValueFormatter, ValueView};
use crate::values::path::Place;
use crate::values::tree::{self, Child, Children};
use crate::values::types::{DieOffset, Member, Receiver, RustEnum, Type, TypeId, TypeKind, TypeTable, Variant};

// ---- Coroutine states ----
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

/// The state a coroutine (the future of an `async fn` or `async` block) is in: the
/// payload struct name of its active variant. [`Display`](std::fmt::Display) prints that
/// name (`Unresumed`, `Suspend0`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CoroutineState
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

impl std::fmt::Display for CoroutineState
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        match self {
            Self::Unresumed => f.write_str(UNRESUMED),
            Self::Returned => f.write_str("Returned"),
            Self::Panicked => f.write_str("Panicked"),
            Self::Suspend(index) => write!(f, "Suspend{index}"),
        }
    }
}

impl CoroutineState
{
    /// Which suspension point a suspended coroutine waits at (`n` of `Suspendn`), counted
    /// from zero in source order; `None` in any other state.
    #[must_use]
    pub const fn suspend_index(self) -> Option<u32>
    {
        match self {
            Self::Suspend(index) => Some(index),
            _ => None,
        }
    }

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
) -> Option<(CoroutineState, VariantPayload<'v>)>
{
    let [member] = variant.members.as_slice() else {
        return None;
    };
    let ty = types.get(member.ty?)?;
    if ty.declaration || !matches!(ty.kind, TypeKind::Struct(_)) {
        return None;
    }
    let state = CoroutineState::parse(ty.name.as_deref()?.strip_prefix(enum_name)?.strip_prefix("::")?)?;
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
        && layout.variants.iter().any(|variant| {
            coroutine_state(variant, enum_name, types).is_some_and(|(state, _)| state == CoroutineState::Unresumed)
        })
}

/// Whether `ty` is a coroutine.
pub(super) fn is_coroutine_type(ty: TypeId, types: &TypeTable) -> bool
{
    let Some(ty) = types.get(ty) else {
        return false;
    };
    match (&ty.kind, ty.name.as_deref()) {
        (TypeKind::Enum(layout), Some(name)) => is_coroutine(layout, name, types),
        _ => false,
    }
}

/// What encloses the coroutine whose resume function `function`, a demangled symbol, could be,
/// and the coroutine's number there (`crate::f` and `0` of `crate::f::{closure#0}`).
pub(super) fn resume_function(function: &str) -> Option<(&str, &str)>
{
    let (parent, closure) = function.rsplit_once("::")?;
    let index = closure.strip_prefix("{closure#")?.strip_suffix('}')?;
    (!index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit())).then_some((parent, index))
}

/// A coroutine type whose resume function `function`, a demangled symbol
/// (`crate::f::{closure#0}`), can be: `crate::f::{async_fn_env#0}` or another [`ENV_KINDS`]
/// spelling that names a coroutine in `types`. Another version of the crate can have one of
/// the same name.
pub(super) fn coroutine_for_resume(function: &str, types: &TypeTable) -> Option<TypeId>
{
    let (parent, index) = resume_function(function)?;
    ENV_KINDS.iter().find_map(|kind| {
        let id = types.type_named(&format!("{parent}::{{{kind}#{index}}}"))?;
        is_coroutine_type(id, types).then_some(id)
    })
}

/// The coroutine `value` is in and that state's payload, when `value` is a coroutine.
fn active_state<'t>(
    value: ValueView<'_>,
    ty: &'t Type,
    formatter: &ValueFormatter<'_>,
) -> Option<Result<(CoroutineState, VariantPayload<'t>), String>>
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

/// The most pointers and wrappers [`coroutine_chain`] steps through from one awaited
/// future to the coroutine it holds (`Pin<Box<dyn Future>>`, `&mut F`,
/// `UnsafeCell<ManuallyDrop<F>>`, ...).
const MAX_INDIRECTION: usize = 16;

/// Standard library wrappers that hold a value inline, with no pointer and nothing to
/// read before it: type path with the `<` its generic arguments open, every field of the
/// struct, and the one that holds the value. A struct of that name with other fields is
/// not followed, and a user struct of one field is never a wrapper: only these types are
/// known to hold the value as is. A type with more than one known layout has a row each.
static TRANSPARENT: [(&str, &[&str], &str); 7] = [
    // `Pin { pointer: P }`: stepped into so a `Pin<Box<dyn Future>>`'s trait object pointer
    // is seen, whose coroutine can be another image's.
    ("core::pin::Pin<", &["pointer"], "pointer"),
    ("core::mem::manually_drop::ManuallyDrop<", &["value"], "value"),
    // Rust 1.94 to 1.99 wrap a `ManuallyDrop`'s value in this tuple struct.
    ("core::mem::maybe_dangling::MaybeDangling<", &["__0"], "__0"),
    ("core::cell::UnsafeCell<", &["value"], "value"),
    // `Cell { value: UnsafeCell<T> }`.
    ("core::cell::Cell<", &["value"], "value"),
    // `RefCell { borrow: Cell<isize>, value: UnsafeCell<T> }`.
    ("core::cell::RefCell<", &["borrow", "value"], "value"),
    // A standard library built with `debug_refcell` records where the borrow was taken.
    ("core::cell::RefCell<", &["borrow", "borrowed_at", "value"], "value"),
];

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
    /// The coroutine itself: its type and where its bytes are.
    pub(crate) place: Place,
    /// The image whose types `place` is typed in, when not the formatter's own: a
    /// coroutine another loaded image defines, reached through a `Box<dyn Future>`.
    pub(crate) image: Option<Arc<BinaryImage>>,
    /// Its state.
    pub(crate) state: CoroutineState,
    /// Where the coroutine is in target memory; `None` when it is in registers.
    pub(crate) address: Option<Address>,
    /// Where DWARF declares the state: for a suspended coroutine, the `.await`.
    pub(crate) source: Option<SourceLocation>,
    /// The live fields of the state, in DWARF order, with what each holds. Empty for a
    /// finished or panicked coroutine.
    pub(crate) fields: Vec<(Child, FieldRole)>,
}

/// The chain of coroutines `root` holds, outermost first: `root` itself (through any
/// pointers and [`TRANSPARENT`] wrappers to it), then the coroutine its `__awaitee`
/// holds, and so on while each is suspended. Empty when `root` holds no coroutine. A
/// coroutine met twice (a pointer cycle) ends the chain. A `dyn Future` whose coroutine
/// another loaded image defines continues the chain in that image's types, and each frame
/// from then on names the image it is typed in.
pub(crate) fn coroutine_chain(root: Place, formatter: &mut ValueFormatter<'_>) -> Vec<CoroutineFrame>
{
    let mut chain = Vec::new();
    // The image the walk reads types in, when not the formatter's own, and the table to
    // put back when the walk ends.
    let mut image: Option<Arc<BinaryImage>> = None;
    let mut previous = None;
    // An inline awaitee at offset 0 shares its parent's address, so a coroutine is its
    // address and type together, in its table.
    let mut visited: HashSet<(Address, *const TypeTable, TypeId)> = HashSet::new();
    let mut next = Some(root);
    while let Some(place) = next.take()
        && chain.len() < MAX_CHAIN
    {
        let Some(found) = find_coroutine(place, formatter) else {
            break;
        };
        let place = found.place;
        if let Some((other, types)) = found.foreign {
            let replaced = formatter.replace_types(types);
            previous.get_or_insert(replaced);
            image = Some(other);
        }
        if let Some(address) = tree::address(&place)
            && !visited.insert((address, std::ptr::from_ref(formatter.types()), place.ty))
        {
            break;
        }
        let Some(mut frame) = coroutine_frame(&place, formatter) else {
            break;
        };
        frame.image.clone_from(&image);
        next = frame
            .fields
            .iter()
            .find(|(_, role)| *role == FieldRole::Awaitee)
            .map(|(child, _)| child.place.clone());
        chain.push(frame);
    }
    if let Some(previous) = previous {
        formatter.restore_types(previous);
    }
    chain
}

/// The function a coroutine named `type_name` runs: the `async fn` itself for an
/// `async fn`'s coroutine (`crate::f::{async_fn_env#0}` is `crate::f`), and for any other
/// kind the enclosing function and the coroutine's own segment without `_env`
/// (`crate::main::{async_block_env#1}` is `crate::main::{async_block#1}`). Generic
/// arguments after the segment are kept, and only a segment outside them counts: in
/// `crate::f::{async_fn_env#0}<crate::g::{async_fn_env#0}>` the coroutine is `f`'s. A
/// name of no known kind is returned as is.
pub(crate) fn coroutine_function(type_name: &str) -> String
{
    let Some((at, kind)) = innermost_env(type_name) else {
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

/// Where the innermost coroutine segment of `type_name` starts, and its kind: an `async`
/// block inside an `async fn` names both.
fn innermost_env(type_name: &str) -> Option<(usize, &'static str)>
{
    ENV_KINDS
        .iter()
        .filter_map(|kind| Some((last_top(type_name, &format!("::{{{kind}#"))?, *kind)))
        .max_by_key(|&(at, _)| at)
}

/// Byte index of the last `needle` in `text` outside brackets.
fn last_top(text: &str, needle: &str) -> Option<usize>
{
    let mut last = None;
    let mut from = 0;
    // Each match starts outside brackets, so the search resumes at depth zero.
    while let Some(at) = text.get(from..).and_then(|rest| find_top(rest, needle)) {
        last = Some(from + at);
        from += at + needle.len();
    }
    last
}

/// `place` when its type is a coroutine, else the coroutine it holds through at most
/// [`MAX_INDIRECTION`] pointers and [`TRANSPARENT`] wrappers, in any order
/// (`Pin<Box<ManuallyDrop<F>>>`, `RefCell<Pin<Box<F>>>`, `UnsafeCell<F>`). Only a coroutine
/// typed in the formatter's own table: see [`coroutine_chain`] for one another image
/// defines.
pub(crate) fn coroutine_place(place: Place, formatter: &mut ValueFormatter<'_>) -> Option<Place>
{
    find_coroutine(place, formatter)
        .filter(|found| found.foreign.is_none())
        .map(|found| found.place)
}

/// A coroutine [`find_coroutine`] found.
struct FoundCoroutine
{
    place: Place,
    /// The image and table `place` is typed in, when a trait object pointer led to another
    /// image than the formatter's types.
    foreign: Option<(Arc<BinaryImage>, Arc<TypeTable>)>,
}

/// [`coroutine_place`], also through a trait object pointer to a value of another image.
/// The formatter reads types in its own table again when this returns.
fn find_coroutine(mut place: Place, formatter: &mut ValueFormatter<'_>) -> Option<FoundCoroutine>
{
    let mut foreign: Option<(Arc<BinaryImage>, Arc<TypeTable>)> = None;
    let mut previous = None;
    let mut found = None;
    for _ in 0..=MAX_INDIRECTION {
        let types = formatter.types();
        let id = types.strip_aliases(place.ty);
        let Some(ty) = types.get(id) else {
            break;
        };
        if let (TypeKind::Enum(layout), Some(name)) = (&ty.kind, ty.name.as_deref())
            && is_coroutine(layout, name, types)
        {
            place.ty = id;
            found = Some(place);
            break;
        }
        // A wrapper's children are those of the value it wraps: for a coroutine its fields,
        // not a pointee, so a wrapper is stepped into before children are listed.
        let next = match wrapped(&place, &ty, types) {
            Some(inner) => Some(inner),
            None => match foreign_pointee(&place, formatter) {
                Some((image, types, inner)) => {
                    let replaced = formatter.replace_types(Arc::clone(&types));
                    previous.get_or_insert(replaced);
                    foreign = Some((image, types));
                    Some(inner)
                }
                None => tree::children(&place, formatter).and_then(Children::into_pointee),
            },
        };
        let Some(next) = next else {
            break;
        };
        place = next;
    }
    if let Some(previous) = previous {
        formatter.restore_types(previous);
    }
    found.map(|place| FoundCoroutine { place, foreign })
}

/// The value `ty`, the type of `place`, holds when it is one of the [`TRANSPARENT`]
/// wrappers with exactly that wrapper's fields.
fn wrapped(place: &Place, ty: &Type, types: &TypeTable) -> Option<Place>
{
    let TypeKind::Struct(layout) = &ty.kind else {
        return None;
    };
    if ty.declaration {
        return None;
    }
    let name = ty.name.as_deref()?;
    let (.., value) = TRANSPARENT.iter().find(|(path, fields, _)| {
        name.starts_with(path)
            && layout.members.len() == fields.len()
            && fields.iter().all(|field| layout.member(field).is_some())
    })?;
    let member = layout.member(value)?;
    let [child] = tree::fields(place, std::slice::from_ref(member), 0, types).try_into().ok()?;
    Some(child.place)
}

/// The variant of the enum `layout` at `place`, read from its discriminant's bytes alone:
/// a coroutine can be larger than a whole value read allows, and the walk only needs its
/// state.
fn variant_at<'l>(place: &Place, layout: &'l RustEnum, formatter: &mut ValueFormatter<'_>) -> Option<&'l Variant>
{
    let tag = match &layout.discriminant {
        Some(discriminant) => {
            let [tag] = tree::fields(place, std::slice::from_ref(discriminant), 0, formatter.types())
                .try_into()
                .ok()?;
            Some(tree::load(&tag.place, formatter)?)
        }
        None => None,
    };
    variant_for_tag(layout, tag.as_deref(), formatter.types(), formatter.endian()).ok()
}

/// What each of `members`, the fields of a coroutine's state at `base` bytes into the
/// coroutine, holds, given `unresumed`, the `Unresumed` state's fields at
/// `unresumed_base`: `None` for a field that repeats an earlier one.
///
/// rustc lists a suspended state's own locals, then its `__awaitee`, then the upvars. A
/// field is an upvar when an `Unresumed` field has its name, type and offset in the
/// coroutine; each `Unresumed` field marks one. An upvar the body moves into a local
/// (an `async fn` binds each argument to a local of its name, and a `let` can shadow it)
/// is no longer stored: rustc then lists the upvar at that local's offset, so it repeats
/// the local and is dropped. Only a field that is not an upvar is the `__awaitee`.
fn field_roles(
    members: &[Member],
    base: u64,
    unresumed: &[Member],
    unresumed_base: u64,
    suspended: bool,
) -> Vec<Option<FieldRole>>
{
    let at = |member: &Member, base: u64| member.offset.and_then(|offset| offset.checked_add(base));
    let mut upvars: Vec<Option<&Member>> = unresumed.iter().map(Some).collect();
    let mut seen: Vec<(Option<&str>, Option<TypeId>, Option<u64>)> = Vec::new();
    members
        .iter()
        .map(|member| {
            let key = (member.name.as_deref(), member.ty, at(member, base));
            if seen.contains(&key) {
                return None;
            }
            seen.push(key);
            let upvar = upvars.iter_mut().find(|slot| {
                slot.is_some_and(|upvar| {
                    (upvar.name.as_deref(), upvar.ty, at(upvar, unresumed_base)) == key && key.2.is_some()
                })
            });
            Some(if let Some(slot) = upvar {
                *slot = None;
                FieldRole::Upvar
            } else if suspended && member.name.as_deref() == Some(AWAITEE) {
                FieldRole::Awaitee
            } else {
                FieldRole::Local
            })
        })
        .collect()
}

/// Whether `member`, a field of a suspended state that is no upvar, is one rustc saves
/// without a source name: `__` and its index among the coroutine's saved locals (`__2`),
/// such as a drop flag for a moved upvar or a temporary live across an `.await`. Such a
/// field is no variable of the source and is not listed with the frame's locals.
fn is_unnamed_local(member: &Member) -> bool
{
    member
        .name
        .as_deref()
        .and_then(|name| name.strip_prefix("__"))
        .is_some_and(|index| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The state, source location and live fields of the coroutine at `place`. Compiler-saved
/// locals without a source name (see [`is_unnamed_local`]) are not among the fields, nor,
/// in a suspended `async fn`, an upvar its body moved out (see [`moves_upvars`]) whose
/// bytes do not [survive the move](survives_move).
pub(crate) fn coroutine_frame(place: &Place, formatter: &mut ValueFormatter<'_>) -> Option<CoroutineFrame>
{
    let ty = formatter.types().get(place.ty)?;
    let TypeKind::Enum(layout) = &ty.kind else {
        return None;
    };
    let type_name = ty.name.clone()?;
    let variant = variant_at(place, layout, formatter)?;
    let types = formatter.types();
    let (state, payload) = coroutine_state(variant, &type_name, types)?;
    let fields = if state.is_live() {
        let base = payload.member.offset?;
        let unresumed = layout
            .variants
            .iter()
            .filter_map(|variant| coroutine_state(variant, &type_name, types))
            .find(|(state, _)| *state == CoroutineState::Unresumed);
        let (unresumed, unresumed_base) = match &unresumed {
            Some((_, payload)) => (payload.fields(), payload.member.offset.unwrap_or(0)),
            None => (&[][..], 0),
        };
        let members = payload.fields();
        let suspended = matches!(state, CoroutineState::Suspend(_));
        let roles = field_roles(members, base, unresumed, unresumed_base, suspended);
        let moves_upvars = suspended && moves_upvars(&type_name);
        members
            .iter()
            .zip(roles)
            .filter_map(|(member, role)| {
                let role = role?;
                if role == FieldRole::Local && is_unnamed_local(member) {
                    return None;
                }
                if role == FieldRole::Upvar && moves_upvars && !member.ty.is_some_and(|ty| survives_move(ty, types)) {
                    return None;
                }
                let [child] = tree::fields(place, std::slice::from_ref(member), base, types)
                    .try_into()
                    .ok()?;
                Some((child, role))
            })
            .collect()
    } else {
        Vec::new()
    };
    Some(CoroutineFrame {
        function: coroutine_function(&type_name),
        type_name,
        place: place.clone(),
        image: None,
        state,
        address: tree::address(place),
        source: variant.source.clone(),
        fields,
    })
}

// ---- Moved upvars ----
/// Whether the body of the coroutine named `type_name` begins by moving each upvar into a
/// local of its name: rustc lowers `async fn f(x: T)` to a coroutine whose body begins
/// `let x = x;`. Once such a coroutine has been resumed, an upvar is moved-from storage:
/// when the local is live across a suspension point rustc saves it (and describes the
/// upvar at its offset), and when it is not, nothing owns the upvar's bytes any more. An
/// `async` block uses its captures in place and is not such a coroutine.
pub(crate) fn moves_upvars(type_name: &str) -> bool
{
    innermost_env(type_name).is_some_and(|(_, kind)| kind.ends_with("fn_env"))
}

/// The most nested types [`survives_move`] looks through: a bound on deep or cyclic types.
const MAX_MOVE_DEPTH: usize = 16;

/// Whether a moved-from value of type `ty` still reads as the value it held: a value
/// with no pointer inside it (integers, floats, `bool`, `char`, and structs, tuples,
/// arrays and enums of them). A moved-from pointer, `Box`, `Arc`, `Vec` or `String`
/// aliases what its new owner holds, or what it has already freed, and does not.
pub(crate) fn survives_move(ty: TypeId, types: &TypeTable) -> bool
{
    fn walk(ty: TypeId, types: &TypeTable, depth: usize) -> bool
    {
        let Some(depth) = depth.checked_sub(1) else {
            return false;
        };
        let Some(ty) = types.get(types.strip_aliases(ty)) else {
            return false;
        };
        let members = |members: &[Member]| {
            members
                .iter()
                .all(|member| member.ty.is_some_and(|ty| walk(ty, types, depth)))
        };
        match &ty.kind {
            TypeKind::Base(_) | TypeKind::Enumeration(_) => true,
            TypeKind::Struct(composite) | TypeKind::Tuple(composite) => !ty.declaration && members(&composite.members),
            TypeKind::Enum(layout) => {
                !ty.declaration
                    && members(&layout.members)
                    && layout.variants.iter().all(|variant| members(&variant.members))
            }
            TypeKind::Array(array) => array.element.is_some_and(|element| walk(element, types, depth)),
            _ => false,
        }
    }
    walk(ty, types, MAX_MOVE_DEPTH)
}

/// The captured upvars of the coroutine whose resume function a stopped frame runs.
pub(crate) struct ResumeLayout
{
    /// The coroutine's type.
    pub(crate) ty: TypeId,
    /// The coroutine's size in bytes, when DWARF records it.
    pub(crate) size: Option<u64>,
    /// Whether its body moves each upvar into a local of its name (see [`moves_upvars`]).
    pub(crate) moves_upvars: bool,
    /// Each upvar: name, type, and byte offset in the coroutine.
    pub(crate) upvars: Vec<(String, TypeId, u64)>,
}

/// The coroutine whose resume function is the one at `function`, with the demangled symbol
/// `name` (such as `crate::f::{closure#0}`), and its upvars as the `Unresumed` state lays them
/// out.
pub(crate) fn resume_layout(function: DieOffset, name: &str, types: &TypeTable) -> Option<ResumeLayout>
{
    resume_function(name)?;
    let id = types
        .self_type(function, Receiver::Resume)
        .filter(|&id| is_coroutine_type(id, types))?;
    let ty = types.get(id)?;
    let (TypeKind::Enum(layout), Some(name)) = (&ty.kind, ty.name.as_deref()) else {
        return None;
    };
    let (_, payload) = layout
        .variants
        .iter()
        .filter_map(|variant| coroutine_state(variant, name, types))
        .find(|(state, _)| *state == CoroutineState::Unresumed)?;
    let base = payload.member.offset.unwrap_or(0);
    let upvars = payload
        .fields()
        .iter()
        .filter_map(|member| Some((member.name.clone()?, member.ty?, member.offset?.checked_add(base)?)))
        .collect();
    Some(ResumeLayout {
        ty: id,
        size: ty.size,
        moves_upvars: moves_upvars(name),
        upvars,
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
        Children::fields(
            tree::fields(&place, payload.fields(), payload.member.offset?, formatter.types()),
            payload.fields(),
        )
    }
}

// ---- Tests ----
#[cfg(test)]
mod tests
{
    use gimli::constants::*;
    use gimli::write::{AttributeValue as W, DwarfUnit, Unit, UnitEntryId};

    use super::*;
    use crate::backend::Backend;
    use crate::backend::mock::MockBackend;
    use crate::types::ProcessId;
    use crate::values::format::FormatOptions;
    use crate::values::location::tests::{encoding, synthetic_dwarf};
    use crate::values::path::Storage;

    const ENDIAN: gimli::RunTimeEndian = gimli::RunTimeEndian::Little;

    fn add(unit: &mut Unit, parent: UnitEntryId, tag: DwTag, attributes: Vec<(DwAt, W)>) -> UnitEntryId
    {
        let id = unit.add(parent, tag);
        for (name, value) in attributes {
            unit.get_mut(id).set(name, value);
        }
        id
    }

    fn name(text: &str) -> (DwAt, W)
    {
        (DW_AT_name, W::String(text.as_bytes().to_vec()))
    }

    fn size(bytes: u8) -> (DwAt, W)
    {
        (DW_AT_byte_size, W::Data1(bytes))
    }

    fn base(unit: &mut Unit, text: &str, bytes: u8) -> UnitEntryId
    {
        let root = unit.root();
        add(
            unit,
            root,
            DW_TAG_base_type,
            vec![name(text), size(bytes), (DW_AT_encoding, W::Encoding(DW_ATE_unsigned))],
        )
    }

    #[test]
    fn parses_every_state_name()
    {
        assert_eq!(CoroutineState::parse("Unresumed"), Some(CoroutineState::Unresumed));
        assert_eq!(CoroutineState::parse("Returned"), Some(CoroutineState::Returned));
        assert_eq!(CoroutineState::parse("Panicked"), Some(CoroutineState::Panicked));
        assert_eq!(CoroutineState::parse("Suspend0"), Some(CoroutineState::Suspend(0)));
        assert_eq!(CoroutineState::parse("Suspend12"), Some(CoroutineState::Suspend(12)));
        assert_eq!(CoroutineState::parse("Suspend"), None);
        assert_eq!(CoroutineState::parse("Suspend-1"), None);
        assert_eq!(CoroutineState::parse("Some"), None);
        for state in [
            CoroutineState::Unresumed,
            CoroutineState::Returned,
            CoroutineState::Panicked,
            CoroutineState::Suspend(7),
        ] {
            assert_eq!(CoroutineState::parse(&state.to_string()), Some(state), "{state}");
        }
        assert_eq!(CoroutineState::Suspend(7).suspend_index(), Some(7));
        assert_eq!(CoroutineState::Unresumed.suspend_index(), None);
    }

    #[test]
    fn only_async_fn_bodies_move_their_upvars()
    {
        assert!(moves_upvars("app::leaf::{async_fn_env#0}"));
        assert!(moves_upvars("app::Foo::run::{async_fn_env#0}<app::g::{async_block_env#0}>"));
        assert!(!moves_upvars("app::main::{async_block_env#2}"));
        assert!(!moves_upvars("app::f::{async_fn_env#0}::{async_block_env#1}"));
        assert!(moves_upvars("app::main::{async_block_env#0}::{async_fn_env#0}"));
        assert!(!moves_upvars("app::Plain"));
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
    fn a_coroutine_type_argument_does_not_name_the_function()
    {
        assert_eq!(
            coroutine_function("app::run_future::{async_fn_env#0}<app::leaf::{async_fn_env#0}>"),
            "app::run_future<app::leaf::{async_fn_env#0}>"
        );
        assert_eq!(
            coroutine_function("app::run::{async_fn_env#0}<app::main::{async_block_env#3}>"),
            "app::run<app::main::{async_block_env#3}>"
        );
        assert_eq!(
            coroutine_function("app::main::{async_block_env#1}<app::Wrap<app::leaf::{async_fn_env#0}>>"),
            "app::main::{async_block#1}<app::Wrap<app::leaf::{async_fn_env#0}>>"
        );
        assert_eq!(
            coroutine_function("app::Foo<app::g::{async_fn_env#0}>::run::{async_fn_env#0}"),
            "app::Foo<app::g::{async_fn_env#0}>::run"
        );
        assert_eq!(last_top("a::{x}<b::{x}>::{x}", "::{x"), Some(14));
        assert_eq!(last_top("a<b::{x}>", "::{x"), None);
    }

    /// Three distinct type ids: `u8`, `u32` and `u64`.
    fn type_ids() -> [TypeId; 3]
    {
        let mut dwarf = DwarfUnit::new(encoding(4));
        for (text, bytes) in [("u8", 1), ("u32", 4), ("u64", 8)] {
            base(&mut dwarf.unit, text, bytes);
        }
        let types = TypeTable::build(synthetic_dwarf(dwarf, ENDIAN), ENDIAN);
        ["u8", "u32", "u64"].map(|text| types.type_named(text).expect("base type"))
    }

    fn member(name: &str, ty: usize, offset: u64) -> Member
    {
        Member {
            name: Some(name.to_owned()),
            ty: Some(type_ids()[ty]),
            offset: Some(offset),
            bit_offset: None,
            bit_size: None,
            artificial: false,
        }
    }

    use FieldRole::{Awaitee, Local, Upvar};

    #[test]
    fn upvars_match_unresumed_fields_by_name_type_and_offset()
    {
        // `async fn leaf(seed: u32) { let doubled = seed * 2; x.await; doubled }`.
        let unresumed = [member("seed", 1, 0)];
        let suspend = [member("doubled", 1, 4), member(AWAITEE, 2, 8), member("seed", 1, 0)];
        assert_eq!(
            field_roles(&suspend, 0, &unresumed, 0, true),
            vec![Some(Local), Some(Awaitee), Some(Upvar)]
        );
        // Before the first poll every field is an upvar, `__awaitee` included.
        let unresumed = [member("__0", 1, 0), member(AWAITEE, 2, 8)];
        assert_eq!(
            field_roles(&unresumed, 0, &unresumed, 0, false),
            vec![Some(Upvar), Some(Upvar)]
        );
        // A positional upvar keeps its raw name here, and an upvar named `__awaitee` is not
        // the awaited future.
        let suspend = [member(AWAITEE, 0, 16), member("__0", 1, 0), member(AWAITEE, 2, 8)];
        assert_eq!(
            field_roles(&suspend, 0, &unresumed, 0, true),
            vec![Some(Awaitee), Some(Upvar), Some(Upvar)]
        );
        // Offsets are from the coroutine's start: each state's payload base counts.
        let suspend = [member("seed", 1, 0)];
        assert_eq!(field_roles(&suspend, 8, &[member("seed", 1, 8)], 0, true), vec![Some(Upvar)]);
        assert_eq!(field_roles(&suspend, 0, &[member("seed", 1, 0)], 8, true), vec![Some(Local)]);
        // A field of the upvar's name but another type is a local.
        assert_eq!(field_roles(&suspend, 0, &[member("seed", 2, 0)], 0, true), vec![Some(Local)]);
    }

    #[test]
    fn an_upvar_moved_into_a_local_is_listed_once_as_the_local()
    {
        // `async fn shadow(id: u32) { let id = id + 1; x.await; id }`: rustc lists the
        // upvar at the local's offset, not at the `Unresumed` one.
        let unresumed = [member("id", 1, 0)];
        let suspend = [member("id", 1, 4), member(AWAITEE, 2, 8), member("id", 1, 4)];
        assert_eq!(
            field_roles(&suspend, 0, &unresumed, 0, true),
            vec![Some(Local), Some(Awaitee), None]
        );
        // Each `Unresumed` field marks one upvar: a second at its offset repeats it.
        let suspend = [member("id", 1, 0), member("id", 1, 0)];
        assert_eq!(field_roles(&suspend, 0, &unresumed, 0, true), vec![Some(Upvar), None]);
        // Two locals of one name at distinct offsets are both kept.
        let suspend = [member("id", 1, 4), member("id", 1, 12), member("id", 1, 0)];
        assert_eq!(
            field_roles(&suspend, 0, &unresumed, 0, true),
            vec![Some(Local), Some(Local), Some(Upvar)]
        );
    }

    #[test]
    fn only_index_named_fields_are_unnamed_locals()
    {
        // rustc names a saved local it has no source name for (a drop flag) `__` and its
        // index; any other name is a source variable.
        assert!(is_unnamed_local(&member("__2", 1, 0)));
        assert!(is_unnamed_local(&member("__17", 1, 0)));
        for name in ["__", "__x", "_2", "2", "__2a", "x__2", AWAITEE] {
            assert!(!is_unnamed_local(&member(name, 1, 0)), "{name}");
        }
    }

    /// The chain of a coroutine `app::f::{async_fn_env#0}` of `bytes` bytes at `0x1000`
    /// whose `Suspend0` state awaits through a pointer to itself. Only its first 16 bytes
    /// are mapped.
    fn self_awaiting_chain(bytes: u32) -> Vec<(String, String)>
    {
        chain_from("app::f::{async_fn_env#0}", bytes)
    }

    /// Structs that hold the coroutine of [`self_awaiting_chain`] at offset 0, by name and
    /// fields (the coroutine is the last one), for [`chain_from`].
    static HOLDERS: [(&str, &[&str]); 6] = [
        ("core::cell::RefCell<app::f::{async_fn_env#0}>", &["borrow", "value"]),
        ("core::mem::manually_drop::ManuallyDrop<app::f::{async_fn_env#0}>", &["value"]),
        ("core::mem::maybe_dangling::MaybeDangling<app::f::{async_fn_env#0}>", &["__0"]),
        // A `RefCell` of a standard library built with `debug_refcell`.
        ("core::cell::RefCell<app::Debug>", &["borrow", "borrowed_at", "value"]),
        // Named like a `RefCell` without its borrow flag: not a known layout.
        ("core::cell::RefCell<app::f::{async_fn_env#1}>", &["value"]),
        // A user struct of one field is not a wrapper.
        ("app::Holder", &["value"]),
    ];

    /// The chain of the value of type `root` at `0x1000`: the coroutine of
    /// [`self_awaiting_chain`] or one of the [`HOLDERS`] around it.
    fn chain_from(root_name: &str, bytes: u32) -> Vec<(String, String)>
    {
        let mut dwarf = DwarfUnit::new(encoding(4));
        let unit = &mut dwarf.unit;
        let at = |offset: u8| (DW_AT_data_member_location, W::Data1(offset));
        let u8_ty = base(unit, "u8", 1);
        let root = unit.root();
        let app = add(unit, root, DW_TAG_namespace, vec![name("app")]);
        let f = add(unit, app, DW_TAG_namespace, vec![name("f")]);
        let coroutine = add(
            unit,
            f,
            DW_TAG_structure_type,
            vec![name("{async_fn_env#0}"), (DW_AT_byte_size, W::Udata(bytes.into()))],
        );
        let pointer = add(
            unit,
            root,
            DW_TAG_pointer_type,
            vec![
                name("*mut app::f::{async_fn_env#0}"),
                size(8),
                (DW_AT_type, W::UnitRef(coroutine)),
            ],
        );
        let unresumed = add(
            unit,
            coroutine,
            DW_TAG_structure_type,
            vec![name("Unresumed"), (DW_AT_byte_size, W::Udata(bytes.into()))],
        );
        let suspend = add(
            unit,
            coroutine,
            DW_TAG_structure_type,
            vec![name("Suspend0"), (DW_AT_byte_size, W::Udata(bytes.into()))],
        );
        add(
            unit,
            suspend,
            DW_TAG_member,
            vec![name(AWAITEE), (DW_AT_type, W::UnitRef(pointer)), at(0)],
        );
        let part = add(unit, coroutine, DW_TAG_variant_part, vec![]);
        let tag = add(
            unit,
            part,
            DW_TAG_member,
            vec![
                name("__state"),
                (DW_AT_type, W::UnitRef(u8_ty)),
                at(8),
                (DW_AT_artificial, W::Flag(true)),
            ],
        );
        unit.get_mut(part).set(DW_AT_discr, W::UnitRef(tag));
        for (index, state) in [(0_u8, unresumed), (3, suspend)] {
            let variant = add(unit, part, DW_TAG_variant, vec![(DW_AT_discr_value, W::Data1(index))]);
            add(
                unit,
                variant,
                DW_TAG_member,
                vec![name(&index.to_string()), (DW_AT_type, W::UnitRef(state)), at(0)],
            );
        }
        for (holder, fields) in HOLDERS {
            let id = add(
                unit,
                root,
                DW_TAG_structure_type,
                vec![name(holder), (DW_AT_byte_size, W::Udata(u64::from(bytes) + 8))],
            );
            let (value, rest) = fields.split_last().expect("a field");
            add(
                unit,
                id,
                DW_TAG_member,
                vec![name(value), (DW_AT_type, W::UnitRef(coroutine)), at(0)],
            );
            for field in rest {
                add(
                    unit,
                    id,
                    DW_TAG_member,
                    vec![
                        name(field),
                        (DW_AT_type, W::UnitRef(u8_ty)),
                        (DW_AT_data_member_location, W::Udata(bytes.into())),
                    ],
                );
            }
        }
        let types = TypeTable::build(synthetic_dwarf(dwarf, ENDIAN), ENDIAN);
        let ty = types.type_named(root_name).expect("root type");

        let address = Address::new(0x1000);
        let mut bytes = 0x1000_u64.to_le_bytes().to_vec();
        bytes.extend([3, 0, 0, 0, 0, 0, 0, 0]);
        let mut backend = MockBackend::new().with_region(address, "r--", bytes);
        backend.attach(ProcessId::new(1)).expect("stop mock target");
        let mut read = |address, len| Ok(backend.read_memory(address, len)?);
        let mut formatter = ValueFormatter::reading(&types, ENDIAN, FormatOptions::default(), &mut read);
        let root = Place {
            ty,
            storage: Storage::Memory(address),
        };
        coroutine_chain(root, &mut formatter)
            .into_iter()
            .inspect(|frame| {
                if root_name == "app::f::{async_fn_env#0}" {
                    assert_eq!(frame.address, Some(address), "the root coroutine's own address");
                }
            })
            .map(|frame| (frame.function, frame.state.to_string()))
            .collect()
    }

    #[test]
    fn a_coroutine_that_awaits_itself_is_one_frame()
    {
        assert_eq!(self_awaiting_chain(16), vec![("app::f".to_owned(), "Suspend0".to_owned())]);
    }

    #[test]
    fn a_coroutine_larger_than_a_value_read_still_has_a_frame()
    {
        // Larger than a whole value read allows, and unmapped past its first 16 bytes: the
        // walk reads only the state's discriminant and the fields it follows.
        assert_eq!(
            self_awaiting_chain(2 << 20),
            vec![("app::f".to_owned(), "Suspend0".to_owned())]
        );
    }

    #[test]
    fn known_wrappers_hold_the_coroutine_and_look_alikes_do_not()
    {
        let frame = vec![("app::f".to_owned(), "Suspend0".to_owned())];
        assert_eq!(chain_from("core::cell::RefCell<app::f::{async_fn_env#0}>", 16), frame);
        for holder in [
            "core::mem::manually_drop::ManuallyDrop<app::f::{async_fn_env#0}>",
            "core::mem::maybe_dangling::MaybeDangling<app::f::{async_fn_env#0}>",
            "core::cell::RefCell<app::Debug>",
        ] {
            assert_eq!(chain_from(holder, 16), frame, "{holder}");
        }
        for holder in ["core::cell::RefCell<app::f::{async_fn_env#1}>", "app::Holder"] {
            assert_eq!(chain_from(holder, 16), vec![], "{holder}");
        }
    }

    #[test]
    fn only_unresumed_and_suspended_states_are_live()
    {
        assert!(CoroutineState::Unresumed.is_live());
        assert!(CoroutineState::Suspend(3).is_live());
        assert!(!CoroutineState::Returned.is_live());
        assert!(!CoroutineState::Panicked.is_live());
    }
}
