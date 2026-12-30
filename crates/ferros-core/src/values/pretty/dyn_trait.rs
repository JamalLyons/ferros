//! Render Rust trait objects using their vtable's concrete type.

use std::sync::Arc;

use gimli::RunTimeEndian;

use super::futures::{coroutine_for_resume, is_coroutine_type, resume_function};
use super::{BOX_NAME, PrettyPrinter, field, raw_layout, thin_pointer, word};
use crate::symbols::BinaryImage;
use crate::symbols::functions::find_top;
use crate::types::Address;
use crate::values::format::{ELLIPSIS, ValueFormatter, ValueView};
use crate::values::path::{Place, Storage};
use crate::values::tree::{self, Children};
use crate::values::types::{
    DieOffset, Receiver, Type, TypeId, TypeKind, TypeTable, has_no_path, implementation, is_identifier, mentions_local_item,
    name_with_crate_ids,
};

/// Whether a type name starts with a trait object: `dyn A`, or `(dyn A + B)` as rustc writes
/// one with several bounds behind a pointer.
fn names_trait_object(name: &str) -> bool
{
    name.starts_with("dyn ") || name.starts_with("(dyn ")
}

/// Whether `ty` is a trait object itself, not a pointer to one.
pub(super) fn is_trait_object(ty: &Type) -> bool
{
    ty.name.as_deref().is_some_and(names_trait_object)
}

pub(super) struct DynTraitPrinter;

impl PrettyPrinter for DynTraitPrinter
{
    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        matches!(ty.kind, TypeKind::Struct(_))
            && ty.name.as_deref().is_some_and(|name| {
                ["&mut ", "&", BOX_NAME]
                    .iter()
                    .find_map(|pointer| name.strip_prefix(pointer))
                    .is_some_and(names_trait_object)
            })
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let Some((data, erased, metadata)) = DynMetadata::from_pointer(value, formatter.types(), formatter.endian()) else {
            return raw_layout(value, formatter);
        };
        metadata.format_at(data, erased, formatter)
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let (data, erased, metadata) = DynMetadata::from_pointer(value, formatter.types(), formatter.endian())?;
        metadata.children_at(data, erased, formatter)
    }
}

/// The concrete value the trait object pointer at `place` points to, when its type is in
/// another image than the formatter's types (a `Box<dyn Future>` whose coroutine a loaded
/// library defines): that image, its type table, and the value, typed in that table.
pub(super) fn foreign_pointee(
    place: &Place,
    formatter: &mut ValueFormatter<'_>,
) -> Option<(Arc<BinaryImage>, Arc<TypeTable>, Place)>
{
    let types = formatter.types();
    let id = types.strip_aliases(place.ty);
    if !DynTraitPrinter.matches(&*types.get(id)?, types) {
        return None;
    }
    let bytes = tree::load(place, formatter)?;
    let view = ValueView {
        ty: id,
        bytes: &bytes,
        address: tree::address(place),
    };
    let (data, erased, metadata) = DynMetadata::from_pointer(view, formatter.types(), formatter.endian())?;
    let (image, types, ty, _) = metadata.concrete(data, erased, formatter)?;
    if std::ptr::eq(Arc::as_ptr(&types), formatter.types()) {
        return None;
    }
    let place = Place {
        ty,
        storage: Storage::Memory(data),
    };
    Some((image, types, place))
}

/// The trait whose futures rustc implements with a coroutine's resume function.
const FUTURE_TRAIT: &str = "core::future::future::Future";
/// The traits rustc implements for a closure.
const CLOSURE_TRAITS: [&str; 3] = [
    "core::ops::function::Fn",
    "core::ops::function::FnMut",
    "core::ops::function::FnOnce",
];

/// Metadata shared by a trait object pointer and pointers to structs with a trait object tail.
pub(in crate::values) struct DynMetadata
{
    address: Address,
    ty: TypeId,
    width: usize,
}

impl DynMetadata
{
    pub(super) fn from_pointer(
        value: ValueView<'_>,
        types: &TypeTable,
        endian: RunTimeEndian,
    ) -> Option<(Address, TypeId, Self)>
    {
        let (data, pointee) = thin_pointer(field(value, "pointer", types)?, types, endian)?;
        let field = field(value, "vtable", types)?;
        let (address, ty) = thin_pointer(field, types, endian)?;
        Some((
            data,
            pointee,
            Self {
                address,
                ty,
                width: field.bytes.len(),
            },
        ))
    }

    /// The alignment of the concrete type, from the vtable's header.
    pub(super) fn alignment(
        &self,
        endian: RunTimeEndian,
        read: &mut dyn FnMut(Address, usize) -> Result<Vec<u8>, String>,
    ) -> Option<u64>
    {
        let Self { address, width, .. } = *self;
        if address == Address::ZERO {
            return None;
        }
        // The header stores drop glue, size, then alignment.
        let entry = address.checked_add(2 * width as u64)?;
        let align = word(&read(entry, width).ok()?, endian)?;
        align.is_power_of_two().then_some(align)
    }

