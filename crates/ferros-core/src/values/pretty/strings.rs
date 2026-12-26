//! Render Rust strings from a bounded prefix of their bytes.
//!
//! `String` and `str` must hold UTF-8. FFI and OS strings (`CString`, `CStr`, `OsString`,
//! `OsStr`, `PathBuf`, `Path`) may hold any bytes, so bytes that are not UTF-8 print as
//! `\xNN` escapes.

use std::fmt::Write as _;

use gimli::RunTimeEndian;

use super::{BOX_NAME, PrettyPrinter, enums, fat_pointer, field, raw_layout, vec};
use crate::types::Address;
use crate::values::format::{ELLIPSIS, ValueFormatter, ValueView};
use crate::values::tree::Children;
use crate::values::types::{BaseEncoding, Type, TypeId, TypeKind, TypeTable};

const MAX_STRING_BYTES: u64 = 256;
const MAX_DECODED_STRING_BYTES: u64 = 1024;
const STRING_NAME: &str = "alloc::string::String";

pub(super) struct StringPrinter;

impl PrettyPrinter for StringPrinter
{
    // `&str` and `Box<str>` are rustc's fat pointers; `String` holds a std `Vec`.
    fn reads_std_layout(&self, ty: &Type) -> bool
    {
        ty.name.as_deref() == Some(STRING_NAME)
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        ty.name.as_deref().is_some_and(|name| {
            matches!(name, STRING_NAME | "&str" | "&mut str")
                || name
                    .strip_prefix(BOX_NAME)
                    .is_some_and(|boxed| boxed == "str>" || boxed.starts_with("str,"))
        })
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let types = formatter.types();
        let endian = formatter.endian();
        match string_span(value, types, endian) {
            Ok((address, len)) => format_string(address, len, formatter),
            Err(broken) => broken.render(value, formatter),
        }
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let (address, len) = string_span(value, formatter.types(), formatter.endian()).ok()?;
        (address != Address::ZERO).then(|| Children::text(len))
    }
}

/// Why a string's bytes cannot be located.
enum Broken
{
    /// The layout is not one the printers know.
    Layout,
    Unavailable(String),
}

impl Broken
{
    fn render(self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        match self {
            Self::Layout => raw_layout(value, formatter),
            Self::Unavailable(reason) => formatter.unavailable(reason),
        }
    }
}

/// The start and length of the buffer of a string's `Vec<u8>`.
fn buffer_span(vec: &vec::VecLayout) -> Result<(Address, u64, TypeId), Broken>
{
    if vec.len > vec.capacity {
        return Err(Broken::Unavailable(format!(
            "string length {} exceeds capacity {}",
            vec.len, vec.capacity
        )));
    }
    Ok((vec.address, vec.len, vec.element))
}

