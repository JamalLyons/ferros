//! DWARF unit indexing, derived type metadata, and attribute helpers for [`TypeTable`](super::TypeTable).

use std::collections::HashMap;

use gimli::{AttributeValue, DwTag, Reader as _, RunTimeEndian, constants};

use super::model::{
    BaseEncoding, DieOffset, DiscriminantRange, PointerKind, Qualifier, TemplateParam, Type, TypeId, TypeKind, Variant,
};
use super::{Entry, IndexedUnit, Unit};
use crate::symbols::lines::{SkippedDebugInfo, unit_file_path};
use crate::symbols::{OwnedDwarf, OwnedReader};
use crate::types::SourceLocation;
use crate::values::release::RustRelease;

// ---- Name and vtable indexing ----
/// Record the qualified name of every named type entry of `unit`.
pub(super) fn index_unit(
    dwarf: &OwnedDwarf,
    indexed: &IndexedUnit,
    names: &mut HashMap<usize, String>,
    by_name: &mut HashMap<String, Vec<(bool, usize)>>,
    arrays: &mut Vec<(usize, usize)>,
    vtables: &mut HashMap<u64, Vec<usize>>,
    skipped: &mut Vec<SkippedDebugInfo>,
)
{
    let IndexedUnit { start, unit, .. } = indexed;
    let start = *start;
    let unit_offset = Some(start as u64);
    let mut scopes = Vec::<Option<String>>::new();
    let mut depth = 0_isize;
    let mut entries = unit.entries();
    loop {
        let (delta, entry) = match entries.next_dfs() {
            Ok(Some(next)) => next,
            Ok(None) => break,
            Err(error) => {
                skipped.push(SkippedDebugInfo::new(unit_offset, "DIE tree", error));
                break;
            }
        };
        depth += delta;
        scopes.truncate(usize::try_from(depth).unwrap_or(0));
        let offset = start + entry.offset().0;
        let tag = entry.tag();
        if tag == constants::DW_TAG_variable {
            // Only a vtable variable matters here; test the name before allocating it.
            match is_vtable_name(dwarf, unit, entry) {
                Ok(true) => {
                    if let Some(address) = vtable_address(dwarf, unit, entry)
                        && let Ok(Some(ty)) = type_ref(entry, start)
                    {
                        vtables.entry(address).or_default().push(ty);
                    }
                }
                Ok(false) => {}
                Err(error) => skipped.push(SkippedDebugInfo::new(
                    unit_offset,
                    &format!("DIE at .debug_info+{offset:#x}"),
                    error,
                )),
            }
            scopes.push(None);
            continue;
        }
        let scope_tag = is_scope_tag(tag);
        if !scope_tag && !is_type_tag(tag) {
            // Neither named nor a scope: its name would never be read.
            scopes.push(None);
            continue;
        }
        let name = match own_name(dwarf, unit, entry) {
            Ok(name) => name,
            Err(error) => {
                skipped.push(SkippedDebugInfo::new(
                    unit_offset,
                    &format!("DIE at .debug_info+{offset:#x}"),
                    error,
                ));
                scopes.push(None);
                continue;
            }
        };
        if tag == constants::DW_TAG_array_type
            && name.is_none()
            && let Ok(Some(element)) = type_ref(entry, start)
        {
            arrays.push((element, offset));
        }
        if is_type_tag(tag)
            && let Some(name) = &name
        {
            let mut qualified: String = scopes.iter().flatten().fold(String::new(), |mut path, scope| {
                path.push_str(scope);
                path.push_str("::");
                path
            });
            qualified.push_str(name);
            let declaration = flag(entry, constants::DW_AT_declaration).unwrap_or(false);
            by_name.entry(qualified.clone()).or_default().push((declaration, offset));
            names.insert(offset, qualified);
        }
        scopes.push(scope_tag.then_some(name).flatten());
    }
}

/// Whether `tag` adds its name to the qualified names of the entries it contains.
fn is_scope_tag(tag: DwTag) -> bool
{
    matches!(
        tag,
        constants::DW_TAG_namespace
            | constants::DW_TAG_structure_type
            | constants::DW_TAG_class_type
            | constants::DW_TAG_union_type
            | constants::DW_TAG_enumeration_type
    )
}

/// Whether the entry's `DW_AT_name` ends with `::{vtable}`, read without allocating.
fn is_vtable_name(dwarf: &OwnedDwarf, unit: &Unit, entry: &Entry<'_, '_>) -> gimli::Result<bool>
{
    match entry.attr_value(constants::DW_AT_name)? {
        Some(value) => Ok(crate::symbols::frames::safe_attr_string(dwarf, unit, value)?
            .to_string_lossy()?
            .ends_with("::{vtable}")),
        None => Ok(false),
    }
}