    /// The concrete type of the object at `data`, the image and table it is in, and whether
    /// it was inferred from the vtable's methods rather than read from the vtable's debug
    /// info.
    fn concrete(
        &self,
        data: Address,
        erased: TypeId,
        formatter: &mut ValueFormatter<'_>,
    ) -> Option<(Arc<BinaryImage>, Arc<TypeTable>, TypeId, bool)>
    {
        let Self {
            address: vtable,
            ty: table_type,
            width,
        } = *self;
        if data == Address::ZERO || vtable == Address::ZERO {
            return None;
        }
        let image = formatter.image_at(vtable)?;
        image
            .type_table()
            .ok()
            .and_then(|types| {
                let ty = types.concrete_type_for_vtable(image.file_address(vtable)?)?;
                let concrete = types.get(ty)?;
                (concrete.size.is_some() && !concrete.declaration).then(|| (image.clone(), types.clone(), ty, false))
            })
            .or_else(|| {
                let types = formatter.types();
                let erased = types.get(types.strip_aliases(erased))?;
                let table_type = types.get(types.strip_aliases(table_type))?;
                let (principal, entries) = method_layout(&erased, &table_type)?;
                from_methods(formatter, vtable, width, entries, principal).map(|(image, types, ty)| (image, types, ty, true))
            })
    }

    /// The concrete value at `data`, when its type is in the table the tree's places are
    /// read with.
    pub(super) fn children_at(&self, data: Address, erased: TypeId, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let (_, types, ty, _) = self.concrete(data, erased, formatter)?;
        if !std::ptr::eq(Arc::as_ptr(&types), formatter.types()) {
            return None;
        }
        Children::pointee(ty, data)
    }

