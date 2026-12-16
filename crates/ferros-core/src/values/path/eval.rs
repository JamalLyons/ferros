//! Evaluate a parsed path against a stopped program.
//!
//! # Map of this file
//!
//! - `---- Evaluation types ----`: `Storage`, `Place`, `evaluate` (the evaluated value the caller formats).
//! - `---- Evaluator ----`: `Evaluator`, `Value`, `Slice`, `Shape`, the type-name prefixes and
//!   `starts_with_any` (one step per path segment: `field`, `index`, `deref`,
//!   `auto_deref`, and the wrapper layouts they follow).
//! - `---- Helpers ----`: `member_named`, `raw_pointer_hint`, `check_bounds`, `child`.

use gimli::RunTimeEndian;

use super::{Expr, IndexLiteral, Path, PathError};
use crate::error::Result as DebuggerResult;
use crate::types::Address;
use crate::values::format::{FormatOptions, ValueFormatter, ValueView, unsigned};
use crate::values::location::value_size;
use crate::values::pretty::{
    CollectionKind, MapKind, SharedPointee, SharedTarget, fat_pointer, follow_shared, heap_layout, list_layout, ring_layout,
    variant_for_tag, variant_label, variant_payload, vec_layout,
};
use crate::values::types::{Member, PointerKind, RustEnum, TypeId, TypeKind, TypeTable, Variant};

// ---- Evaluation types ----
/// Where an evaluated value's bytes are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Storage
{
    /// Bytes already read, with the address of the first when memory-backed.
    Bytes(Vec<u8>, Option<Address>),
    /// Unread target memory at this runtime address.
    Memory(Address),
}

/// A typed value a path selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place
{
    pub(crate) ty: TypeId,
    pub(crate) storage: Storage,
}

/// Evaluate `path` from `root`, the value of [`super::Path::root`], in one image's types.
pub(crate) fn evaluate(
    path: &Path,
    root: Place,
    types: &TypeTable,
    endian: RunTimeEndian,
    read: &mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
) -> Result<Place, PathError>
{
    let mut evaluator = Evaluator { types, endian, read };
    match evaluator.eval(&path.expr, Value::Place(root))? {
        Value::Place(place) => Ok(place),
        Value::Slice(slice) => {
            // Only a dereference produces unsized contents.
            let whole = match &path.expr {
                Expr::Deref(inner) => format!("print `{inner}` whole or "),
                _ => String::new(),
            };
            Err(PathError::at(
                &path.expr,
                format!("{} is unsized; {whole}index it", evaluator.slice_name(&slice)),
            ))
        }
    }
}

// ---- Evaluator ----
struct Evaluator<'a>
{
    types: &'a TypeTable,
    endian: RunTimeEndian,
    read: &'a mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
}

/// A value part way through a path: a typed place, or the unsized contents of a slice or
/// string, which DWARF has no type for.
#[derive(Clone)]
enum Value
{
    Place(Place),
    Slice(Slice),
}

/// `len` elements of `element` at `data`. `text` marks the bytes of a `str`.
#[derive(Clone, Copy)]
struct Slice
{
    data: Address,
    len: u64,
    element: TypeId,
    text: bool,
}

/// What a value is to the path operations, after typedefs and qualifiers.
enum Shape
{
    Members,
    Array(TypeId, u64),
    /// A slice reference, `Box<[T]>`, `Vec`, `String` or string reference.
    Elements,
    Collection(CollectionKind),
    Map(MapKind),
    Pointer(PointerKind, Option<TypeId>),
    /// `*const [T]`, `*mut [T]`, `*const str` or `*mut str`.
    RawSlice,
    /// `Rc` or `Arc`, or with `weak`, their `Weak`.
    Shared
    {
        weak: bool,
    },
    Pin,
    Cell,
    Cow,
    Other,
}

