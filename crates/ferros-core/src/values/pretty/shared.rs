//! Render Rust shared pointers, their weak references and interior-mutable cells from
//! named DWARF fields.

use gimli::RunTimeEndian;

use super::dyn_trait::{DynMetadata, is_trait_object};
use super::{PrettyPrinter, fat_pointer, field, is_integer_named, raw_layout, strings, thin_pointer, usize_value, word};
use crate::types::Address;
use crate::values::format::{ValueFormatter, ValueView};
use crate::values::location::Unavailable;
use crate::values::tree::{Children, children_of};
use crate::values::types::{BaseEncoding, Member, Type, TypeId, TypeKind, TypeTable, shared_pointer_name};

// Payload wrappers such as `Path` nest single `inner` fields around a byte slice.
const MAX_WRAPPERS: usize = 8;
const CELL_NAME: &str = "core::cell::Cell<";
const REF_CELL_NAME: &str = "core::cell::RefCell<";

#[derive(Clone, Copy)]
enum SharedKind
{
    Rc,
    Arc,
}

/// Whether the type named `name` is a `Weak`, when it is an `Rc`, `Arc` or `Weak`.
pub(in crate::values) fn is_weak_pointer(name: &str) -> Option<bool>
{
    split_name(name).map(|(is_weak, _)| is_weak)
}

/// Whether the `Rc`, `Arc` or `Weak` named `name` is a `Weak`, and its generic arguments.
fn split_name(name: &str) -> Option<(bool, &str)>
{
    let (path, args) = name.split_once('<')?;
    Some((shared_pointer_name(path)? == "Weak", args))
}

impl SharedKind
{
    /// The kind of an allocation, and its payload: an `RcInner` holds it in `value`, an
    /// `ArcInner` in `data`. This tells an `Rc`'s `Weak` from an `Arc`'s wherever the standard
    /// library defines them.
    fn from_payload<'m>(value: Option<&'m Member>, data: Option<&'m Member>) -> Option<(Self, &'m Member)>
    {
        match (value, data) {
            (Some(payload), None) => Some((Self::Rc, payload)),
            (None, Some(payload)) => Some((Self::Arc, payload)),
            _ => None,
        }
    }

    fn read_counter(self, value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<Count>
    {
        let word = match self {
            Self::Rc => cell_value(value, types)?,
            Self::Arc => {
                let inner = field(field(value, "v", types)?, "value", types)?;
                // Atomic<usize> wraps the word in an alignment newtype. AtomicUsize used
                // the word directly.
                field(inner, "__0", types).unwrap_or(inner)
            }
        };
        Some(Count {
            raw: usize_value(word, types, endian)?,
            is_max: word.bytes.iter().all(|&byte| byte == u8::MAX),
        })
    }
}

pub(super) struct SharedPrinter;