    pub(super) fn format_at(self, data: Address, erased: TypeId, formatter: &mut ValueFormatter<'_>) -> String
    {
        let Some((_, types, ty, inferred)) = self.concrete(data, erased, formatter) else {
            let vtable = self.address;
            return format!("dyn {{ data: {data}, vtable: {vtable} }}");
        };
        let concrete = types.get(ty);
        let rendered = formatter.format_at_in(types, ty, data);
        let rendered = match concrete.as_ref().and_then(|ty| ty.name.as_deref()) {
            Some(name)
                if rendered != ELLIPSIS && !rendered.strip_prefix(name).is_some_and(|rest| rest.starts_with([' ', '('])) =>
            {
                format!("{name} = {rendered}")
            }
            _ => rendered,
        };
        // Optimizers can share a method body between distinct impls and retain only
        // one impl's debug info at the entry, even when the vtables belong to different types.
        if inferred && rendered != ELLIPSIS {
            format!("{rendered} (type inferred from vtable methods)")
        } else {
            rendered
        }
    }
}

fn method_layout<'a>(erased: &'a Type, table: &Type) -> Option<(&'a str, usize)>
{
    let name = erased.name.as_deref()?;
    let name = name.strip_prefix('(').and_then(|name| name.strip_suffix(')')).unwrap_or(name);
    // The bounds after the first are auto traits, which have no methods.
    let principal = name.strip_prefix("dyn ")?;
    let principal = match find_top(principal, " + ") {
        Some(end) => principal.get(..end)?,
        None => principal,
    };
    let TypeKind::Array(layout) = &table.kind else {
        return None;
    };
    let [Some(entries)] = layout.lengths.as_slice() else {
        return None;
    };
    Some((principal, usize::try_from(*entries).ok()?))
}

// On builds without relocated vtable DIEs, look for a method of the principal trait.
// The rustc vtable begins with drop glue, size and alignment. Remaining words may also
// contain supertrait vtables, so require an exact function entry and a matching impl.
fn from_methods(
    formatter: &mut ValueFormatter<'_>,
    vtable: Address,
    width: usize,
    entries: usize,
    principal: &str,
) -> Option<(Arc<BinaryImage>, Arc<TypeTable>, TypeId)>
{
    if entries <= 3 {
        return None;
    }
    let bytes = formatter.read_memory(vtable, width.checked_mul(entries)?).ok()?;
    let mut entries = bytes.chunks_exact(width);
    let endian = formatter.endian();
    let size = word(entries.nth(1)?, endian)?;
    let align = word(entries.next()?, endian)?;
    let mut concrete: Option<(Arc<BinaryImage>, Arc<TypeTable>, TypeId)> = None;
    for entry in entries {
        let address = Address::new(word(entry, endian)?);
        let Some((image, types, ty)) = method_type(formatter, address, principal, size, align) else {
            continue;
        };
        if concrete
            .as_ref()
            .is_some_and(|(_, previous, id)| !Arc::ptr_eq(previous, &types) || !types.same_type(*id, ty))
        {
            return None;
        }
        concrete = Some((image, types, ty));
    }
    concrete
}

fn method_type(
    formatter: &mut ValueFormatter<'_>,
    address: Address,
    principal: &str,
    size: u64,
    align: u64,
) -> Option<(Arc<BinaryImage>, Arc<TypeTable>, TypeId)>
{
    let image = formatter.image_at(address)?;
    let types = image.type_table().ok()?;
    let ty = if CLOSURE_TRAITS.contains(&trait_path(principal))
        && let shims @ [_, ..] = image.closure_shims_at(address)
    {
        closure_type(shims, types)?
    } else {
        let name = image.function_name_at(address)?;
        let method = match implementor(name, principal) {
            Some(named) => Method::Of(named),
            // An `async fn` or `async` block's vtable holds its resume function
            // (`f::{closure#0}`), not a `<T as Future>::poll` method.
            None if trait_path(principal) == FUTURE_TRAIT => resume_function(name).map(|_| Method::Resume(name))?,
            None => return None,
        };
        match self_type(&image, address, method, types)? {
            Some(ty) if types.is_complete(ty) => ty,
            // Another unit can hold the parts that this one leaves out, but only the name says
            // which type there is this one.
            _ => type_by_name(&image, address, method, types, size, align)?,
        }
    };
    let concrete = types.get(ty)?;
    (!concrete.declaration && concrete.size == Some(size) && concrete.alignment.is_none_or(|alignment| alignment == align))
        .then(|| (image.clone(), types.clone(), ty))
}

/// What the name of a function in a vtable says about it.
#[derive(Clone, Copy)]
enum Method<'a>
{
    /// A method `<T as Trait>::method`, with `T`.
    Of(&'a str),
    /// A resume function, with its name.
    Resume(&'a str),
}

/// The type whose method the functions at `address` are, from their own debug info. The inner
/// `None` when none of them has type information; the outer when they do not agree.
fn self_type(image: &BinaryImage, address: Address, method: Method<'_>, types: &TypeTable) -> Option<Option<TypeId>>
{
    let receiver = match method {
        Method::Of(_) => Receiver::Method,
        Method::Resume(_) => Receiver::Resume,
    };
    let mut found = image
        .function_offsets_at(address)
        .map(|offset| types.self_type(DieOffset(offset as u64), receiver));
    let Some(first) = found.next()? else {
        return found.all(|other| other.is_none()).then_some(None);
    };
    if matches!(method, Method::Resume(_)) && !is_coroutine_type(first, types) {
        return None;
    }
    found
        .all(|other| other.is_some_and(|other| types.same_type(first, other)))
        .then_some(Some(first))
}

/// The type whose method the functions at `address` are, when they were built without type
/// information and only their names say so. Two versions of a crate can have types of one
/// name, of which debug info may describe only the wrong one.
fn type_by_name(
    image: &BinaryImage,
    address: Address,
    method: Method<'_>,
    types: &TypeTable,
    size: u64,
    align: u64,
) -> Option<TypeId>
{
    let named = match method {
        Method::Of(name) => types.type_named(name)?,
        Method::Resume(name) => coroutine_for_resume(name, types)?,
    };
    let named = types.get(named)?;
    let name = named.name.as_deref()?;
    let functions = || image.function_offsets_at(address).map(|offset| DieOffset(offset as u64));
    let mut mangled: Vec<String> = functions().filter_map(|function| types.linkage_name(function)).collect();
    if mangled.is_empty() {
        mangled = image.linker_names_at(address);
    }
    let library = types.library(image.function_offsets().map(|offset| DieOffset(offset as u64)));
    if mangled.iter().any(|mangled| !mangled.starts_with("_R")) {
        // Without crate ids (Rust 1.96 or older), the name has the type as the impl's source
        // spells it. In the library's source that is a type of the library.
        let certain = if has_no_path(name) {
            // An impl for its own parameter spells `T`.
            matches!(named.kind, TypeKind::Base(_)) || !is_identifier(name)
        } else {
            library.is_unambiguous(name) && functions().all(|function| types.is_library_source(function) == Some(true))
        };
        return certain.then(|| types.sole_type_named(name, size, align))?;
    }
    let coroutine = matches!(method, Method::Resume(_));
    if mangled.iter().any(|mangled| mentions_local_item(mangled, coroutine)) {
        return None;
    }
    let mut owners = mangled.iter().map(|mangled| name_with_crate_ids(mangled));
    let owner = owners.next()??;
    if owners.any(|other| other.as_ref() != Some(&owner)) {
        return None;
    }
    let owner = match method {
        Method::Of(_) => implementation(&owner)?.0,
        Method::Resume(_) => &owner,
    };
    if library.has_type(owner, name) {
        return types.sole_type_named(name, size, align);
    }
    types.type_of_symbol(name, size, align, owner, &library, coroutine)
}

/// `T` of `name`, a method `<T as Principal>::method`.
fn implementor<'a>(name: &'a str, principal: &str) -> Option<&'a str>
{
    let (ty, of) = implementation(name)?;
    (of == principal).then_some(ty)
}

/// The closure that every function of `shims` calls (see `BinaryImage::closure_shims_at`).
fn closure_type(shims: &[usize], types: &TypeTable) -> Option<TypeId>
{
    let mut closures = shims.iter().map(|&shim| types.self_argument(DieOffset(shim as u64)));
    let first = closures.next()??;
    closures
        .all(|other| other.is_some_and(|other| types.same_type(first, other)))
        .then_some(first)
}

/// `name`, a trait, without its generic arguments.
fn trait_path(name: &str) -> &str
{
    name.split_once('<').map_or(name, |(path, _)| path)
}
