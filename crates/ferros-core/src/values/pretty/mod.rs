//! Type-specific renderers for values whose logical contents differ from their fields.

mod collections;
mod dyn_trait;
mod enums;
mod maps;
mod newtypes;
mod shared;
mod strings;
mod sync;
mod vec;

use gimli::RunTimeEndian;

pub(super) use self::collections::ring_layout;
pub(super) use self::enums::{variant_for_tag, variant_payload};
pub(super) use self::shared::{Pointee as SharedPointee, SharedTarget, follow_shared};
pub(crate) use self::sync::LockPrinter;
pub(super) use self::vec::layout as vec_layout;
use super::format::{ValueFormatter, ValueView, format_raw, unsigned};
use super::types::{BaseEncoding, Type, TypeId, TypeKind, TypeTable};
use crate::types::Address;
#[cfg(doc)]
use crate::values::release::OLDEST_SUPPORTED;

const BOX_NAME: &str = "alloc::boxed::Box<";

/// A type-specific formatter. Add each family as a module and register it in [`PRINTERS`].
///
/// A printer that reads a private standard library layout keeps one probe function per
/// layout, so a new release that changes it needs one more arm. It keeps arms only for
/// the releases from [`OLDEST_SUPPORTED`] on: see
/// [`reads_std_layout`](Self::reads_std_layout).
pub trait PrettyPrinter: Sync
{
    /// Match the name or layout of a type. The first matching printer wins.
    fn matches(&self, ty: &Type, types: &TypeTable) -> bool;

    /// Render the value. Use the formatter to read memory and render children with
    /// the current limits and cycle guard.
    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String;

    /// Whether the printer reads a private standard library layout to render `ty`, which it
    /// matched. The formatter does not use it for a type that a Rust release older than
    /// [`OLDEST_SUPPORTED`] compiled; that value shows its raw fields and a note naming the
    /// release instead. `true` unless overridden; layouts that rustc itself defines (enums,
    /// slice and `str` references, boxes, trait objects) are the same in every release.
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }
}

/// Built-in printers in matching order. Unmatched types use the generic formatter.
pub static PRINTERS: &[&dyn PrettyPrinter] = &[
    &enums::EnumPrinter,
    &strings::StringPrinter,
    &strings::ByteStringPrinter,
    &vec::SlicePrinter,
    &vec::RawSlicePrinter,
    &vec::VecPrinter,
    &vec::IntoIterPrinter,
    &vec::ArrayIntoIterPrinter,
    &dyn_trait::DynTraitPrinter,
    &vec::BoxPrinter,
    &shared::SharedPrinter,
    &shared::CellPrinter,
    &sync::LockPrinter::WITHOUT_RUNTIME,
    &sync::GuardPrinter,
    &sync::AtomicPrinter,
    &sync::OnceCellPrinter,
    &sync::UnsafeCellPrinter,
    &sync::PinPrinter,
    &maps::MapPrinter,
    &collections::CollectionPrinter,
    &newtypes::NewtypePrinter,
    &newtypes::DurationPrinter,
    &newtypes::MaybeUninitPrinter,
    &newtypes::PhantomPrinter,
];

fn field<'a>(value: ValueView<'a>, name: &str, types: &TypeTable) -> Option<ValueView<'a>>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    let TypeKind::Struct(layout) = &ty.kind else {
        return None;
    };
    value.member(layout.member(name)?, types)
}

const MAYBE_DANGLING_NAME: &str = "core::mem::maybe_dangling::MaybeDangling<";

/// The value a `ManuallyDrop` holds in its `value` field.
pub(super) fn manually_drop_value<'a>(value: ValueView<'a>, types: &TypeTable) -> Option<ValueView<'a>>
{
    let inner = field(value, "value", types)?;
    Some(maybe_dangling_value(inner, types).unwrap_or(inner))
}

/// Rust 1.94 to 1.99 wrap a `ManuallyDrop`'s value in a `MaybeDangling` tuple struct.
fn maybe_dangling_value<'a>(value: ValueView<'a>, types: &TypeTable) -> Option<ValueView<'a>>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    if !ty.name.as_deref()?.starts_with(MAYBE_DANGLING_NAME) {
        return None;
    }
    field(value, "__0", types)
}

fn word(bytes: &[u8], endian: RunTimeEndian) -> Option<u64>
{
    if bytes.len() > 8 {
        return None;
    }
    u64::try_from(unsigned(bytes, endian)?).ok()
}

fn usize_value(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<u64>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    if ty.name.as_deref() != Some("usize") || !matches!(ty.kind, TypeKind::Base(BaseEncoding::Unsigned)) {
        return None;
    }
    word(value.bytes, endian)
}

fn thin_pointer(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<(Address, TypeId)>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    let TypeKind::Pointer(pointer) = &ty.kind else {
        return None;
    };
    Some((Address::new(word(value.bytes, endian)?), pointer.pointee?))
}

// rustc describes strings and slices with the same named data and length fields.
pub(in crate::values) fn fat_pointer(
    value: ValueView<'_>,
    types: &TypeTable,
    endian: RunTimeEndian,
) -> Option<(Address, u64, TypeId)>
{
    let (address, element) = thin_pointer(field(value, "data_ptr", types)?, types, endian)?;
    let len = usize_value(field(value, "length", types)?, types, endian)?;
    Some((address, len, element))
}

fn raw_layout(value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
{
    let types = formatter.types();
    let fields = types.get(types.strip_aliases(value.ty)).and_then(|ty| {
        let TypeKind::Struct(layout) = &ty.kind else {
            return None;
        };
        Some(formatter.format_members(value, &layout.members, ty.name.as_deref()))
    });
    let raw = fields.unwrap_or_else(|| format_raw(Ok(value.bytes)));
    format!("{raw} <unrecognized layout>")
}