impl PrettyPrinter for SharedPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        ty.name.as_deref().and_then(split_name).is_some()
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let Some(layout) = shared_layout(value, formatter.types(), formatter.endian()) else {
            return raw_layout(value, formatter);
        };
        if layout.base == Address::ZERO {
            return formatter.unavailable("null shared allocation pointer");
        }
        // `Weak::new` points at no allocation: its address is the target's usize::MAX.
        if layout.is_weak && layout.base.value() == u64::MAX >> (64 - 8 * layout.pointer_size) {
            return "Weak(dangling)".to_owned();
        }
        let counts = layout.strong.read(layout.base, layout.kind, formatter).and_then(|strong| {
            let weak = layout.weak.read(layout.base, layout.kind, formatter)?;
            Ok(strong.zip(weak))
        });
        let (strong, weak) = match counts {
            Ok(Some((strong, weak))) => (strong.raw, weak),
            Ok(None) => return raw_layout(value, formatter),
            Err(reason) => return formatter.unavailable(reason),
        };
        if strong == 0 {
            // The allocation outlives its value while weak references remain.
            if layout.is_weak {
                return "Weak(dangling)".to_owned();
            }
            return formatter.unavailable("shared allocation has no strong owners");
        }
        // The strong owners collectively hold one implicit weak reference. An Arc may
        // temporarily lock that sole weak reference with the target's usize::MAX.
        let weak = if matches!(layout.kind, SharedKind::Arc) && weak.is_max {
            0
        } else if let Some(weak) = weak.raw.checked_sub(1) {
            weak
        } else {
            return formatter.unavailable("shared allocation is missing its implicit weak reference");
        };
        let endian = formatter.endian();
        let mut read = |address, len| formatter.read_memory(address, len).map_err(|error| error.to_string());
        let address = match layout.payload_address(endian, &mut read) {
            Ok(address) => address,
            Err(reason) => return formatter.unavailable(reason),
        };
        let pointee = match layout.pointee {
            Pointee::Sized(ty) => formatter.format_at(ty, address),
            Pointee::Str(len) => strings::format_string(address, len, formatter),
            Pointee::ByteStr(_, len, is_c) => strings::format_byte_string(address, len, is_c, formatter),
            Pointee::Slice(element, len) => formatter.format_sequence(Some(element), &[Some(len)], Some(address), None),
            Pointee::Dyn(erased, metadata) => metadata.format_at(address, erased, formatter),
        };
        let name = match layout.kind {
            _ if layout.is_weak => "Weak",
            SharedKind::Rc => "Rc",
            SharedKind::Arc => "Arc",
        };
        format!("{name}(strong: {strong}, weak: {weak}) {pointee}")
    }

    // The payload of a live `Rc` or `Arc`; a `Weak` stays a leaf in a tree, as a `print`
    // path does not follow it implicitly, and only a query looks through it.
    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let types = formatter.types();
        let (is_weak, _) = split_name(types.get(value.ty)?.name.as_deref()?)?;
        let target = formatter.with_reader(|types, endian, read| follow_shared(value, types, endian, read))?;
        let SharedTarget::Live { address, pointee } = target.ok()? else {
            return None;
        };
        let children = match pointee {
            Pointee::Sized(ty) => Children::pointee(ty, address),
            Pointee::Slice(element, len) => Children::contiguous(address, len, element, formatter.types()),
            Pointee::Str(len) => Some(Children::text(len)),
            Pointee::ByteStr(_, len, is_c) => strings::byte_string_len(len, is_c).map(Children::text),
            Pointee::Dyn(erased, metadata) => metadata.children_at(address, erased, formatter),
        }?;
        Some(if is_weak { children.for_query() } else { children })
    }
}

struct SharedLayout
{
    kind: SharedKind,
    is_weak: bool,
    base: Address,
    pointer_size: usize,
    strong: Counter,
    weak: Counter,
    data_offset: u64,
    pointee: Pointee,
}

impl SharedLayout
{
    /// Where the payload is in the allocation.
    fn payload_address(
        &self,
        endian: RunTimeEndian,
        read: &mut dyn FnMut(Address, usize) -> Result<Vec<u8>, String>,
    ) -> Result<Address, String>
    {
        let offset = match &self.pointee {
            // DWARF gives the offset at the trait object's minimum alignment. The concrete
            // type in this allocation can need more.
            Pointee::Dyn(_, metadata) => {
                let alignment = metadata
                    .alignment(endian, read)
                    .ok_or("no alignment in the trait object's vtable")?;
                self.data_offset.checked_next_multiple_of(alignment)
            }
            _ => Some(self.data_offset),
        };
        offset
            .and_then(|offset| self.base.checked_add(offset))
            .ok_or_else(|| "shared pointee address overflows".to_owned())
    }
}

pub(in crate::values) enum Pointee
{
    Sized(TypeId),
    Str(u64),
    /// An `OsStr`, `Path` or (when `true`) `CStr` of this many bytes.
    ByteStr(TypeId, u64, bool),
    Slice(TypeId, u64),
    /// A trait object of this erased type.
    Dyn(TypeId, DynMetadata),
}