const STRING_NAME: &str = "alloc::string::String";
const SHARED_NAMES: &[&str] = &["alloc::rc::Rc<", "alloc::sync::Arc<"];
const WEAK_NAMES: &[&str] = &["alloc::rc::Weak<", "alloc::sync::Weak<"];
const CELL_NAMES: &[&str] = &["core::cell::Cell<", "core::cell::RefCell<"];
const RAW_SLICE_NAMES: &[&str] = &["*const [", "*mut [", "*const str", "*mut str"];
const PIN_NAME: &str = "core::pin::Pin<";
const COW_NAME: &str = "alloc::borrow::Cow<";

fn starts_with_any(name: &str, prefixes: &[&str]) -> bool
{
    prefixes.iter().any(|prefix| name.starts_with(prefix))
}

impl Evaluator<'_>
{
    fn eval(&mut self, expr: &Expr, root: Value) -> Result<Value, PathError>
    {
        match expr {
            Expr::Variable(_) => Ok(root),
            Expr::Field(base, name) => {
                let value = self.eval(base, root)?;
                self.field_through(expr, base, value, name, 16, 0).map(Value::Place)
            }
            Expr::Index(base, index, _) => {
                let value = self.eval(base, root)?;
                let (value, derefs) = self.auto_deref(base, value)?;
                self.index(expr, value, index, derefs).map(Value::Place)
            }
            Expr::Deref(inner) => {
                let value = self.eval(inner, root)?;
                self.deref(expr, value)
            }
        }
    }

    fn type_name(&self, ty: TypeId) -> String
    {
        self.types
            .get(ty)
            .and_then(|ty| ty.name.clone())
            .unwrap_or_else(|| "a value of unknown type".to_owned())
    }

    fn slice_name(&self, slice: &Slice) -> String
    {
        if slice.text {
            "str".to_owned()
        } else {
            format!("[{}]", self.type_name(slice.element))
        }
    }

    fn shape(&self, ty: TypeId) -> Shape
    {
        let Some(ty) = self.types.get(self.types.strip_aliases(ty)) else {
            return Shape::Other;
        };
        if let Some(kind) = CollectionKind::of(&ty) {
            return Shape::Collection(kind);
        }
        if let Some(kind) = MapKind::indexable(&ty) {
            return Shape::Map(kind);
        }
        let name = ty.name.as_deref().unwrap_or_default();
        match &ty.kind {
            TypeKind::Pointer(pointer) => Shape::Pointer(pointer.kind, pointer.pointee),
            TypeKind::Array(array) => match (array.element, array.lengths.as_slice()) {
                (Some(element), [Some(len)]) => Shape::Array(element, *len),
                _ => Shape::Other,
            },
            TypeKind::Enum(_) if name.starts_with(COW_NAME) => Shape::Cow,
            TypeKind::Struct(_)
                if name.starts_with("alloc::vec::Vec<")
                    || name == STRING_NAME
                    || name.starts_with("&[")
                    || name.starts_with("&mut [")
                    || matches!(name, "&str" | "&mut str")
                    || name
                        .strip_prefix("alloc::boxed::Box<")
                        .is_some_and(|boxed| boxed.starts_with('[') || boxed == "str>" || boxed.starts_with("str,")) =>
            {
                Shape::Elements
            }
            TypeKind::Struct(_) if starts_with_any(name, RAW_SLICE_NAMES) => Shape::RawSlice,
            TypeKind::Struct(_) if starts_with_any(name, SHARED_NAMES) => Shape::Shared { weak: false },
            TypeKind::Struct(_) if starts_with_any(name, WEAK_NAMES) => Shape::Shared { weak: true },
            TypeKind::Struct(_) if name.starts_with(PIN_NAME) => Shape::Pin,
            TypeKind::Struct(_) if starts_with_any(name, CELL_NAMES) => Shape::Cell,
            TypeKind::Struct(_) | TypeKind::Tuple(_) | TypeKind::Union(_) if !ty.declaration => Shape::Members,
            _ => Shape::Other,
        }
    }