/// The Rust release the unit's root `DW_AT_producer` names.
pub(super) fn unit_release(dwarf: &OwnedDwarf, unit: &Unit) -> Option<RustRelease>
{
    let mut entries = unit.entries();
    let (_, root) = entries.next_dfs().ok()??;
    let producer = root.attr_value(constants::DW_AT_producer).ok()??;
    let producer = crate::symbols::frames::safe_attr_string(dwarf, unit, producer).ok()?;
    RustRelease::from_producer(&producer.to_string_lossy().ok()?)
}

fn vtable_address(dwarf: &OwnedDwarf, unit: &Unit, entry: &Entry<'_, '_>) -> Option<u64>
{
    let AttributeValue::Exprloc(expression) = entry.attr_value(constants::DW_AT_location).ok()?? else {
        return None;
    };
    let mut operations = expression.operations(unit.encoding());
    let address = match operations.next().ok()?? {
        gimli::Operation::Address { address } => address,
        gimli::Operation::AddressIndex { index } => crate::symbols::frames::safe_address(dwarf, unit, index).ok()?,
        _ => return None,
    };
    (address != 0 && operations.next().ok()?.is_none()).then_some(address)
}

// ---- Derived type metadata ----
/// The name of `id` in `lookup`: its own, or one derived from its element or pointee.
pub(super) fn derive_name<'a>(lookup: &impl Fn(TypeId) -> Option<&'a Type>, id: TypeId, depth: usize) -> Option<String>
{
    let ty = lookup(id)?;
    if ty.name.is_some() || depth == 0 {
        return ty.name.clone();
    }
    let inner = |inner: Option<TypeId>, fallback: &str| {
        inner
            .and_then(|inner| derive_name(lookup, inner, depth - 1))
            .unwrap_or_else(|| fallback.to_owned())
    };
    match &ty.kind {
        TypeKind::Array(array) => {
            let mut name = inner(array.element, "?");
            for length in array.lengths.iter().rev() {
                name = match length {
                    Some(length) => format!("[{name}; {length}]"),
                    None => format!("[{name}]"),
                };
            }
            Some(name)
        }
        TypeKind::Pointer(pointer) => {
            let pointee = inner(pointer.pointee, "()");
            Some(match pointer.kind {
                PointerKind::Reference { mutable: true } => format!("&mut {pointee}"),
                PointerKind::Reference { mutable: false } => format!("&{pointee}"),
                PointerKind::Raw { mutable: false } => format!("*const {pointee}"),
                PointerKind::Raw { mutable: true } | PointerKind::Box | PointerKind::Other => format!("*mut {pointee}"),
            })
        }
        _ => None,
    }
}

/// The size of `id` in `lookup`: its own, or one derived from its element or target.
pub(super) fn derive_size<'a>(lookup: &impl Fn(TypeId) -> Option<&'a Type>, id: TypeId, depth: usize) -> Option<u64>
{
    let ty = lookup(id)?;
    if ty.size.is_some() || depth == 0 {
        return ty.size;
    }
    match &ty.kind {
        TypeKind::Array(array) => {
            let element = derive_size(lookup, array.element?, depth - 1)?;
            array
                .lengths
                .iter()
                .try_fold(element, |size, length| size.checked_mul((*length)?))
        }
        TypeKind::Typedef(target) | TypeKind::Qualified { target, .. } => derive_size(lookup, (*target)?, depth - 1),
        _ => None,
    }
}

/// Collect named parameters from the payload structs in variant order.
pub(super) fn variant_template_params<'a>(
    lookup: &impl Fn(TypeId) -> Option<&'a Type>,
    variants: &[Variant],
) -> Vec<TemplateParam>
{
    let payload_params = variants
        .iter()
        .flat_map(|variant| &variant.members)
        .filter_map(|member| match &lookup(member.ty?)?.kind {
            TypeKind::Struct(payload) => Some(&payload.template_params),
            _ => None,
        })
        .flatten();
    let mut params = Vec::<TemplateParam>::new();
    for param in payload_params {
        let Some(name) = param.name.as_deref().filter(|name| !name.is_empty()) else {
            continue;
        };
        if let Some(previous) = params.iter_mut().find(|previous| previous.name.as_deref() == Some(name)) {
            if previous.ty.is_none() && previous.value.is_none() && (param.ty.is_some() || param.value.is_some()) {
                *previous = param.clone();
            }
        } else {
            params.push(param.clone());
        }
    }
    params
}