fn shared_layout(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<SharedLayout>
{
    let ty = types.get(value.ty)?;
    let (is_weak, args) = split_name(ty.name.as_deref()?)?;
    let non_null = field(value, "ptr", types)?;
    let pointer = field(non_null, "pointer", types)?;
    let (base, inner, len, metadata, pointer_size) = if let Some((base, inner)) = thin_pointer(pointer, types, endian) {
        (base, inner, None, None, pointer.bytes.len())
    } else if let Some((base, len, inner)) = fat_pointer(pointer, types, endian) {
        let data = field(pointer, "data_ptr", types)?;
        (base, inner, Some(len), None, data.bytes.len())
    } else {
        let (base, inner, metadata) = DynMetadata::from_pointer(pointer, types, endian)?;
        let data = field(pointer, "pointer", types)?;
        (base, inner, None, Some(metadata), data.bytes.len())
    };
    let inner = types.get(types.strip_aliases(inner))?;
    let TypeKind::Struct(fields) = &inner.kind else {
        return None;
    };
    let (kind, payload) = SharedKind::from_payload(fields.member("value"), fields.member("data"))?;
    if payload.bit_size.is_some() {
        return None;
    }
    let ty = payload.ty?;
    let pointee = match len {
        None if let Some(metadata) = metadata => {
            // A struct that ends in a trait object, such as `Mutex<dyn Trait>`, has the same
            // pointer.
            if !is_trait_object(&*types.get(types.strip_aliases(ty))?) {
                return None;
            }
            Pointee::Dyn(ty, metadata)
        }
        None if types.get(ty)?.size.is_some() => Pointee::Sized(ty),
        Some(len) => {
            let byte_string = types
                .get(types.strip_aliases(ty))?
                .name
                .as_deref()
                .and_then(strings::unsized_byte_string_kind);
            let element = unsized_payload_element(ty, args, types)?;
            let is_byte = types.get(types.strip_aliases(element)).is_some_and(|byte| {
                byte.size == Some(1)
                    && matches!(
                        byte.kind,
                        TypeKind::Base(
                            BaseEncoding::Unsigned
                                | BaseEncoding::UnsignedChar
                                | BaseEncoding::Signed
                                | BaseEncoding::SignedChar
                        )
                    )
            });
            if let Some(is_c) = byte_string.filter(|_| is_byte) {
                Pointee::ByteStr(element, len, is_c)
            } else if args == "str>" || args.starts_with("str,") {
                let byte = types.get(types.strip_aliases(element))?;
                if byte.name.as_deref() != Some("u8") || byte.size != Some(1) {
                    return None;
                }
                Pointee::Str(len)
            } else {
                Pointee::Slice(element, len)
            }
        }
        None => return None,
    };
    Some(SharedLayout {
        kind,
        is_weak,
        base,
        pointer_size,
        strong: Counter::new(fields.member("strong")?, types)?,
        weak: Counter::new(fields.member("weak")?, types)?,
        data_offset: payload.offset?,
        pointee,
    })
}

/// The element type `T` of an unsized payload whose generic arguments are `args`.
pub(super) fn unsized_payload_element(payload: TypeId, args: &str, types: &TypeTable) -> Option<TypeId>
{
    let payload = types.strip_aliases(payload);
    let ty = types.get(payload)?;
    let name = ty.name.as_deref();
    // Before Rust 1.98 the payload can be the element itself, including a sized array.
    if name.is_some_and(|name| {
        args.starts_with(&format!("[{name}]")) || ((args == "str>" || args.starts_with("str,")) && name == "u8")
    }) {
        return Some(payload);
    }

    let inner = unwrap_slice_wrappers(payload, types)?;
    match &types.get(inner)?.kind {
        // Rust 1.98 and newer type the payload as a slice, possibly wrapped.
        TypeKind::Array(array) if array.lengths == [None] => array.element,
        // Before 1.98 a named wrapper such as `Path` ends in the byte type.
        TypeKind::Base(_) if inner != payload && name.is_some() => Some(inner),
        _ => None,
    }
}

/// The `[T]` under an unsized payload: the payload itself, or the slice that wrapper
/// structs such as `Path`, `OsStr` and `CStr` hold as a single `inner` field at offset 0.
/// Before Rust 1.98 the innermost field is the element type instead of a slice.
fn unwrap_slice_wrappers(mut ty: TypeId, types: &TypeTable) -> Option<TypeId>
{
    for _ in 0..=MAX_WRAPPERS {
        ty = types.strip_aliases(ty);
        let resolved = types.get(ty)?;
        let TypeKind::Struct(wrapper) = &resolved.kind else {
            return Some(ty);
        };
        let [inner] = wrapper.members.as_slice() else {
            return None;
        };
        if inner.name.as_deref() != Some("inner") || inner.offset != Some(0) || inner.bit_size.is_some() {
            return None;
        }
        ty = inner.ty?;
    }
    None
}

/// Where an `Rc`, `Arc` or `Weak` points, for a caller that follows it.
pub(in crate::values) enum SharedTarget
{
    /// The allocation pointer is null.
    Null,
    /// No strong owner keeps the payload alive: a `Weak` from `Weak::new`, or one whose
    /// last strong owner was dropped.
    Dangling,
    /// The payload at `address`.
    Live
    {
        address: Address, pointee: Pointee
    },
}

/// Follow `value`, an `Rc`, `Arc` or `Weak`, reading its strong count with `read`. `None`
/// when `value` is none of those or its layout is not recognized.
pub(in crate::values) fn follow_shared(
    value: ValueView<'_>,
    types: &TypeTable,
    endian: RunTimeEndian,
    read: &mut dyn FnMut(Address, usize) -> Result<Vec<u8>, String>,
) -> Option<Result<SharedTarget, String>>
{
    let layout = shared_layout(value, types, endian)?;
    if layout.base == Address::ZERO {
        return Some(Ok(SharedTarget::Null));
    }
    // `Weak::new` points at no allocation: its address is the target's usize::MAX.
    if layout.is_weak && layout.base.value() == u64::MAX >> (64 - 8 * layout.pointer_size) {
        return Some(Ok(SharedTarget::Dangling));
    }
    let Some(counter) = layout.base.checked_add(layout.strong.offset) else {
        return Some(Err("shared counter address overflows".to_owned()));
    };
    let bytes = match read(counter, layout.strong.size) {
        Ok(bytes) => bytes,
        Err(reason) => return Some(Err(reason)),
    };
    let view = ValueView {
        ty: layout.strong.ty,
        bytes: &bytes,
        address: Some(counter),
    };
    let strong = layout.kind.read_counter(view, types, endian)?;
    if strong.raw == 0 {
        return Some(Ok(SharedTarget::Dangling));
    }
    Some(layout.payload_address(endian, read).map(|address| SharedTarget::Live {
        address,
        pointee: layout.pointee,
    }))
}

struct Counter
{
    ty: TypeId,
    offset: u64,
    size: usize,
}

struct Count
{
    raw: u64,
    is_max: bool,
}

impl Counter
{
    fn new(member: &Member, types: &TypeTable) -> Option<Self>
    {
        let ty = member.ty?;
        let size = types.get(ty)?.size?;
        if member.bit_size.is_some() || !(1..=8).contains(&size) {
            return None;
        }
        Some(Self {
            ty,
            offset: member.offset?,
            size: usize::try_from(size).ok()?,
        })
    }

    fn read(&self, base: Address, kind: SharedKind, formatter: &mut ValueFormatter<'_>)
    -> Result<Option<Count>, Unavailable>
    {
        let address = base
            .checked_add(self.offset)
            .ok_or_else(|| Unavailable::Memory("shared counter address overflows".to_owned()))?;
        let bytes = formatter.read_memory(address, self.size)?;
        let view = ValueView {
            ty: self.ty,
            bytes: &bytes,
            address: Some(address),
        };
        Ok(kind.read_counter(view, formatter.types(), formatter.endian()))
    }
}

pub(super) struct CellPrinter;

impl PrettyPrinter for CellPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        ty.name
            .as_deref()
            .is_some_and(|name| name.starts_with(CELL_NAME) || name.starts_with(REF_CELL_NAME))
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let types = formatter.types();
        let Some(child) = cell_value(value, types) else {
            return raw_layout(value, formatter);
        };
        let ref_cell = types
            .get(value.ty)
            .is_some_and(|ty| ty.name.as_deref().is_some_and(|name| name.starts_with(REF_CELL_NAME)));
        if !ref_cell {
            return formatter.format(child);
        }
        let Some(state) = borrow_state(value, types, formatter.endian()) else {
            return raw_layout(value, formatter);
        };
        format!("{} ({state})", formatter.format(child))
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let child = cell_value(value, formatter.types())?;
        children_of(child, formatter)
    }
}

fn cell_value<'a>(cell: ValueView<'a>, types: &TypeTable) -> Option<ValueView<'a>>
{
    field(field(cell, "value", types)?, "value", types)
}

fn borrow_state(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<String>
{
    let flag = cell_value(field(value, "borrow", types)?, types)?;
    if !is_integer_named(flag.ty, "isize", BaseEncoding::Signed, types) {
        return None;
    }
    let raw = word(flag.bytes, endian)?;
    let sign_bit = 1 << (flag.bytes.len() * 8 - 1);
    Some(match raw {
        0 => "unborrowed".to_owned(),
        raw if raw & sign_bit != 0 => "mutably borrowed".to_owned(),
        raw => format!("shared borrows: {raw}"),
    })
}

#[cfg(test)]
mod tests;