    /// One automatic dereference: through a reference, a `Box`, an `Rc` or `Arc`, a `Pin`,
    /// a cell or a `Cow`. Returns the value and the number of explicit dereferences the
    /// step adds to a hint. A `Pin` and a borrowed `Cow` dereference their pointer in the
    /// same explicit step. `None` when `value` cannot be automatically dereferenced.
    fn auto_deref_step(&mut self, expr: &Expr, value: &Value) -> Option<Result<(Value, usize), PathError>>
    {
        let Value::Place(place) = value else {
            return None;
        };
        Some(match self.shape(place.ty) {
            Shape::Pointer(PointerKind::Reference { .. } | PointerKind::Box, Some(_)) | Shape::Shared { weak: false } => {
                self.deref(expr, value.clone()).map(|value| (value, 1))
            }
            Shape::Pin => self.pinned_pointer(expr, place).map(|ptr| (Value::Place(ptr), 0)),
            Shape::Cell => self.cell_value(expr, place).map(|payload| (Value::Place(payload), 1)),
            Shape::Cow => self
                .cow_payload(expr, place)
                .map(|(payload, borrowed)| (Value::Place(payload), usize::from(!borrowed))),
            _ => return None,
        })
    }

    /// Look through every automatic dereference to the value an index applies to.
    fn auto_deref(&mut self, expr: &Expr, mut value: Value) -> Result<(Value, usize), PathError>
    {
        // Bound the walk so a malformed self-referential pointer type cannot loop.
        let mut derefs = 0;
        for _ in 0..16 {
            match self.auto_deref_step(expr, &value) {
                Some(next) => {
                    let (target, explicit) = next?;
                    value = target;
                    derefs += explicit;
                }
                None => break,
            }
        }
        Ok((value, derefs))
    }

    /// Field `name` of `value` or of what it automatically dereferences to. As in Rust, the
    /// innermost value with the field wins, so `rc.name` is the payload's `name`; a field
    /// only the wrapper has, such as a `Cell`'s `value`, a `Pin`'s `pointer` or a `Cow`'s
    /// `.0`, is the wrapper's. Only a missing field falls back to the wrapper; a failure to
    /// read, dereference or lay out the inner value is the error. An error names the
    /// innermost value.
    fn field_through(
        &mut self,
        expr: &Expr,
        base: &Expr,
        value: Value,
        name: &str,
        depth: usize,
        derefs: usize,
    ) -> Result<Place, PathError>
    {
        let inner = match self.auto_deref_step(base, &value) {
            Some(inner) if depth > 0 => inner,
            _ => return self.field(expr, value, name, derefs),
        };
        let error = match inner
            .and_then(|(inner, explicit)| self.field_through(expr, base, inner, name, depth - 1, derefs + explicit))
        {
            Ok(place) => return Ok(place),
            Err(error) if error.missing_field => error,
            Err(error) => return Err(error),
        };
        self.field(expr, value, name, derefs).map_err(|_| error)
    }

    fn field(&mut self, expr: &Expr, value: Value, name: &str, derefs: usize) -> Result<Place, PathError>
    {
        let place = match value {
            Value::Place(place) => place,
            Value::Slice(slice) => {
                return Err(PathError::no_field(
                    expr,
                    format!("{} has no fields", self.slice_name(&slice)),
                ));
            }
        };
        let ty = self.types.strip_aliases(place.ty);
        let fields = match self.types.get(ty).map(|ty| (ty.kind.clone(), ty.declaration)) {
            Some((TypeKind::Struct(fields) | TypeKind::Tuple(fields) | TypeKind::Union(fields), false)) => fields,
            Some((TypeKind::Enum(layout), _)) => return self.variant_field(expr, place, ty, &layout, name),
            _ => {
                let hint = raw_pointer_hint(expr, &self.shape(ty), derefs);
                return Err(PathError::no_field(
                    expr,
                    format!("{} has no fields{hint}", self.type_name(ty)),
                ));
            }
        };
        let member = member_named(&fields.members, name).ok_or_else(|| {
            let hint = raw_pointer_hint(expr, &self.shape(ty), derefs);
            PathError::no_field(expr, format!("no field `{name}` in {}{hint}", self.type_name(ty)))
        })?;
        self.member_place(expr, &place, member, 0)
    }