pub(super) fn unreadable(die: DieOffset, reason: String) -> Type
{
    Type {
        die,
        name: None,
        size: None,
        alignment: None,
        declaration: false,
        kind: TypeKind::Unreadable(reason),
    }
}

pub(super) const fn qualified(qualifier: Qualifier, target: Option<TypeId>) -> TypeKind
{
    TypeKind::Qualified { qualifier, target }
}

// ---- Attribute helpers ----
/// The entry's own `DW_AT_name`.
pub(super) fn own_name(dwarf: &OwnedDwarf, unit: &Unit, entry: &Entry<'_, '_>) -> gimli::Result<Option<String>>
{
    match entry.attr_value(constants::DW_AT_name)? {
        Some(value) => Ok(Some(
            crate::symbols::frames::safe_attr_string(dwarf, unit, value)?
                .to_string_lossy()?
                .into_owned(),
        )),
        None => Ok(None),
    }
}

/// The file and line `entry` is declared at (`DW_AT_decl_file`, `DW_AT_decl_line`), when
/// it names a file of `unit`'s line program.
pub(super) fn decl_location(dwarf: &OwnedDwarf, unit: &Unit, entry: &Entry<'_, '_>)
-> gimli::Result<Option<SourceLocation>>
{
    let file_index = match entry.attr_value(constants::DW_AT_decl_file)? {
        Some(AttributeValue::FileIndex(index)) => index,
        Some(value) => match value.udata_value() {
            Some(index) => index,
            None => return Ok(None),
        },
        None => return Ok(None),
    };
    let Some(file) = unit_file_path(dwarf, unit, file_index)? else {
        return Ok(None);
    };
    let line = udata(entry, constants::DW_AT_decl_line)?
        .and_then(|line| u32::try_from(line).ok())
        .filter(|&line| line != 0);
    Ok(Some(SourceLocation {
        file,
        line,
        column: None,
    }))
}

pub(super) fn udata(entry: &Entry<'_, '_>, name: gimli::DwAt) -> gimli::Result<Option<u64>>
{
    Ok(entry.attr(name)?.and_then(|attr| attr.udata_value()))
}

pub(super) fn flag(entry: &Entry<'_, '_>, name: gimli::DwAt) -> gimli::Result<bool>
{
    Ok(matches!(entry.attr_value(name)?, Some(AttributeValue::Flag(true))))
}

/// The `.debug_info` offset `DW_AT_type` refers to; `None` without one or for a reference
/// into a type unit.
pub(super) fn type_ref(entry: &Entry<'_, '_>, start: usize) -> gimli::Result<Option<usize>>
{
    die_ref(entry.attr_value(constants::DW_AT_type)?, start)
}

pub(super) fn die_ref(value: Option<AttributeValue<OwnedReader>>, start: usize) -> gimli::Result<Option<usize>>
{
    match value {
        Some(AttributeValue::UnitRef(offset)) => {
            start.checked_add(offset.0).map(Some).ok_or(gimli::Error::OffsetOutOfBounds)
        }
        Some(AttributeValue::DebugInfoRef(offset)) => Ok(Some(offset.0)),
        _ => Ok(None),
    }
}

/// A member's byte offset: a constant `DW_AT_data_member_location`, or the
/// `DW_OP_plus_uconst` expression older producers write.
pub(super) fn member_location(entry: &Entry<'_, '_>, unit: &Unit) -> gimli::Result<Option<u64>>
{
    let Some(attr) = entry.attr(constants::DW_AT_data_member_location)? else {
        return Ok(None);
    };
    if let Some(offset) = attr.udata_value() {
        return Ok(Some(offset));
    }
    let Some(expression) = attr.exprloc_value() else {
        return Ok(None);
    };
    let mut operations = expression.operations(unit.encoding());
    let first = operations.next()?;
    let rest = operations.next()?;
    Ok(match (first, rest) {
        (Some(gimli::Operation::PlusConstant { value } | gimli::Operation::UnsignedConstant { value }), None) => Some(value),
        _ => None,
    })
}

/// The unsigned bits of a constant attribute, cut to `size` bytes when known.
pub(super) fn raw_bits(value: &AttributeValue<OwnedReader>, size: Option<u64>, endian: RunTimeEndian) -> Option<u128>
{
    use gimli::Endianity as _;

    let raw = match value {
        AttributeValue::Data1(value) => u128::from(*value),
        AttributeValue::Data2(value) => u128::from(*value),
        AttributeValue::Data4(value) => u128::from(*value),
        AttributeValue::Data8(value) | AttributeValue::Udata(value) => u128::from(*value),
        // Sign-extended, then cut to the width below.
        AttributeValue::Sdata(value) => i128::from(*value) as u128,
        AttributeValue::Block(block) => {
            let bytes = block.to_slice().ok()?;
            if bytes.len() > 16 {
                return None;
            }
            let fold = |raw: u128, &byte: &u8| (raw << 8) | u128::from(byte);
            if endian.is_big_endian() {
                bytes.iter().fold(0, fold)
            } else {
                bytes.iter().rev().fold(0, fold)
            }
        }
        _ => return None,
    };
    Some(cut(raw, size))
}

