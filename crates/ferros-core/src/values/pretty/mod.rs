//! Type-specific renderers for values whose logical contents differ from their fields.

mod collections;
mod dyn_trait;
mod enums;
mod futures;
mod maps;
mod newtypes;
mod shared;
mod strings;
mod sync;
mod vec;

use gimli::RunTimeEndian;

pub(super) use self::collections::{CollectionKind, List, Ring, heap_layout, list_layout, ring_layout};
pub(super) use self::enums::{COW_NAME, variant_for_tag, variant_label, variant_payload};
pub use self::futures::CoroutineState;
pub(crate) use self::futures::{
    CoroutineFrame, FieldRole, coroutine_chain, coroutine_frame, coroutine_function, coroutine_place, resume_layout,
    survives_move,
};
pub(super) use self::maps::{MapKind, map_entries};
pub(super) use self::shared::{Pointee as SharedPointee, SharedTarget, follow_shared, is_weak_pointer};
pub(crate) use self::strings::decode_string;
pub(super) use self::strings::{is_text, text_data};
pub(crate) use self::sync::LockPrinter;
pub(super) use self::vec::layout as vec_layout;
use super::format::{ValueFormatter, ValueView, format_raw, unsigned};
use super::tree::Children;
use super::types::{BaseEncoding, Type, TypeId, TypeKind, TypeTable};
use crate::types::Address;
#[cfg(doc)]
use crate::values::release::OLDEST_SUPPORTED;

const BOX_NAME: &str = "alloc::boxed::Box<";

/// A type-specific formatter. Add each family as a module and register it in `PRINTERS`.
///
/// A printer that reads a private standard library layout keeps one probe function per
/// layout, so a new release that changes it needs one more arm. It keeps arms only for
/// the releases from [`OLDEST_SUPPORTED`] on: see
/// [`reads_std_layout`](Self::reads_std_layout).
pub trait PrettyPrinter: Sync
{
    /// Match the name or layout of a type. The first matching printer wins. Not asked
    /// about base types (integers, floats, `bool`, `char`), which render generically.
    fn matches(&self, ty: &Type, types: &TypeTable) -> bool;

    /// Render the value. Use the formatter to read memory and render children with
    /// the current limits and cycle guard.
    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String;

    /// Whether the printer reads a private standard library layout to render `ty`, which it
    /// matched. The formatter does not use it for a type that a Rust release older than
    /// [`OLDEST_SUPPORTED`] compiled; that value shows its raw fields and a note naming the
    /// release instead. Defaults to `false`. Return `true` for matched types whose
    /// formatting depends on a private standard library layout.
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        false
    }

    /// What the value expands to in a value tree or a query (see `values/tree.rs`), or
    /// `None` for a leaf. An empty collection expands to zero children. Called only for a value [`format`](Self::format) would render.
    /// Defaults to `None`; only built-in printers can construct [`Children`].
    fn children(&self, _value: ValueView<'_>, _formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        None
    }
}

/// Built-in printers in matching order. Unmatched types use the generic formatter.
pub(crate) static PRINTERS: &[&dyn PrettyPrinter] = &[
    &futures::CoroutinePrinter,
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
    if !is_integer_named(value.ty, "usize", BaseEncoding::Unsigned, types) {
        return None;
    }
    word(value.bytes, endian)
}

/// Whether `ty` is the integer type `name`. Before Rust 1.101 `usize` and `isize` are base
/// types; since then they are typedefs of `u64` and `i64`.
fn is_integer_named(ty: TypeId, name: &str, encoding: BaseEncoding, types: &TypeTable) -> bool
{
    types.is_named(ty, name)
        && types
            .get(types.strip_aliases(ty))
            .is_some_and(|base| matches!(base.kind, TypeKind::Base(found) if found == encoding))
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
    formatter.note_unrecognized_layout(value.ty);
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

#[cfg(test)]
mod tests
{
    use gimli::constants::{DW_AT_byte_size, DW_AT_encoding, DW_AT_name, DW_ATE_unsigned, DW_TAG_base_type};
    use gimli::write::{AttributeValue, DwarfUnit};

    use super::*;
    use crate::backend::Backend;
    use crate::backend::mock::MockBackend;
    use crate::types::ProcessId;
    use crate::values::format::FormatOptions;
    use crate::values::location::tests::{encoding, synthetic_dwarf};

    pub(super) fn with_mock_memory(
        address: Address,
        bytes: impl Into<Vec<u8>>,
        test: impl FnOnce(TypeId, &mut ValueFormatter<'_>),
    )
    {
        let endian = RunTimeEndian::Little;
        let mut unit = DwarfUnit::new(encoding(4));
        let byte = unit.unit.add(unit.unit.root(), DW_TAG_base_type);
        let ty = unit.unit.get_mut(byte);
        ty.set(DW_AT_name, AttributeValue::String(b"u8".to_vec()));
        ty.set(DW_AT_encoding, AttributeValue::Encoding(DW_ATE_unsigned));
        ty.set(DW_AT_byte_size, AttributeValue::Data1(1));
        let types = TypeTable::build(synthetic_dwarf(unit, endian), endian);
        let byte = types.type_named("u8").expect("byte type");

        let mut backend = MockBackend::new().with_region(address, "r--", bytes);
        backend.attach(ProcessId::new(1)).expect("stop mock target");
        let mut read = |address, len| Ok(backend.read_memory(address, len)?);
        let mut formatter = ValueFormatter::reading(&types, endian, FormatOptions::default(), &mut read);
        test(byte, &mut formatter);
    }
}
