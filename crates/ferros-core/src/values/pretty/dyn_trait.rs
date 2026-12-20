//! Render Rust trait objects using their vtable's concrete type.

use std::sync::Arc;

use gimli::RunTimeEndian;

use super::futures::coroutine_for_resume;
use super::{BOX_NAME, PrettyPrinter, field, raw_layout, thin_pointer, word};
use crate::symbols::BinaryImage;
use crate::symbols::functions::{find_top, group_end};
use crate::types::Address;
use crate::values::format::{ELLIPSIS, ValueFormatter, ValueView};
use crate::values::path::{Place, Storage};
use crate::values::tree::{self, Children};
use crate::values::types::{Type, TypeId, TypeKind, TypeTable};

pub(super) struct DynTraitPrinter;

impl PrettyPrinter for DynTraitPrinter
{
    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        matches!(ty.kind, TypeKind::Struct(_))
            && ty.name.as_deref().is_some_and(|name| {
                name.starts_with("&dyn ")
                    || name.starts_with("&mut dyn ")
                    || name.strip_prefix(BOX_NAME).is_some_and(|boxed| boxed.starts_with("dyn "))
            })
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let Some((data, erased, metadata)) = DynMetadata::from_pointer(value, formatter.types(), formatter.endian()) else {
            return raw_layout(value, formatter);
        };
        metadata.format_at(data, erased, formatter)
    }

    // The concrete value, when its type is in the table the tree's places are read with.
    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let (data, erased, metadata) = DynMetadata::from_pointer(value, formatter.types(), formatter.endian())?;
        let (_, types, ty, _) = metadata.concrete(data, erased, formatter)?;
        if !std::ptr::eq(Arc::as_ptr(&types), formatter.types()) {
            return None;
        }
        Children::pointee(ty, data)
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

/// Metadata shared by a trait object pointer and pointers to structs with a trait object tail.
pub(super) struct DynMetadata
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

    pub(super) fn alignment(&self, formatter: &mut ValueFormatter<'_>) -> Option<u64>
    {
        let Self { address, width, .. } = *self;
        if address == Address::ZERO {
            return None;
        }
        // The header stores drop glue, size, then alignment.
        let entry = address.checked_add(2 * width as u64)?;
        let align = word(&formatter.read_memory(entry, width).ok()?, formatter.endian())?;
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
    let principal = erased.name.as_deref()?.strip_prefix("dyn ")?;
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
            .is_some_and(|(_, previous, id)| !Arc::ptr_eq(previous, &types) || *id != ty)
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
    let name = image.function_name_at(address)?;
    let types = image.type_table().ok()?;
    let ty = impl_type(name, principal, types).or_else(|| resume_type(name, principal, types))?;
    let concrete = types.get(ty)?;
    (!concrete.declaration && concrete.size == Some(size) && concrete.alignment.is_none_or(|alignment| alignment == align))
        .then(|| (image.clone(), types.clone(), ty))
}

/// The implementing type of `name`, a method `<T as Principal>::method`.
fn impl_type(name: &str, principal: &str, types: &TypeTable) -> Option<TypeId>
{
    let end = group_end(name)?;
    let qualifier = name
        .get(1..end)
        .filter(|_| name.starts_with('<') && name.get(end + 1..).is_some_and(|rest| rest.starts_with("::")))?;
    let separator = find_top(qualifier, " as ")?;
    if qualifier.get(separator + " as ".len()..)? != principal {
        return None;
    }
    types.type_named(qualifier.get(..separator)?)
}

/// The coroutine whose resume function `name` is, when the vtable is a `dyn Future`'s: an
/// `async fn` or `async` block's vtable holds its resume function (`f::{closure#0}`), not
/// a `<T as Future>::poll` method.
fn resume_type(name: &str, principal: &str, types: &TypeTable) -> Option<TypeId>
{
    let trait_path = principal.split_once('<').map_or(principal, |(path, _)| path);
    if trait_path != FUTURE_TRAIT {
        return None;
    }
    coroutine_for_resume(name, types)
}