fn cut(raw: u128, size: Option<u64>) -> u128
{
    match size {
        Some(bytes @ 1..=15) => raw & ((1_u128 << (bytes * 8)) - 1),
        _ => raw,
    }
}

/// The values and ranges of a `DW_AT_discr_list` block: `DW_DSC_label` value, or
/// `DW_DSC_range` low high, each LEB128 (signed when the discriminant is).
pub(super) fn discriminant_list(
    list: &AttributeValue<OwnedReader>,
    size: Option<u64>,
    signed: bool,
) -> Option<Vec<DiscriminantRange>>
{
    let AttributeValue::Block(block) = list else {
        return None;
    };
    let mut reader = block.clone();
    let read = |reader: &mut OwnedReader| -> gimli::Result<u128> {
        Ok(if signed {
            cut(i128::from(reader.read_sleb128()?) as u128, size)
        } else {
            u128::from(reader.read_uleb128()?)
        })
    };
    let mut ranges = Vec::new();
    while !reader.is_empty() {
        let kind = reader.read_u8().ok()?;
        let low = read(&mut reader).ok()?;
        let high = if kind == constants::DW_DSC_range.0 {
            read(&mut reader).ok()?
        } else {
            low
        };
        ranges.push(DiscriminantRange { low, high });
    }
    Some(ranges)
}

pub(super) fn base_encoding(entry: &Entry<'_, '_>) -> gimli::Result<BaseEncoding>
{
    Ok(match entry.attr_value(constants::DW_AT_encoding)? {
        Some(AttributeValue::Encoding(encoding)) => match encoding {
            constants::DW_ATE_signed => BaseEncoding::Signed,
            constants::DW_ATE_unsigned => BaseEncoding::Unsigned,
            constants::DW_ATE_float => BaseEncoding::Float,
            constants::DW_ATE_boolean => BaseEncoding::Boolean,
            constants::DW_ATE_UTF => BaseEncoding::Char,
            constants::DW_ATE_signed_char => BaseEncoding::SignedChar,
            constants::DW_ATE_unsigned_char => BaseEncoding::UnsignedChar,
            other => BaseEncoding::Other(other.0),
        },
        _ => BaseEncoding::Other(0),
    })
}

/// What a pointer entry is, from its tag and rustc's name for it.
pub(super) fn pointer_kind(tag: DwTag, name: Option<&str>) -> PointerKind
{
    if matches!(
        tag,
        constants::DW_TAG_reference_type | constants::DW_TAG_rvalue_reference_type
    ) {
        return PointerKind::Reference { mutable: true };
    }
    let Some(name) = name else {
        return PointerKind::Raw { mutable: true };
    };
    let last = name.rsplit("::").next().unwrap_or(name);
    if name.starts_with("&mut ") {
        PointerKind::Reference { mutable: true }
    } else if name.starts_with('&') {
        PointerKind::Reference { mutable: false }
    } else if name.starts_with("*mut ") {
        PointerKind::Raw { mutable: true }
    } else if name.starts_with("*const ") {
        PointerKind::Raw { mutable: false }
    } else if name.starts_with("alloc::boxed::Box<") || last.starts_with("Box<") {
        PointerKind::Box
    } else {
        PointerKind::Other
    }
}

pub(super) fn is_type_tag(tag: DwTag) -> bool
{
    matches!(
        tag,
        constants::DW_TAG_base_type
            | constants::DW_TAG_structure_type
            | constants::DW_TAG_class_type
            | constants::DW_TAG_union_type
            | constants::DW_TAG_enumeration_type
            | constants::DW_TAG_array_type
            | constants::DW_TAG_pointer_type
            | constants::DW_TAG_reference_type
            | constants::DW_TAG_rvalue_reference_type
            | constants::DW_TAG_typedef
            | constants::DW_TAG_const_type
            | constants::DW_TAG_volatile_type
            | constants::DW_TAG_restrict_type
            | constants::DW_TAG_atomic_type
            | constants::DW_TAG_immutable_type
            | constants::DW_TAG_subroutine_type
            | constants::DW_TAG_unspecified_type
            | constants::DW_TAG_ptr_to_member_type
    )
}