/// Where the bytes of a `String`, `&str` or `Box<str>` start, and how many there are.
fn string_span(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Result<(Address, u64), Broken>
{
    let owned = types.get(value.ty).is_some_and(|ty| ty.name.as_deref() == Some(STRING_NAME));
    let (address, len, element) = if owned {
        let vec = field(value, "vec", types)
            .and_then(|field| vec::layout(field, types, endian))
            .ok_or(Broken::Layout)?;
        buffer_span(&vec)?
    } else {
        fat_pointer(value, types, endian).ok_or(Broken::Layout)?
    };
    let element = unsized_element(element, types).ok_or(Broken::Layout)?;
    let is_byte = types.get(element).is_some_and(|ty| {
        ty.name.as_deref() == Some("u8")
            && ty.size == Some(1)
            && matches!(ty.kind, TypeKind::Base(BaseEncoding::Unsigned | BaseEncoding::UnsignedChar))
    });
    if is_byte { Ok((address, len)) } else { Err(Broken::Layout) }
}

/// Whether `ty` is a `String`, `&str`, `&mut str` or `Box<str>`.
pub(in crate::values) fn is_text(ty: TypeId, types: &TypeTable) -> bool
{
    types
        .get(types.strip_aliases(ty))
        .is_some_and(|ty| StringPrinter.matches(&ty, types))
}

/// Where the bytes of a `String`, `&str`, `&mut str` or `Box<str>` start: the `String`'s
/// buffer or the reference's data pointer. `None` for an empty string, a null pointer, or
/// any other type or layout.
pub(in crate::values) fn text_data(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<Address>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    if !is_text(value.ty, types) {
        return None;
    }
    let (address, len) = if ty.name.as_deref() == Some(STRING_NAME) {
        let vec = vec::layout(field(value, "vec", types)?, types, endian)?;
        (vec.address, vec.len)
    } else {
        let (address, len, _) = fat_pointer(value, types, endian)?;
        (address, len)
    };
    (len > 0 && address != Address::ZERO).then_some(address)
}

/// Decode the UTF-8 text of a `String`, `Vec<u8>`, `&str`, `Option<String>`, or
/// `Option<&str>` value from `bytes` using its DWARF type `ty`.
///
/// Returns `None` when `ty` does not describe a supported string layout, when an
/// `Option` holds `None`, when pointer/length invariants fail, or when the bytes are not
/// valid UTF-8.
pub(crate) fn decode_string(
    bytes: &[u8],
    ty: TypeId,
    types: &TypeTable,
    endian: RunTimeEndian,
    read_memory: &mut dyn FnMut(Address, usize) -> Option<Vec<u8>>,
) -> Option<String>
{
    let ty = types.strip_aliases(ty);
    let view = ValueView {
        ty,
        bytes,
        address: None,
    };
    decode_string_view(view, types, endian, read_memory, 0)
}

fn decode_string_view(
    view: ValueView<'_>,
    types: &TypeTable,
    endian: RunTimeEndian,
    read_memory: &mut dyn FnMut(Address, usize) -> Option<Vec<u8>>,
    depth: usize,
) -> Option<String>
{
    if depth >= MAX_INNER_DEPTH {
        return None;
    }
    let ty_id = types.strip_aliases(view.ty);
    let ty = types.get(ty_id)?;
    let view = ValueView { ty: ty_id, ..view };
    if let TypeKind::Enum(layout) = &ty.kind {
        let variant = enums::active_variant(view, layout, types, endian).ok()?;
        if variant.name.as_deref() == Some("None") {
            return None;
        }
        let inner = if let Some(payload) = enums::variant_payload(variant, ty.name.as_deref(), types) {
            let payload_view = view.member(payload.member, types)?;
            payload_view.member(payload.fields().first()?, types)?
        } else {
            view.member(variant.members.first()?, types)?
        };
        return decode_string_view(inner, types, endian, read_memory, depth + 1);
    }

    const MAX_ALLOC: u64 = isize::MAX as u64;

    let (address, len, capacity, element) = if ty.name.as_deref() == Some(STRING_NAME) {
        let vec = field(view, "vec", types).and_then(|vec| vec::layout(vec, types, endian))?;
        if vec.len > vec.capacity || vec.capacity > MAX_ALLOC {
            return None;
        }
        (vec.address, vec.len, Some(vec.capacity), vec.element)
    } else if let Some(vec) = vec::layout(view, types, endian) {
        if vec.len > vec.capacity || vec.capacity > MAX_ALLOC {
            return None;
        }
        (vec.address, vec.len, Some(vec.capacity), vec.element)
    } else {
        let (address, len, element) = fat_pointer(view, types, endian)?;
        if len > MAX_ALLOC {
            return None;
        }
        (address, len, None, element)
    };

    let element = unsized_element(element, types)?;
    let is_byte = types.get(element).is_some_and(|ty| {
        ty.name.as_deref() == Some("u8")
            && ty.size == Some(1)
            && matches!(ty.kind, TypeKind::Base(BaseEncoding::Unsigned | BaseEncoding::UnsignedChar))
    });
    if !is_byte || address == Address::ZERO {
        return None;
    }
    if len == 0 {
        if let Some(cap) = capacity {
            // An empty `String`/`Vec<u8>` either has `cap == 0` with `NonNull::<u8>::dangling()`
            // (`0x1`), or a live heap buffer (`cap > 0`) whose first byte is readable.
            let valid_empty = (cap == 0 && address == Address::new(1))
                || (cap > 0 && read_memory(address, 1).is_some_and(|bytes| bytes.len() == 1));
            return valid_empty.then(String::new);
        }
        return Some(String::new());
    }
    let truncated = len > MAX_DECODED_STRING_BYTES;
    let read_len = usize::try_from(len.min(MAX_DECODED_STRING_BYTES)).ok()?;
    let raw = read_memory(address, read_len)?;
    if raw.len() != read_len {
        return None;
    }
    let text = match std::str::from_utf8(&raw) {
        Err(error) if truncated && error.error_len().is_none() => std::str::from_utf8(&raw[..error.valid_up_to()]).ok()?,
        result => result.ok()?,
    };
    Some(if truncated {
        format!("{text}{ELLIPSIS}")
    } else {
        text.to_owned()
    })
}

pub(super) fn format_string(address: Address, len: u64, formatter: &mut ValueFormatter<'_>) -> String
{
    if address == Address::ZERO {
        return formatter.unavailable("null string data pointer");
    }
    let truncated = len > MAX_STRING_BYTES;
    let bytes = match formatter.read_memory(address, len.min(MAX_STRING_BYTES) as usize) {
        Ok(bytes) => bytes,
        Err(reason) => return formatter.unavailable(reason),
    };
    let text = match std::str::from_utf8(&bytes) {
        Err(error) if truncated && error.error_len().is_none() => std::str::from_utf8(&bytes[..error.valid_up_to()]),
        result => result,
    };
    match text {
        Ok(text) if truncated => format!("{text:?}{ELLIPSIS}"),
        Ok(text) => format!("{text:?}"),
        Err(error) => formatter.unavailable(error),
    }
}

const C_STRING_NAME: &str = "alloc::ffi::c_str::CString";
const C_STR_NAME: &str = "core::ffi::c_str::CStr";
const OS_STRING_NAME: &str = "std::ffi::os_str::OsString";
const OS_STR_NAME: &str = "std::ffi::os_str::OsStr";
const PATH_BUF_NAME: &str = "std::path::PathBuf";
const PATH_NAME: &str = "std::path::Path";
// Wrapper fields between an owned string and its byte buffer: `PathBuf` holds an
// `OsString`, which holds a `Buf`, which holds a `Vec<u8>`.
const MAX_INNER_DEPTH: usize = 4;

/// Renders FFI and OS strings as quoted text: `c"..."` for C strings, `"..."` otherwise.
pub(super) struct ByteStringPrinter;

impl ByteStringPrinter
{
    /// Whether the named type is a C string, or `None` when it is no FFI or OS string.
    fn kind(name: &str) -> Option<bool>
    {
        let unsized_name = name.strip_prefix("&mut ").or_else(|| name.strip_prefix('&')).or_else(|| {
            name.strip_prefix(BOX_NAME)
                .map(|boxed| boxed.split([',', '>']).next().unwrap_or(boxed))
        });
        match (name, unsized_name) {
            (C_STRING_NAME, _) | (_, Some(C_STR_NAME)) => Some(true),
            (OS_STRING_NAME | PATH_BUF_NAME, _) | (_, Some(OS_STR_NAME | PATH_NAME)) => Some(false),
            _ => None,
        }
    }
}

impl PrettyPrinter for ByteStringPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        ty.name.as_deref().and_then(Self::kind).is_some()
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let types = formatter.types();
        let endian = formatter.endian();
        match byte_string_span(value, types, endian) {
            Ok((address, len, is_c)) => format_byte_string(address, len, is_c, formatter),
            Err(broken) => broken.render(value, formatter),
        }
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let (address, len, is_c) = byte_string_span(value, formatter.types(), formatter.endian()).ok()?;
        let len = byte_string_len(len, is_c)?;
        (address != Address::ZERO).then(|| Children::text(len))
    }
}