    /// Field `name` of the variant a Rust enum holds. A field only another variant has
    /// is an error naming both variants.
    fn variant_field(
        &mut self,
        expr: &Expr,
        place: Place,
        ty: TypeId,
        layout: &RustEnum,
        name: &str,
    ) -> Result<Place, PathError>
    {
        // Read only the discriminant, so a large enum whose active variant is small stays
        // inside the value cap.
        // A discriminant without a readable layout falls through to the shared error.
        let tag = match layout
            .discriminant
            .as_ref()
            .and_then(|discriminant| self.member_place(expr, &place, discriminant, 0).ok())
        {
            Some(tag) => Some(self.load(expr, &tag)?),
            None => None,
        };
        let variant = variant_for_tag(layout, tag.as_deref(), self.endian)
            .map_err(|error| PathError::at(expr, format!("cannot read the variant of {}: {error}", self.type_name(ty))))?;
        let enum_name = self.types.get(ty).and_then(|ty| ty.name.clone());
        let enum_name = enum_name.as_deref();
        // A variant's field and the offset its member offset is from: the payload struct's
        // own member, when rustc wraps the fields in one.
        let find = |variant: &Variant| -> Option<(Member, Option<u64>)> {
            match variant_payload(variant, enum_name, self.types) {
                Some(payload) => Some((member_named(payload.fields(), name)?.clone(), payload.member.offset)),
                None => Some((member_named(&variant.members, name)?.clone(), Some(0))),
            }
        };
        if let Some((member, base)) = find(variant) {
            let base = base.ok_or_else(|| PathError::at(expr, "field layout unknown"))?;
            return self.member_place(expr, &place, &member, base);
        }
        let variant_name = |variant: &Variant| variant_label(variant, enum_name, self.types);
        let others: Vec<_> = layout
            .variants
            .iter()
            .filter(|other| !std::ptr::eq(*other, variant) && find(other).is_some())
            .map(variant_name)
            .collect();
        let active = variant_name(variant);
        let reason = if others.is_empty() {
            format!("no field `{name}` in {}::{active}", self.type_name(ty))
        } else {
            format!("{} is {active}, not {}", self.type_name(ty), others.join(" or "))
        };
        Err(PathError::no_field(expr, reason))
    }

    /// The value of `member`, whose offset is from `base` bytes into `place`.
    fn member_place(&self, expr: &Expr, place: &Place, member: &Member, base: u64) -> Result<Place, PathError>
    {
        let missing = || PathError::at(expr, "field layout unknown");
        if member.bit_size.is_some() {
            return Err(PathError::at(expr, "bit fields are not supported"));
        }
        let member_ty = member.ty.ok_or_else(missing)?;
        let offset = member
            .offset
            .and_then(|offset| offset.checked_add(base))
            .ok_or_else(missing)?;
        let size = self.types.get(member_ty).and_then(|ty| ty.size).ok_or_else(missing)?;
        child(expr, place, member_ty, offset, size)
    }

    /// The struct member `name` of `place`, whose layout the caller expects.
    fn named_member(&self, expr: &Expr, place: &Place, names: &[&str]) -> Result<Place, PathError>
    {
        let ty = self.types.strip_aliases(place.ty);
        let member = match self.types.get(ty).map(|ty| ty.kind.clone()) {
            Some(TypeKind::Struct(fields)) => names.iter().find_map(|name| fields.member(name).cloned()),
            _ => None,
        };
        let member =
            member.ok_or_else(|| PathError::at(expr, format!("unrecognized layout of {}", self.type_name(place.ty))))?;
        self.member_place(expr, place, &member, 0)
    }

    /// The pointer a `Pin` holds.
    fn pinned_pointer(&self, expr: &Expr, place: &Place) -> Result<Place, PathError>
    {
        self.named_member(expr, place, &["pointer", "__pointer"])
    }

    /// The value inside a `Cell` or `RefCell`: its `UnsafeCell`'s value.
    fn cell_value(&self, expr: &Expr, place: &Place) -> Result<Place, PathError>
    {
        let unsafe_cell = self.named_member(expr, place, &["value"])?;
        self.named_member(expr, &unsafe_cell, &["value"])
    }

    /// The field of a `Cow`'s active variant, and whether that variant is `Borrowed`.
    fn cow_payload(&mut self, expr: &Expr, place: &Place) -> Result<(Place, bool), PathError>
    {
        let ty = self.types.strip_aliases(place.ty);
        let Some(TypeKind::Enum(layout)) = self.types.get(ty).map(|ty| ty.kind.clone()) else {
            return Err(PathError::at(expr, format!("unrecognized layout of {}", self.type_name(ty))));
        };
        let tag = match layout
            .discriminant
            .as_ref()
            .and_then(|discriminant| self.member_place(expr, place, discriminant, 0).ok())
        {
            Some(tag) => Some(self.load(expr, &tag)?),
            None => None,
        };
        let variant = variant_for_tag(&layout, tag.as_deref(), self.endian)
            .map_err(|error| PathError::at(expr, format!("cannot read the variant of {}: {error}", self.type_name(ty))))?;
        let borrowed = variant.name.as_deref() == Some("Borrowed");
        let enum_name = self.types.get(ty).and_then(|ty| ty.name.clone());
        let (member, base) = match variant_payload(variant, enum_name.as_deref(), self.types) {
            Some(payload) => (member_named(payload.fields(), "0").cloned(), payload.member.offset),
            None => (member_named(&variant.members, "0").cloned(), Some(0)),
        };
        let (Some(member), Some(base)) = (member, base) else {
            return Err(PathError::at(expr, format!("unrecognized layout of {}", self.type_name(ty))));
        };
        Ok((self.member_place(expr, place, &member, base)?, borrowed))
    }

    fn index(&mut self, expr: &Expr, value: Value, literal: &IndexLiteral, derefs: usize) -> Result<Place, PathError>
    {
        let index = || match literal {
            IndexLiteral::Integer {
                magnitude,
                negative: false,
            } => u64::try_from(*magnitude).map_err(|_| PathError::at(expr, "positional index exceeds u64")),
            _ => Err(PathError::at(expr, "a positional index must be a non-negative integer")),
        };
        let place = match value {
            Value::Place(place) => place,
            Value::Slice(slice) => return self.slice_element(expr, &slice, index()?),
        };
        match self.shape(place.ty) {
            Shape::Array(element, len) => {
                let index = index()?;
                check_bounds(expr, index, len)?;
                let size = self.element_size(expr, element)?;
                let offset = index
                    .checked_mul(size)
                    .ok_or_else(|| PathError::at(expr, "element offset overflows"))?;
                child(expr, &place, element, offset, size)
            }
            Shape::Elements => {
                let index = index()?;
                let slice = self.elements(expr, &place)?;
                self.slice_element(expr, &slice, index)
            }
            Shape::Collection(kind) => self.collection_element(expr, &place, kind, index()?),
            Shape::Map(kind) => {
                let bytes = self.load(expr, &place)?;
                let view = ValueView {
                    ty: self.types.strip_aliases(place.ty),
                    bytes: &bytes,
                    address: None,
                };
                let mut reader = ValueFormatter::reading(self.types, self.endian, FormatOptions::default(), self.read);
                let (ty, address) = kind
                    .lookup(view, literal, &mut reader)
                    .map_err(|reason| PathError::at(expr, reason))?;
                Ok(Place {
                    ty,
                    storage: Storage::Memory(address),
                })
            }
            shape => {
                let hint = raw_pointer_hint(expr, &shape, derefs);
                Err(PathError::at(
                    expr,
                    format!("cannot index {}{hint}", self.type_name(place.ty)),
                ))
            }
        }
    }