/// Where the bytes of an FFI or OS string start, how many there are, and whether it is a C
/// string, whose count includes its NUL terminator.
fn byte_string_span(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Result<(Address, u64, bool), Broken>
{
    let is_c = types
        .get(value.ty)
        .and_then(|ty| ty.name.as_deref().and_then(ByteStringPrinter::kind))
        .ok_or(Broken::Layout)?;
    let mut current = value;
    let mut layout = None;
    for _ in 0..MAX_INNER_DEPTH {
        if let Some(vec) = vec::layout(current, types, endian) {
            layout = Some(buffer_span(&vec)?);
            break;
        }
        if let Some(slice) = fat_pointer(current, types, endian) {
            layout = Some(slice);
            break;
        }
        let Some(inner) = field(current, "inner", types) else {
            break;
        };
        current = inner;
    }
    let (address, len, element) = layout.ok_or(Broken::Layout)?;
    let element = unsized_element(element, types).ok_or(Broken::Layout)?;
    let is_byte = types.get(element).is_some_and(|ty| {
        ty.size == Some(1)
            && matches!(
                ty.kind,
                TypeKind::Base(
                    BaseEncoding::Unsigned | BaseEncoding::UnsignedChar | BaseEncoding::Signed | BaseEncoding::SignedChar
                )
            )
    });
    if is_byte {
        Ok((address, len, is_c))
    } else {
        Err(Broken::Layout)
    }
}

/// The bytes of text in an FFI or OS string of `len` bytes: without a C string's NUL
/// terminator. `None` for a C string that has none.
pub(super) fn byte_string_len(len: u64, is_c: bool) -> Option<u64>
{
    if is_c { len.checked_sub(1) } else { Some(len) }
}

/// Whether the unsized type named `name` is a C string (`CStr`), or `None` when it is no
/// unsized FFI or OS string (`OsStr`, `Path`).
pub(super) fn unsized_byte_string_kind(name: &str) -> Option<bool>
{
    match name {
        C_STR_NAME => Some(true),
        OS_STR_NAME | PATH_NAME => Some(false),
        _ => None,
    }
}

/// Render `len` bytes at `address` as quoted text: `c"..."` for a C string, whose length
/// counts its NUL terminator, `"..."` otherwise.
pub(super) fn format_byte_string(address: Address, len: u64, is_c: bool, formatter: &mut ValueFormatter<'_>) -> String
{
    let Some(len) = byte_string_len(len, is_c) else {
        return formatter.unavailable("C string has no NUL terminator");
    };
    let text = format_bytes(address, len, formatter);
    if is_c { format!("c{text}") } else { text }
}

/// The byte type behind a borrowed FFI or OS string's pointee. A reference to `Path`,
/// `OsStr` or `CStr` points at the unsized struct, whose `inner` fields at offset zero
/// end in a byte slice. Any other element type is returned with its aliases stripped.
fn unsized_element(element: TypeId, types: &TypeTable) -> Option<TypeId>
{
    let mut current = types.strip_aliases(element);
    for _ in 0..MAX_INNER_DEPTH {
        match &types.get(current)?.kind {
            TypeKind::Struct(layout) => {
                let inner = layout.member("inner")?;
                if inner.offset != Some(0) || inner.bit_size.is_some() {
                    return None;
                }
                current = types.strip_aliases(inner.ty?);
            }
            TypeKind::Array(array) if array.lengths == [None] => return array.element.map(|ty| types.strip_aliases(ty)),
            _ => return Some(current),
        }
    }
    None
}

/// Render bytes as a quoted string, escaping bytes that are not UTF-8 as `\xNN`.
fn format_bytes(address: Address, len: u64, formatter: &mut ValueFormatter<'_>) -> String
{
    if len == 0 {
        return "\"\"".to_owned();
    }
    if address == Address::ZERO {
        return formatter.unavailable("null string data pointer");
    }
    let truncated = len > MAX_STRING_BYTES;
    let bytes = match formatter.read_memory(address, len.min(MAX_STRING_BYTES) as usize) {
        Ok(bytes) => bytes,
        Err(reason) => return formatter.unavailable(reason),
    };
    let mut text = String::from("\"");
    let mut chunks = bytes.utf8_chunks().peekable();
    while let Some(chunk) = chunks.next() {
        let valid = format!("{:?}", chunk.valid());
        // `{:?}` of a `str` is the text between two `"`.
        text.push_str(
            valid
                .strip_prefix('"')
                .and_then(|inner| inner.strip_suffix('"'))
                .unwrap_or(&valid),
        );
        let invalid = chunk.invalid();
        // A character the preview limit cuts short is not an invalid byte.
        let cut_short = truncated
            && chunks.peek().is_none()
            && std::str::from_utf8(invalid).is_err_and(|error| error.error_len().is_none());
        if !cut_short {
            for byte in invalid {
                let _ = write!(text, "\\x{byte:02x}");
            }
        }
    }
    text.push('"');
    if truncated {
        text.push_str(ELLIPSIS);
    }
    text
}

#[cfg(test)]
mod tests
{
    use gimli::constants::{
        DW_AT_byte_size, DW_AT_data_member_location, DW_AT_discr, DW_AT_discr_value, DW_AT_encoding, DW_AT_name, DW_AT_type,
        DW_ATE_unsigned, DW_TAG_base_type, DW_TAG_member, DW_TAG_namespace, DW_TAG_pointer_type, DW_TAG_structure_type,
        DW_TAG_template_type_parameter, DW_TAG_typedef, DW_TAG_variant, DW_TAG_variant_part,
    };
    use gimli::write::{AttributeValue as W, DwarfUnit, UnitEntryId};

    use super::*;
    use crate::values::location::tests::{encoding, synthetic_dwarf};

    /// Build a synthetic DWARF `TypeTable` with `&str`, `alloc::string::String`
    /// (`(cap, ptr, len)` matching Rust's layout), and `core::option::Option<alloc::string::String>`
    /// (niche `cap == u64::MAX` for `None`). `typedef_usize` describes `usize` as Rust 1.101
    /// and newer do, as a typedef of `u64` (#1387), instead of a base type.
    fn string_type_table(typedef_usize: bool) -> (TypeTable, TypeId, TypeId, TypeId)
    {
        let endian = RunTimeEndian::Little;
        let mut unit = DwarfUnit::new(encoding(4));
        let root = unit.unit.root();

        let add_member = |u: &mut gimli::write::Unit, parent: UnitEntryId, name: &str, ty: UnitEntryId, offset: u8| {
            let m = u.add(parent, DW_TAG_member);
            let e = u.get_mut(m);
            e.set(DW_AT_name, W::String(name.as_bytes().to_vec()));
            e.set(DW_AT_type, W::UnitRef(ty));
            e.set(DW_AT_data_member_location, W::Data1(offset));
            m
        };

        let u8_ty = unit.unit.add(root, DW_TAG_base_type);
        {
            let e = unit.unit.get_mut(u8_ty);
            e.set(DW_AT_name, W::String(b"u8".to_vec()));
            e.set(DW_AT_encoding, W::Encoding(DW_ATE_unsigned));
            e.set(DW_AT_byte_size, W::Data1(1));
        }

        let word = unit.unit.add(root, DW_TAG_base_type);
        {
            let e = unit.unit.get_mut(word);
            e.set(DW_AT_name, W::String(if typedef_usize { "u64" } else { "usize" }.into()));
            e.set(DW_AT_encoding, W::Encoding(DW_ATE_unsigned));
            e.set(DW_AT_byte_size, W::Data1(8));
        }
        let usize_ty = if typedef_usize {
            let id = unit.unit.add(root, DW_TAG_typedef);
            let e = unit.unit.get_mut(id);
            e.set(DW_AT_name, W::String(b"usize".to_vec()));
            e.set(DW_AT_type, W::UnitRef(word));
            id
        } else {
            word
        };

        let ptr_u8 = unit.unit.add(root, DW_TAG_pointer_type);
        {
            let e = unit.unit.get_mut(ptr_u8);
            e.set(DW_AT_type, W::UnitRef(u8_ty));
            e.set(DW_AT_byte_size, W::Data1(8));
        }

        // `&str { data_ptr: *const u8, length: usize }`
        let str_ref = unit.unit.add(root, DW_TAG_structure_type);
        {
            let e = unit.unit.get_mut(str_ref);
            e.set(DW_AT_name, W::String(b"&str".to_vec()));
            e.set(DW_AT_byte_size, W::Data1(16));
        }
        add_member(&mut unit.unit, str_ref, "data_ptr", ptr_u8, 0);
        add_member(&mut unit.unit, str_ref, "length", usize_ty, 8);

        // `alloc::vec::RawVec<u8> { cap: usize @ 0, ptr: *const u8 @ 8 }`
        let alloc_ns = unit.unit.add(root, DW_TAG_namespace);
        unit.unit.get_mut(alloc_ns).set(DW_AT_name, W::String(b"alloc".to_vec()));
        let vec_ns = unit.unit.add(alloc_ns, DW_TAG_namespace);
        unit.unit.get_mut(vec_ns).set(DW_AT_name, W::String(b"vec".to_vec()));

        let raw_vec = unit.unit.add(vec_ns, DW_TAG_structure_type);
        {
            let e = unit.unit.get_mut(raw_vec);
            e.set(DW_AT_name, W::String(b"RawVec<u8>".to_vec()));
            e.set(DW_AT_byte_size, W::Data1(16));
        }
        add_member(&mut unit.unit, raw_vec, "cap", usize_ty, 0);
        add_member(&mut unit.unit, raw_vec, "ptr", ptr_u8, 8);

        // `alloc::vec::Vec<u8> { buf: RawVec<u8> @ 0, len: usize @ 16 }`
        let vec_u8 = unit.unit.add(vec_ns, DW_TAG_structure_type);
        {
            let e = unit.unit.get_mut(vec_u8);
            e.set(DW_AT_name, W::String(b"Vec<u8>".to_vec()));
            e.set(DW_AT_byte_size, W::Data1(24));
        }
        add_member(&mut unit.unit, vec_u8, "buf", raw_vec, 0);
        add_member(&mut unit.unit, vec_u8, "len", usize_ty, 16);
        let tparam = unit.unit.add(vec_u8, DW_TAG_template_type_parameter);
        {
            let e = unit.unit.get_mut(tparam);
            e.set(DW_AT_name, W::String(b"T".to_vec()));
            e.set(DW_AT_type, W::UnitRef(u8_ty));
        }

        // `alloc::string::String { vec: Vec<u8> @ 0 }`
        let string_ns = unit.unit.add(alloc_ns, DW_TAG_namespace);
        unit.unit.get_mut(string_ns).set(DW_AT_name, W::String(b"string".to_vec()));
        let string_ty = unit.unit.add(string_ns, DW_TAG_structure_type);
        {
            let e = unit.unit.get_mut(string_ty);
            e.set(DW_AT_name, W::String(b"String".to_vec()));
            e.set(DW_AT_byte_size, W::Data1(24));
        }
        add_member(&mut unit.unit, string_ty, "vec", vec_u8, 0);

        // `core::option::Option<alloc::string::String>` with niche `cap == u64::MAX` for `None`.
        let core_ns = unit.unit.add(root, DW_TAG_namespace);
        unit.unit.get_mut(core_ns).set(DW_AT_name, W::String(b"core".to_vec()));
        let opt_ns = unit.unit.add(core_ns, DW_TAG_namespace);
        unit.unit.get_mut(opt_ns).set(DW_AT_name, W::String(b"option".to_vec()));
        let opt_ty = unit.unit.add(opt_ns, DW_TAG_structure_type);
        {
            let e = unit.unit.get_mut(opt_ty);
            e.set(DW_AT_name, W::String(b"Option<alloc::string::String>".to_vec()));
            e.set(DW_AT_byte_size, W::Data1(24));
        }
        let vp = unit.unit.add(opt_ty, DW_TAG_variant_part);
        let discr = unit.unit.add(vp, DW_TAG_member);
        {
            let e = unit.unit.get_mut(discr);
            e.set(DW_AT_type, W::UnitRef(usize_ty));
            e.set(DW_AT_data_member_location, W::Data1(0));
        }
        unit.unit.get_mut(vp).set(DW_AT_discr, W::UnitRef(discr));

        let none_var = unit.unit.add(vp, DW_TAG_variant);
        unit.unit.get_mut(none_var).set(DW_AT_discr_value, W::Udata(u64::MAX));
        let none_struct = unit.unit.add(opt_ty, DW_TAG_structure_type);
        {
            let e = unit.unit.get_mut(none_struct);
            e.set(DW_AT_name, W::String(b"None".to_vec()));
            e.set(DW_AT_byte_size, W::Data1(24));
        }
        add_member(&mut unit.unit, none_var, "None", none_struct, 0);

        let some_var = unit.unit.add(vp, DW_TAG_variant);
        let some_struct = unit.unit.add(opt_ty, DW_TAG_structure_type);
        {
            let e = unit.unit.get_mut(some_struct);
            e.set(DW_AT_name, W::String(b"Some".to_vec()));
            e.set(DW_AT_byte_size, W::Data1(24));
        }
        add_member(&mut unit.unit, some_struct, "__0", string_ty, 0);
        add_member(&mut unit.unit, some_var, "Some", some_struct, 0);

        let types = TypeTable::build(synthetic_dwarf(unit, endian), endian);
        let str_id = types.type_named("&str").expect("&str");
        let string_id = types.type_named("alloc::string::String").expect("String");
        let opt_id = types
            .type_named("core::option::Option<alloc::string::String>")
            .expect("Option<String>");
        (types, str_id, string_id, opt_id)
    }

    fn string_bytes(cap: u64, ptr: u64, len: u64) -> [u8; 24]
    {
        let mut bytes = [0u8; 24];
        bytes[0..8].copy_from_slice(&cap.to_le_bytes());
        bytes[8..16].copy_from_slice(&ptr.to_le_bytes());
        bytes[16..24].copy_from_slice(&len.to_le_bytes());
        bytes
    }

    fn str_ref_bytes(ptr: u64, len: u64) -> [u8; 16]
    {
        let mut bytes = [0u8; 16];
        bytes[0..8].copy_from_slice(&ptr.to_le_bytes());
        bytes[8..16].copy_from_slice(&len.to_le_bytes());
        bytes
    }

    #[test]
    fn decode_string_handles_option_empty_truncation_and_invalid_inputs()
    {
        for typedef_usize in [false, true] {
            check_decode_string(typedef_usize);
        }
    }

    fn check_decode_string(typedef_usize: bool)
    {
        let (types, str_id, string_id, opt_id) = string_type_table(typedef_usize);
        let endian = RunTimeEndian::Little;
        let base = Address::new(0x10_0000);

        // Option<String>::None -> None.
        let none = string_bytes(u64::MAX, 0, 0);
        assert_eq!(decode_string(&none, opt_id, &types, endian, &mut |_, _| unreachable!()), None);

        // Option<String>::Some("boom 7") -> Some("boom 7").
        let some = string_bytes(16, base.value(), 6);
        assert_eq!(
            decode_string(&some, opt_id, &types, endian, &mut |addr, len| {
                (addr == base && len == 6).then(|| b"boom 7".to_vec())
            }),
            Some("boom 7".to_owned())
        );

        // Empty String with cap=0, dangling ptr=1 -> Some("") without reading memory.
        let empty = string_bytes(0, 1, 0);
        assert_eq!(
            decode_string(&empty, string_id, &types, endian, &mut |_, _| unreachable!()),
            Some(String::new())
        );

        // Empty String with bogus non-dangling ptr and cap=0 -> None (rejects garbage).
        let bogus_empty = string_bytes(0, 0x10, 0);
        assert_eq!(decode_string(&bogus_empty, string_id, &types, endian, &mut |_, _| None), None);

        // Truncation at 1024 bytes splitting a 2-byte UTF-8 character ('é' = 0xc3 0xa9)
        // placed at offset 1023..1025 cuts cleanly at 1023 bytes + "...".
        let mut long_buf = vec![b'a'; 1023];
        long_buf.extend_from_slice("étail".as_bytes());
        let long_str = string_bytes(long_buf.len() as u64, base.value(), long_buf.len() as u64);
        let decoded = decode_string(&long_str, string_id, &types, endian, &mut |addr, len| {
            (addr == base).then(|| long_buf[..len].to_vec())
        });
        assert_eq!(decoded, Some(format!("{}{ELLIPSIS}", "a".repeat(1023))));

        // Invalid UTF-8 -> None.
        let invalid = string_bytes(4, base.value(), 4);
        assert_eq!(
            decode_string(&invalid, string_id, &types, endian, &mut |_, _| Some(vec![
                0xff, 0xfe, 0xfd, 0xfc
            ])),
            None
        );

        // len > cap -> None.
        let len_gt_cap = string_bytes(4, base.value(), 8);
        assert_eq!(
            decode_string(&len_gt_cap, string_id, &types, endian, &mut |_, _| unreachable!()),
            None
        );

        // cap > isize::MAX -> None.
        let huge_cap = string_bytes((isize::MAX as u64) + 1, base.value(), 4);
        assert_eq!(
            decode_string(&huge_cap, string_id, &types, endian, &mut |_, _| unreachable!()),
            None
        );

        // Null pointer -> None (for both String and &str).
        let null_string = string_bytes(8, 0, 4);
        assert_eq!(
            decode_string(&null_string, string_id, &types, endian, &mut |_, _| unreachable!()),
            None
        );
        let null_str = str_ref_bytes(0, 4);
        assert_eq!(
            decode_string(&null_str, str_id, &types, endian, &mut |_, _| unreachable!()),
            None
        );

        // &str with len > isize::MAX -> None.
        let huge_str = str_ref_bytes(base.value(), (isize::MAX as u64) + 1);
        assert_eq!(
            decode_string(&huge_str, str_id, &types, endian, &mut |_, _| unreachable!()),
            None
        );
    }

    /// A target reader over `regions` that records each read.
    fn counting_reader<'a>(
        regions: &'a [(Address, &'a [u8])],
        reads: &'a mut Vec<(Address, usize)>,
    ) -> impl FnMut(Address, usize) -> crate::error::Result<Vec<u8>> + 'a
    {
        move |address, len| {
            reads.push((address, len));
            regions
                .iter()
                .find_map(|(start, bytes)| {
                    let offset = usize::try_from(address.value().checked_sub(start.value())?).ok()?;
                    bytes.get(offset..offset.checked_add(len)?)
                })
                .map(<[u8]>::to_vec)
                .ok_or_else(|| crate::error::DebuggerError::InvalidArgument(format!("no memory at {address}")))
        }
    }

    #[test]
    fn a_tree_node_reads_a_memory_backed_string_once()
    {
        use crate::values::format::FormatOptions;
        use crate::values::path::{Place, Storage};
        use crate::values::tree::describe;

        let (types, _, string_id, _) = string_type_table(false);
        let header = Address::new(0x20_0000);
        let data = Address::new(0x10_0000);
        let string = string_bytes(16, data.value(), 6);
        let regions: [(Address, &[u8]); 2] = [(header, &string), (data, b"boom 7")];
        let mut reads = Vec::new();
        let described = {
            let mut read = counting_reader(&regions, &mut reads);
            let mut formatter = ValueFormatter::reading(&types, RunTimeEndian::Little, FormatOptions::default(), &mut read);
            let place = Place {
                ty: string_id,
                storage: Storage::Memory(header),
            };
            describe("s".to_owned(), place, &mut formatter)
        };
        assert_eq!(described.summary, "\"boom 7\"");
        assert_eq!(described.unavailable, None);
        assert_eq!(described.data_address, Some(data));
        assert!(described.children.is_none());
        // The summary, the (absent) children and the data address once read the header
        // three times; now they share one read.
        let header_reads = reads.iter().filter(|(address, _)| *address == header).count();
        assert_eq!(header_reads, 1, "{reads:x?}");
        assert_eq!(reads, [(header, 24), (data, 6)]);
    }

    #[test]
    fn a_page_of_vec_elements_reads_them_once()
    {
        use crate::values::format::FormatOptions;
        use crate::values::path::{Place, Storage};
        use crate::values::tree::{children, describe, page};

        let (types, _, _, _) = string_type_table(false);
        let vec_id = types.type_named("alloc::vec::Vec<u8>").expect("Vec<u8>");
        let header = Address::new(0x20_0000);
        let data = Address::new(0x10_0000);
        // `Vec<u8>` is `{ buf: { cap, ptr }, len }`, the field order `String` holds.
        let vec = string_bytes(16, data.value(), 6);
        let regions: [(Address, &[u8]); 2] = [(header, &vec), (data, &[1, 2, 3, 4, 5, 6])];
        let mut reads = Vec::new();
        let (described, elements) = {
            let mut read = counting_reader(&regions, &mut reads);
            let mut formatter = ValueFormatter::reading(&types, RunTimeEndian::Little, FormatOptions::default(), &mut read);
            let place = Place {
                ty: vec_id,
                storage: Storage::Memory(header),
            };
            let described = describe("v".to_owned(), place.clone(), &mut formatter);
            let children = children(&place, &mut formatter).expect("vec elements");
            let elements: Vec<_> = page(children, 0, 6, &mut formatter)
                .expect("page")
                .into_iter()
                .map(|child| describe(child.name, child.place, &mut formatter).summary)
                .collect();
            (described, elements)
        };
        assert_eq!(described.summary, "[1, 2, 3, 4, 5, 6] (len: 6, capacity: 16)");
        assert_eq!(described.data_address, Some(data));
        assert_eq!(elements, ["1", "2", "3", "4", "5", "6"]);
        // One read of the header; the summary reads the elements, and the page reads them
        // once for all six nodes instead of once per node.
        assert_eq!(reads, [(header, 24), (data, 6), (data, 6)], "{reads:x?}");
    }
}