    fn collection_element(
        &mut self,
        expr: &Expr,
        place: &Place,
        kind: CollectionKind,
        index: u64,
    ) -> Result<Place, PathError>
    {
        let bytes = self.load(expr, place)?;
        let view = ValueView {
            ty: self.types.strip_aliases(place.ty),
            bytes: &bytes,
            address: None,
        };
        let layout_error = || PathError::at(expr, format!("unrecognized layout of {}", self.type_name(place.ty)));
        let (ty, address) = match kind {
            CollectionKind::VecDeque => {
                let ring = ring_layout(view, self.types, self.endian).ok_or_else(layout_error)?;
                ring.check().map_err(|reason| PathError::at(expr, reason))?;
                check_bounds(expr, index, ring.len)?;
                let address = ring.element_address(index).map_err(|reason| PathError::at(expr, reason))?;
                (ring.element, address)
            }
            CollectionKind::LinkedList => {
                let list = list_layout(view, self.types, self.endian).ok_or_else(layout_error)?;
                check_bounds(expr, index, list.len)?;
                let mut reader = ValueFormatter::reading(self.types, self.endian, FormatOptions::default(), self.read);
                let address = list
                    .element_address(index, &mut reader)
                    .map_err(|reason| PathError::at(expr, reason))?;
                (list.element, address)
            }
            CollectionKind::BinaryHeap => {
                let heap = heap_layout(view, self.types, self.endian).ok_or_else(layout_error)?;
                if heap.len > heap.capacity {
                    return Err(PathError::at(
                        expr,
                        format!(
                            "corrupt BinaryHeap layout: length {} exceeds capacity {}",
                            heap.len, heap.capacity
                        ),
                    ));
                }
                let slice = Slice {
                    data: heap.address,
                    len: heap.len,
                    element: heap.element,
                    text: false,
                };
                return self.slice_element(expr, &slice, index);
            }
        };
        Ok(Place {
            ty,
            storage: Storage::Memory(address),
        })
    }

    /// The contents of a slice reference, `Box<[T]>`, `Vec`, `String` or string reference.
    fn elements(&mut self, expr: &Expr, place: &Place) -> Result<Slice, PathError>
    {
        let bytes = self.load(expr, place)?;
        let ty = self.types.strip_aliases(place.ty);
        let view = ValueView {
            ty,
            bytes: &bytes,
            address: None,
        };
        let name = self.types.get(ty).and_then(|ty| ty.name.clone());
        let text = matches!(name.as_deref(), Some(STRING_NAME | "&str" | "&mut str"))
            || name
                .as_deref()
                .and_then(|name| name.strip_prefix("alloc::boxed::Box<"))
                .is_some_and(|boxed| boxed == "str>" || boxed.starts_with("str,"));
        // A String is a Vec<u8>.
        let vec = match self.types.get(ty).map(|ty| ty.kind.clone()) {
            Some(TypeKind::Struct(fields)) if name.as_deref() == Some(STRING_NAME) => fields
                .member("vec")
                .and_then(|member| view.member(member, self.types))
                .and_then(|vec| vec_layout(vec, self.types, self.endian)),
            _ => vec_layout(view, self.types, self.endian),
        };
        let layout = match vec {
            Some(vec) if vec.len > vec.capacity => {
                return Err(PathError::at(
                    expr,
                    format!("length {} exceeds capacity {}", vec.len, vec.capacity),
                ));
            }
            Some(vec) => Some((vec.address, vec.len, vec.element)),
            None => fat_pointer(view, self.types, self.endian),
        };
        let (data, len, element) =
            layout.ok_or_else(|| PathError::at(expr, format!("unrecognized layout of {}", self.type_name(place.ty))))?;
        Ok(Slice {
            data,
            len,
            element,
            text,
        })
    }

    fn slice_element(&self, expr: &Expr, slice: &Slice, index: u64) -> Result<Place, PathError>
    {
        check_bounds(expr, index, slice.len)?;
        if slice.data == Address::ZERO {
            return Err(PathError::at(expr, "null element data pointer"));
        }
        let size = self.element_size(expr, slice.element)?;
        let address = index
            .checked_mul(size)
            .and_then(|offset| slice.data.checked_add(offset))
            .ok_or_else(|| PathError::at(expr, "element address overflows"))?;
        Ok(Place {
            ty: slice.element,
            storage: Storage::Memory(address),
        })
    }

    fn deref(&mut self, expr: &Expr, value: Value) -> Result<Value, PathError>
    {
        let mut place = match value {
            Value::Place(place) => place,
            Value::Slice(slice) => {
                return Err(PathError::at(expr, format!("cannot dereference {}", self.slice_name(&slice))));
            }
        };
        // `*pin` dereferences the pointer the Pin holds. Bound nested pins.
        for _ in 0..16 {
            if !matches!(self.shape(place.ty), Shape::Pin) {
                break;
            }
            place = self.pinned_pointer(expr, &place)?;
        }
        let (kind, pointee) = match self.shape(place.ty) {
            Shape::Pointer(kind @ (PointerKind::Reference { .. } | PointerKind::Raw { .. } | PointerKind::Box), pointee) => {
                (kind, pointee)
            }
            Shape::Elements => return self.elements(expr, &place).map(Value::Slice),
            Shape::RawSlice => {
                // The pointer may dangle; only an index reads through it.
                let bytes = self.load(expr, &place)?;
                let view = ValueView {
                    ty: self.types.strip_aliases(place.ty),
                    bytes: &bytes,
                    address: None,
                };
                let (data, len, element) = fat_pointer(view, self.types, self.endian)
                    .ok_or_else(|| PathError::at(expr, format!("unrecognized layout of {}", self.type_name(place.ty))))?;
                if data == Address::ZERO {
                    return Err(PathError::at(expr, "null pointer"));
                }
                let text = self
                    .types
                    .get(self.types.strip_aliases(place.ty))
                    .and_then(|ty| ty.name.clone())
                    .is_some_and(|name| name.ends_with(" str"));
                return Ok(Value::Slice(Slice {
                    data,
                    len,
                    element,
                    text,
                }));
            }
            Shape::Shared { weak } => return self.follow_shared(expr, &place, weak),
            Shape::Cell => return self.cell_value(expr, &place).map(Value::Place),
            Shape::Cow => {
                // What Borrowed points to, or what Owned owns. A borrowed `str` or slice
                // stays its reference, which prints whole.
                let (payload, borrowed) = self.cow_payload(expr, &place)?;
                if borrowed && let Value::Place(target) = self.deref(expr, Value::Place(payload.clone()))? {
                    return Ok(Value::Place(target));
                }
                return Ok(Value::Place(payload));
            }
            _ => {
                return Err(PathError::at(
                    expr,
                    format!("cannot dereference {}", self.type_name(place.ty)),
                ));
            }
        };
        let pointee = pointee.ok_or_else(|| PathError::at(expr, "pointee type unknown"))?;
        let bytes = self.load(expr, &place)?;
        let address = (bytes.len() <= 8)
            .then(|| unsigned(&bytes, self.endian))
            .flatten()
            .and_then(|raw| u64::try_from(raw).ok())
            .ok_or_else(|| PathError::at(expr, "invalid pointer bytes"))?;
        if address == 0 {
            let what = match kind {
                PointerKind::Reference { .. } => "reference",
                PointerKind::Box => "Box pointer",
                _ => "pointer",
            };
            return Err(PathError::at(expr, format!("null {what}")));
        }
        Ok(Value::Place(Place {
            ty: pointee,
            storage: Storage::Memory(Address::new(address)),
        }))
    }

    /// The payload of an `Rc`, `Arc` or live `Weak`.
    fn follow_shared(&mut self, expr: &Expr, place: &Place, weak: bool) -> Result<Value, PathError>
    {
        let bytes = self.load(expr, place)?;
        let view = ValueView {
            ty: self.types.strip_aliases(place.ty),
            bytes: &bytes,
            address: None,
        };
        let types = self.types;
        let read = &mut *self.read;
        let mut read = |address, len| read(address, len).map_err(|error| error.to_string());
        let target = follow_shared(view, types, self.endian, &mut read)
            .ok_or_else(|| PathError::at(expr, format!("unrecognized layout of {}", self.type_name(place.ty))))?
            .map_err(|reason| PathError::at(expr, reason))?;
        let name = if weak { "Weak" } else { "shared" };
        let (address, pointee) = match target {
            SharedTarget::Null => return Err(PathError::at(expr, format!("null {name} pointer"))),
            SharedTarget::Dangling if weak => return Err(PathError::at(expr, "dangling Weak")),
            SharedTarget::Dangling => {
                return Err(PathError::at(expr, "shared allocation has no strong owners"));
            }
            SharedTarget::Live { address, pointee } => (address, pointee),
        };
        Ok(match pointee {
            SharedPointee::Sized(ty) => Value::Place(Place {
                ty,
                storage: Storage::Memory(address),
            }),
            SharedPointee::Slice(element, len) | SharedPointee::ByteStr(element, len, _) => Value::Slice(Slice {
                data: address,
                len,
                element,
                text: false,
            }),
            SharedPointee::Str(len) => Value::Slice(Slice {
                data: address,
                len,
                element: self
                    .types
                    .type_named("u8")
                    .ok_or_else(|| PathError::at(expr, "type u8 unknown"))?,
                text: true,
            }),
        })
    }

    fn element_size(&self, expr: &Expr, element: TypeId) -> Result<u64, PathError>
    {
        self.types
            .get(element)
            .and_then(|ty| ty.size)
            .ok_or_else(|| PathError::at(expr, "element size unknown"))
    }

    /// The whole value's bytes.
    fn load(&mut self, expr: &Expr, place: &Place) -> Result<Vec<u8>, PathError>
    {
        match &place.storage {
            Storage::Bytes(bytes, _) => Ok(bytes.clone()),
            Storage::Memory(address) => {
                let size = value_size(self.types.get(place.ty).and_then(|ty| ty.size))
                    .map_err(|reason| PathError::at(expr, reason.to_string()))?;
                let bytes = (self.read)(*address, size).map_err(|error| PathError::at(expr, error.to_string()))?;
                if bytes.len() != size {
                    return Err(PathError::at(
                        expr,
                        format!("expected {size} bytes at {address}, read {}", bytes.len()),
                    ));
                }
                Ok(bytes)
            }
        }
    }
}

// ---- Helpers ----
/// The member named `name`. Rust names tuple and tuple-struct fields `__0`, `__1`, ...
fn member_named<'m>(members: &'m [Member], name: &str) -> Option<&'m Member>
{
    let named = |wanted: &str| members.iter().find(|member| member.name.as_deref() == Some(wanted));
    named(name).or_else(|| {
        name.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| named(&format!("__{name}")))
            .flatten()
    })
}

/// Raw pointers and `Weak` are not dereferenced implicitly. Suggest the explicit form.
fn raw_pointer_hint(expr: &Expr, shape: &Shape, derefs: usize) -> String
{
    let what = match shape {
        Shape::Pointer(PointerKind::Raw { .. }, _) | Shape::RawSlice => "raw pointer",
        Shape::Shared { weak: true } => "Weak",
        _ => return String::new(),
    };
    let dereference = |base: &Expr| (0..=derefs).fold(Box::new(base.clone()), |base, _| Box::new(Expr::Deref(base)));
    let explicit = match expr {
        Expr::Field(base, name) => Expr::Field(dereference(base), name.clone()),
        Expr::Index(base, index, literal) => Expr::Index(dereference(base), index.clone(), literal.clone()),
        _ => return String::new(),
    };
    format!("; dereference the {what} first, as in `{explicit}`")
}

fn check_bounds(expr: &Expr, index: u64, len: u64) -> Result<(), PathError>
{
    if index >= len {
        return Err(PathError::at(
            expr,
            format!("index {index} is out of bounds for length {len}"),
        ));
    }
    Ok(())
}

fn child(expr: &Expr, place: &Place, ty: TypeId, offset: u64, size: u64) -> Result<Place, PathError>
{
    let storage = match &place.storage {
        Storage::Memory(address) => Storage::Memory(
            address
                .checked_add(offset)
                .ok_or_else(|| PathError::at(expr, "address overflows"))?,
        ),
        Storage::Bytes(bytes, address) => {
            let bytes = usize::try_from(offset)
                .ok()
                .zip(offset.checked_add(size).and_then(|end| usize::try_from(end).ok()))
                .and_then(|(start, end)| bytes.get(start..end))
                .ok_or_else(|| PathError::at(expr, "value bytes missing"))?
                .to_vec();
            let address = match address {
                Some(address) => Some(
                    address
                        .checked_add(offset)
                        .ok_or_else(|| PathError::at(expr, "address overflows"))?,
                ),
                None => None,
            };
            Storage::Bytes(bytes, address)
        }
    };
    Ok(Place { ty, storage })
}
