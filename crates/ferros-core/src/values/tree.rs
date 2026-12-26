//! Values as trees: a node per value, with a summary and children loaded on demand.
//!
//! A [`ValueNode`] has a name, a type name, the summary [`ValueFormatter`] renders for the
//! value (the text `print` shows), why the value could not be read when it could not
//! (`unavailable`), and, when the value has parts, [`ValueChildren`]: a
//! [`ValueHandle`], what kind of children it opens, and how many. A front end expands the
//! handle a page at a time (`start`, `count`) through `Session::expand_value`; nothing is
//! read for children until then.
//!
//! What a value expands to:
//!
//! - A struct, tuple or union: its fields ([`ChildKind::Fields`]). Tuple and tuple-struct
//!   fields are named `0`, `1`, ...
//! - A Rust enum: the fields of its active variant only, read from the discriminant as
//!   the enum printer does.
//! - An array, slice, `Vec`, `VecDeque`, `LinkedList`, `BinaryHeap` or the slice an `Rc`
//!   or `Arc` holds: its elements in logical order, named `[0]`, `[1]`, ...
//!   ([`ChildKind::Elements`]).
//! - A `HashMap` or `BTreeMap`: one child per entry, named by the key's summary, whose
//!   value is the entry's value. A `HashSet` or `BTreeSet`: its keys, named `[0]`, `[1]`,
//!   ... ([`ChildKind::Entries`]). Hash tables list entries in bucket order.
//! - A reference, a raw pointer to a sized type, a `Box`, or a live `Rc` or `Arc`: one
//!   child named `*`, the pointee ([`ChildKind::Pointee`]). A raw pointer's pointee is read
//!   only when expanded, since it may dangle.
//! - `Cell`, `RefCell`, `UnsafeCell`, `Pin` and standard library newtypes: the children of
//!   the value they wrap.
//!
//! Anything else is a leaf: scalars, strings, trait objects, function pointers, null or
//! dangling pointers, empty containers, locks and atomics, and values whose layout is not
//! recognized.
//!
//! A query (see `values/query`) also needs to tell an empty collection from a value that
//! has no elements, and looks inside some leaves. [`query_children`] is that view: an empty
//! collection expands to zero children, text and raw slices to the length in their header,
//! and a lock, lock guard, set `OnceCell` or live `Weak` to the value it leads to.
//!
//! A handle names a value in the stop it was made in. It is invalid once the target
//! resumes; expanding it after that is an error.

use super::format::{ValueFormatter, ValueView, unsigned};
use super::location::value_size;
use super::path::{Place, Storage};
use super::pretty::{
    List, MapKind, Ring, SharedTarget, fat_pointer, follow_shared, is_text, is_weak_pointer, map_entries, text_data,
};
use super::types::{Member, PointerKind, TypeId, TypeKind, TypeTable};
use crate::types::Address;

/// One value in a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueNode
{
    /// The variable's name or path, a field name, `[n]` for an element, a map key's
    /// summary, or `*` for a pointee.
    pub name: String,
    /// The value's type name, when known.
    pub type_name: Option<String>,
    /// The value's text, as the `print` formatter renders it with the same options.
    pub summary: String,
    /// Why the value as a whole could not be read (optimized out, unreadable memory, over
    /// the size limit), as [`FormattedValue::unavailable`](super::FormattedValue::unavailable)
    /// gives it; `summary` is then `<unavailable: reason>`. `None` when the value rendered,
    /// even with unreadable fields or elements inside it.
    pub unavailable: Option<String>,
    /// The value's runtime address in target memory, when it lives in contiguous memory.
    pub address: Option<Address>,
    /// Where the data the value refers to starts in target memory: the target of a
    /// reference, a raw pointer to a sized type, a `Box`, `Rc` or `Arc`, the elements of a
    /// slice or `Vec`, or the bytes of a `String`, `&str` or `Box<str>`. `None` for any
    /// other value, and for a null pointer or an empty container, which point at nothing.
    pub data_address: Option<Address>,
    /// The value's children, or `None` for a leaf.
    pub children: Option<ValueChildren>,
}

/// The children of a [`ValueNode`], to expand with `Session::expand_value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueChildren
{
    /// Names the value for expansion in the stop it was read in.
    pub handle: ValueHandle,
    /// What the children are.
    pub kind: ChildKind,
    /// How many children there are. Pages past the end are empty.
    pub count: u64,
}

/// What a value's children are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChildKind
{
    /// Named fields of a struct, tuple, union or the active enum variant.
    Fields,
    /// Elements of an array, slice or sequence, named `[n]`.
    Elements,
    /// Entries of a map, named by their keys, or the keys of a set, named `[n]`.
    Entries,
    /// The one value a pointer or owning pointer points to, named `*`.
    Pointee,
}

/// The most children one expansion returns.
pub const MAX_PAGE: usize = 4096;

/// A cheap name for a value whose children can be expanded, valid until the target
/// resumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueHandle
{
    pub(crate) generation: u64,
    pub(crate) index: u32,
}

/// What a value expands to, as a printer describes it. Built-in printers construct it;
/// a printer outside this crate returns `None` from
/// [`PrettyPrinter::children`](super::pretty::PrettyPrinter::children).
pub struct Children
{
    inner: Inner,
    view: View,
}

/// Who sees a value's [`Children`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View
{
    /// Trees and queries.
    Shared,
    /// Queries only: a tree shows the value as a leaf.
    Query,
    /// A tree shows the one field; a query follows it, as it does a pointee.
    Transparent,
}

impl std::fmt::Debug for Children
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        // Map entries carry the raw bytes of the map: show their count, not the bytes.
        match &self.inner {
            Inner::Fields(fields) => f.debug_struct("Children").field("fields", &fields.len()).finish(),
            Inner::Elements { len, element, .. } => f
                .debug_struct("Children")
                .field("elements", len)
                .field("element", element)
                .finish_non_exhaustive(),
            Inner::Entries { len, ty, bytes, .. } => f
                .debug_struct("Children")
                .field("entries", len)
                .field("ty", ty)
                .field("bytes", &bytes.len())
                .finish_non_exhaustive(),
            Inner::Pointee(place) => f.debug_struct("Children").field("pointee", place).finish(),
            Inner::Header { len, content } => f
                .debug_struct("Children")
                .field("len", len)
                .field("content", content)
                .finish(),
        }
    }
}

enum Inner
{
    Fields(Vec<Child>),
    Elements
    {
        len: u64,
        element: TypeId,
        layout: Elements,
    },
    Entries
    {
        len: u64,
        kind: MapKind,
        ty: TypeId,
        bytes: Vec<u8>,
    },
    Pointee(Place),
    /// A length whose elements are not listed. Only ever a [`View::Query`].
    Header
    {
        len: u64,
        content: HeaderContent,
    },
}

/// What a length without listed elements counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeaderContent
{
    /// The bytes of a string.
    Text,
    /// The elements a raw slice pointer says it points at. It may dangle, so they are not read.
    RawSlice,
}

enum Elements
{
    /// In target memory, `stride` bytes apart from `data`.
    Contiguous
    {
        data: Address,
        stride: u64,
    },
    /// Inside a value already read, `stride` bytes apart from its start.
    Inline
    {
        storage: Storage,
        stride: u64,
    },
    Ring(Ring),
    List(List),
}

/// A named child value.
pub(crate) struct Child
{
    pub(crate) name: String,
    pub(crate) place: Place,
}

impl Children
{
    fn new(inner: Inner) -> Self
    {
        Self {
            inner,
            view: View::Shared,
        }
    }

    /// The fields of `members` that [`fields`](self::fields) placed; `None` when it could
    /// place none of them.
    pub(in crate::values) fn fields(fields: Vec<Child>, members: &[Member]) -> Option<Self>
    {
        (!fields.is_empty() || members.is_empty()).then(|| Self::new(Inner::Fields(fields)))
    }

    /// The length of a string of `len` bytes, for a query.
    pub(in crate::values) fn text(len: u64) -> Self
    {
        Self::new(Inner::Header {
            len,
            content: HeaderContent::Text,
        })
        .for_query()
    }

    /// The length a raw slice pointer holds, for a query.
    pub(in crate::values) fn raw_slice(len: u64) -> Self
    {
        Self::new(Inner::Header {
            len,
            content: HeaderContent::RawSlice,
        })
        .for_query()
    }

    /// `view`, a value inside another one, for a query to follow.
    pub(in crate::values) fn inside(view: ValueView<'_>) -> Self
    {
        Self::new(Inner::Pointee(place_of(view))).for_query()
    }

    /// These children, for a query only.
    pub(in crate::values) fn for_query(mut self) -> Self
    {
        self.view = View::Query;
        self
    }

    /// These children, whose one field a query follows.
    pub(in crate::values) fn transparent(mut self) -> Self
    {
        self.view = View::Transparent;
        self
    }

    /// `len` elements of `element` in target memory from `data`.
    pub(in crate::values) fn contiguous(data: Address, len: u64, element: TypeId, types: &TypeTable) -> Option<Self>
    {
        if data == Address::ZERO {
            return None;
        }
        let stride = types.get(element)?.size?;
        Self::elements(len, element, Elements::Contiguous { data, stride })
    }

    /// `len` elements of `element` inside `storage`.
    pub(in crate::values) fn inline(storage: Storage, len: u64, element: TypeId, types: &TypeTable) -> Option<Self>
    {
        let stride = types.get(element)?.size?;
        Self::elements(len, element, Elements::Inline { storage, stride })
    }

    /// The elements of a `VecDeque` whose header passed [`Ring::check`].
    pub(in crate::values) fn ring(ring: Ring) -> Option<Self>
    {
        Self::elements(ring.len, ring.element, Elements::Ring(ring))
    }

    /// The elements of a `LinkedList`.
    pub(in crate::values) fn list(list: List) -> Option<Self>
    {
        Self::elements(list.len, list.element, Elements::List(list))
    }

    fn elements(len: u64, element: TypeId, layout: Elements) -> Option<Self>
    {
        Some(Self::new(Inner::Elements { len, element, layout }))
    }

    /// The `len` entries of the map or set `value` of `kind`.
    pub(in crate::values) fn entries(value: ValueView<'_>, kind: MapKind, len: u64) -> Option<Self>
    {
        Some(Self::new(Inner::Entries {
            len,
            kind,
            ty: value.ty,
            bytes: value.bytes.to_vec(),
        }))
    }

    /// The value at `address`.
    pub(in crate::values) fn pointee(ty: TypeId, address: Address) -> Option<Self>
    {
        (address != Address::ZERO).then(|| {
            Self::new(Inner::Pointee(Place {
                ty,
                storage: Storage::Memory(address),
            }))
        })
    }

    /// The value a query goes on with: a pointee or the field of a transparent value.
    ///
    /// # Errors
    ///
    /// These children, when they are the value's own elements.
    pub(crate) fn followed(self) -> Result<Place, Self>
    {
        match self.inner {
            Inner::Pointee(place) => Ok(place),
            Inner::Fields(mut fields) if self.view == View::Transparent && fields.len() == 1 => Ok(fields.remove(0).place),
            inner => Err(Self { inner, view: self.view }),
        }
    }

    /// What the length counts, when these are a length without listed elements.
    pub(crate) fn header(&self) -> Option<HeaderContent>
    {
        match self.inner {
            Inner::Header { content, .. } => Some(content),
            _ => None,
        }
    }

    /// The one value a pointer's children are, or `None` for other children.
    pub(crate) fn into_pointee(self) -> Option<Place>
    {
        match self.inner {
            Inner::Pointee(place) => Some(place),
            _ => None,
        }
    }

    pub(crate) fn kind(&self) -> ChildKind
    {
        match self.inner {
            Inner::Fields(_) => ChildKind::Fields,
            Inner::Elements { .. } | Inner::Header { .. } => ChildKind::Elements,
            Inner::Entries { .. } => ChildKind::Entries,
            Inner::Pointee(_) => ChildKind::Pointee,
        }
    }

    /// Where the data of `place`, which expands to these children, starts: a pointee's
    /// address, or the first element of a slice or `Vec` (not of an array, which holds its
    /// elements rather than pointing at them).
    fn data_address(&self, place: &Place, types: &TypeTable) -> Option<Address>
    {
        match &self.inner {
            Inner::Pointee(Place {
                storage: Storage::Memory(address),
                ..
            }) => Some(*address),
            Inner::Elements {
                layout: Elements::Contiguous { data, .. },
                ..
            } => {
                let array = types
                    .get(types.strip_aliases(place.ty))
                    .is_some_and(|ty| matches!(ty.kind, TypeKind::Array(_)));
                (!array).then_some(*data)
            }
            _ => None,
        }
    }

    pub(crate) fn count(&self) -> u64
    {
        match &self.inner {
            Inner::Fields(fields) => fields.len() as u64,
            Inner::Elements { len, .. } | Inner::Entries { len, .. } | Inner::Header { len, .. } => *len,
            Inner::Pointee(_) => 1,
        }
    }
}

/// A value read for a tree node, before the session names its children with a handle.
pub(crate) struct Described
{
    pub(crate) name: String,
    pub(crate) type_name: Option<String>,
    pub(crate) summary: String,
    /// Why the value as a whole could not be read.
    pub(crate) unavailable: Option<String>,
    /// The value's runtime address in target memory: [`ValueNode::address`].
    pub(crate) address: Option<Address>,
    /// Where the data the value refers to starts: [`ValueNode::data_address`].
    pub(crate) data_address: Option<Address>,
    /// The value to expand, what it expands to and how many children it has.
    pub(crate) children: Option<(Place, ChildKind, u64)>,
}

/// Read `place` for a node named `name`: its type name, summary, why it is unavailable,
/// where the data it refers to starts and what it expands to.
pub(crate) fn describe(name: String, place: Place, formatter: &mut ValueFormatter<'_>) -> Described
{
    let type_name = formatter.types().get(place.ty).and_then(|ty| ty.name.clone());
    // The summary, children and data address read the same bytes: read them once.
    prefetch(&place, formatter);
    let summary = summary(&place, formatter);
    // Taken before listing children, which may render other values.
    let unavailable = formatter.whole_unavailable();
    let children = children(&place, formatter);
    let data_address = match &children {
        Some(children) => children.data_address(&place, formatter.types()),
        None if !is_text(place.ty, formatter.types()) => None,
        None => load(&place, formatter).and_then(|bytes| {
            let view = ValueView {
                ty: place.ty,
                bytes: &bytes,
                address: address(&place),
            };
            text_data(view, formatter.types(), formatter.endian())
        }),
    };
    let value_address = address(&place);
    let children = children.map(|children| (children.kind(), children.count()));
    Described {
        name,
        type_name,
        summary,
        unavailable,
        address: value_address,
        data_address,
        children: children.map(|(kind, count)| (place, kind, count)),
    }
}

/// The formatter's text for `place`, as `print` renders it.
pub(crate) fn summary(place: &Place, formatter: &mut ValueFormatter<'_>) -> String
{
    match &place.storage {
        Storage::Bytes(bytes, address) => formatter.format(ValueView {
            ty: place.ty,
            bytes,
            address: *address,
        }),
        Storage::Memory(address) => formatter.format_at(place.ty, *address),
    }
}

/// Why the elements of `place`, which expands to `children`, are not known: a release older
/// than the printers know compiled it, or it is a leaf because it is unavailable or its
/// layout is not recognized. `None` for any other leaf, such as an empty collection.
pub(crate) fn unreadable_elements(
    place: &Place,
    children: Option<&Children>,
    formatter: &mut ValueFormatter<'_>,
) -> Option<String>
{
    let older = formatter.older_release_reason(place.ty);
    // An empty collection is still rendered: its layout may be one the printers misread.
    if older.is_some() || children.is_some_and(|children| children.count() > 0) {
        return older;
    }
    formatter.unreadable_reason(|formatter| {
        summary(place, formatter);
    })
}

/// Why a query finds no elements in `place`, whose layout is known.
pub(crate) fn no_elements(place: &Place, formatter: &mut ValueFormatter<'_>) -> String
{
    let types = formatter.types();
    let endian = formatter.endian();
    let ty = types.get(types.strip_aliases(place.ty));
    let name = types
        .get(place.ty)
        .and_then(|ty| ty.name.clone())
        .unwrap_or_else(|| "the value".to_owned());
    // A live `Weak` gets here when nothing names its trait object's concrete type.
    if is_weak_pointer(&name) == Some(true) && !is_live(place, formatter) {
        return format!("{name} points to no live value");
    }
    let pointer = ty.is_some_and(|ty| matches!(ty.kind, TypeKind::Pointer(_)));
    let null = load(place, formatter).is_some_and(|bytes| {
        let view = ValueView {
            ty: place.ty,
            bytes: &bytes,
            address: None,
        };
        match fat_pointer(view, formatter.types(), endian) {
            Some((address, ..)) => address == Address::ZERO,
            None => pointer && bytes.iter().all(|&byte| byte == 0),
        }
    });
    if null {
        format!("{name} is null")
    } else {
        format!("{name} has no elements")
    }
}

/// Whether `place` is an `Rc`, `Arc` or `Weak` whose payload is alive.
fn is_live(place: &Place, formatter: &mut ValueFormatter<'_>) -> bool
{
    let Some(bytes) = load(place, formatter) else {
        return false;
    };
    let view = ValueView {
        ty: formatter.types().strip_aliases(place.ty),
        bytes: &bytes,
        address: None,
    };
    let target = formatter.with_reader(|types, endian, read| follow_shared(view, types, endian, read));
    matches!(target, Some(Ok(SharedTarget::Live { .. })))
}

/// What `place` expands to in a tree, or `None` for a leaf.
pub(crate) fn children(place: &Place, formatter: &mut ValueFormatter<'_>) -> Option<Children>
{
    query_children(place, formatter).filter(|children| children.view != View::Query && children.count() > 0)
}

/// What a query finds in `place`: its children as a tree shows them, zero of them for an
/// empty collection, or what only a query sees (see the module documentation). `None` for a
/// value that has no elements or cannot be read.
pub(crate) fn query_children(place: &Place, formatter: &mut ValueFormatter<'_>) -> Option<Children>
{
    match formatter.active_printer(place.ty) {
        Some((ty, printer)) => {
            let bytes = load(place, formatter)?;
            let view = ValueView {
                ty,
                bytes: &bytes,
                address: address(place),
            };
            printer.children(view, formatter)
        }
        None => generic(place, formatter),
    }
}

/// Children `start..start + count`, fewer at the end and at most [`MAX_PAGE`].
///
/// # Errors
///
/// Why the children cannot be listed: a sequence or map whose links or table cannot be
/// read.
pub(crate) fn page(
    children: Children,
    start: u64,
    count: usize,
    formatter: &mut ValueFormatter<'_>,
) -> Result<Vec<Child>, String>
{
    let total = children.count();
    let end = start.saturating_add(count.min(MAX_PAGE) as u64).min(total);
    if start >= end {
        return Ok(Vec::new());
    }
    let count = end - start;
    match children.inner {
        Inner::Fields(fields) => Ok(fields
            .into_iter()
            .skip(usize::try_from(start).unwrap_or(usize::MAX))
            .take(usize::try_from(count).unwrap_or(usize::MAX))
            .collect()),
        Inner::Header { .. } => Err("the elements are not listed".to_owned()),
        Inner::Pointee(place) => Ok(vec![Child {
            name: "*".to_owned(),
            place,
        }]),
        Inner::Elements { element, layout, .. } => {
            let element_place = |index: u64, storage: Storage| Child {
                name: format!("[{index}]"),
                place: Place { ty: element, storage },
            };
            let memory = |index, address| element_place(index, Storage::Memory(address));
            match layout {
                Elements::Contiguous { data, stride } => {
                    prefetch_elements(data, stride, start, count, formatter);
                    (start..end)
                        .map(|index| {
                            index
                                .checked_mul(stride)
                                .and_then(|offset| data.checked_add(offset))
                                .map(|address| memory(index, address))
                                .ok_or_else(|| "element address overflows".to_owned())
                        })
                        .collect()
                }
                Elements::Inline { storage, stride } => (start..end)
                    .map(|index| {
                        index
                            .checked_mul(stride)
                            .and_then(|offset| storage_child(&storage, offset, stride))
                            .map(|storage| element_place(index, storage))
                            .ok_or_else(|| "element bytes missing".to_owned())
                    })
                    .collect(),
                Elements::Ring(ring) => (start..end)
                    .map(|index| ring.element_address(index).map(|address| memory(index, address)))
                    .collect(),
                Elements::List(list) => Ok(list
                    .element_addresses(start, count, formatter)?
                    .into_iter()
                    .zip(start..)
                    .map(|(address, index)| memory(index, address))
                    .collect()),
            }
        }
        Inner::Entries { kind, ty, bytes, .. } => {
            let view = ValueView {
                ty,
                bytes: &bytes,
                address: None,
            };
            let entries = map_entries(view, kind, start, count, formatter)?;
            Ok(entries
                .into_iter()
                .zip(start..)
                .map(|(entry, index)| {
                    // The key's summary and the value's node read one entry.
                    entry.prefetch(formatter);
                    let key = Place {
                        ty: entry.key.ty,
                        storage: Storage::Memory(entry.key.address),
                    };
                    match entry.value {
                        Some(value) => Child {
                            name: summary(&key, formatter),
                            place: Place {
                                ty: value.ty,
                                storage: Storage::Memory(value.address),
                            },
                        },
                        None => Child {
                            name: format!("[{index}]"),
                            place: key,
                        },
                    }
                })
                .collect())
        }
    }
}

/// The children of a value no printer handles: fields, array elements or a pointee.
fn generic(place: &Place, formatter: &mut ValueFormatter<'_>) -> Option<Children>
{
    let types = formatter.types();
    let id = types.strip_aliases(place.ty);
    let ty = types.get(id)?;
    match &ty.kind {
        TypeKind::Struct(fields) | TypeKind::Tuple(fields) | TypeKind::Union(fields) if !ty.declaration => {
            Children::fields(self::fields(place, &fields.members, 0, types), &fields.members)
        }
        TypeKind::Array(array) => {
            let (Some(element), [Some(len)]) = (array.element, array.lengths.as_slice()) else {
                return None;
            };
            match &place.storage {
                Storage::Memory(address) => Children::contiguous(*address, *len, element, types),
                storage @ Storage::Bytes(..) => Children::inline(storage.clone(), *len, element, types),
            }
        }
        TypeKind::Pointer(pointer) => {
            if !matches!(pointer.kind, PointerKind::Reference { .. } | PointerKind::Raw { .. }) {
                return None;
            }
            let pointee = pointer.pointee?;
            // A pointee without a size is opaque or unsized, and a function is code.
            let target = types.get(types.strip_aliases(pointee))?;
            if target.size.is_none() || matches!(target.kind, TypeKind::Function(_)) {
                return None;
            }
            let endian = formatter.endian();
            let bytes = load(place, formatter)?;
            let raw = (bytes.len() <= 8).then(|| unsigned(&bytes, endian)).flatten()?;
            Children::pointee(pointee, Address::new(u64::try_from(raw).ok()?))
        }
        _ => None,
    }
}

/// The members of `place` with a known layout, whose offsets are from `base` bytes into
/// it. Tuple and tuple-struct fields (`__0`) are named by their index.
pub(in crate::values) fn fields(place: &Place, members: &[Member], base: u64, types: &TypeTable) -> Vec<Child>
{
    members
        .iter()
        .filter_map(|member| {
            if member.bit_size.is_some() {
                return None;
            }
            let ty = member.ty?;
            let offset = member.offset?.checked_add(base)?;
            let size = types.get(ty)?.size?;
            let storage = storage_child(&place.storage, offset, size)?;
            Some(Child {
                name: field_name(member),
                place: Place { ty, storage },
            })
        })
        .collect()
}

fn field_name(member: &Member) -> String
{
    let Some(name) = member.name.as_deref() else {
        return "?".to_owned();
    };
    match name.strip_prefix("__") {
        Some(index) if !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()) => index.to_owned(),
        _ => name.to_owned(),
    }
}

/// A place holding `view`'s bytes.
pub(in crate::values) fn place_of(view: ValueView<'_>) -> Place
{
    Place {
        ty: view.ty,
        storage: Storage::Bytes(view.bytes.to_vec(), view.address),
    }
}

/// The [`query_children`] of `view`, a value a wrapper holds, as the wrapper's own.
pub(in crate::values) fn children_of(view: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
{
    query_children(&place_of(view), formatter)
}

pub(crate) fn address(place: &Place) -> Option<Address>
{
    match &place.storage {
        Storage::Bytes(_, address) => *address,
        Storage::Memory(address) => Some(*address),
    }
}

/// `size` bytes `offset` bytes into `storage`.
fn storage_child(storage: &Storage, offset: u64, size: u64) -> Option<Storage>
{
    Some(match storage {
        Storage::Memory(address) => Storage::Memory(address.checked_add(offset)?),
        Storage::Bytes(bytes, address) => {
            let start = usize::try_from(offset).ok()?;
            let end = usize::try_from(offset.checked_add(size)?).ok()?;
            let address = match address {
                Some(address) => Some(address.checked_add(offset)?),
                None => None,
            };
            Storage::Bytes(bytes.get(start..end)?.to_vec(), address)
        }
    })
}

/// The most bytes read ahead at once for a value or a page of elements.
const MAX_PREFETCH: usize = 64 * 1024;

/// Read a memory-backed `place` ahead, so its summary, children and data address reuse
/// one read. Not an array, whose summary reads only the elements it shows and whose
/// children read none.
fn prefetch(place: &Place, formatter: &mut ValueFormatter<'_>)
{
    let Storage::Memory(address) = place.storage else {
        return;
    };
    // At depth zero the summary is `...`, read from nothing.
    if formatter.options().max_depth == 0 {
        return;
    }
    let types = formatter.types();
    let array = types
        .get(types.strip_aliases(place.ty))
        .is_some_and(|ty| matches!(ty.kind, TypeKind::Array(_)));
    let Some(Ok(size)) = (!array).then(|| types.get(place.ty).map(|ty| value_size(ty.size))).flatten() else {
        return;
    };
    formatter.prefetch(address, size, MAX_PREFETCH);
}

/// Read elements `start..start + count`, `stride` bytes apart from `data`, ahead in one
/// read, as many whole elements as [`MAX_PREFETCH`] allows.
fn prefetch_elements(data: Address, stride: u64, start: u64, count: u64, formatter: &mut ValueFormatter<'_>)
{
    if stride == 0 || formatter.options().max_depth == 0 {
        return;
    }
    let count = count.min(MAX_PREFETCH as u64 / stride);
    let range = start
        .checked_mul(stride)
        .and_then(|offset| data.checked_add(offset))
        .zip(count.checked_mul(stride).and_then(|len| usize::try_from(len).ok()));
    if let Some((address, len)) = range {
        formatter.prefetch(address, len, MAX_PREFETCH);
    }
}

/// The whole value's bytes.
pub(in crate::values) fn load(place: &Place, formatter: &mut ValueFormatter<'_>) -> Option<Vec<u8>>
{
    match &place.storage {
        Storage::Bytes(bytes, _) => Some(bytes.clone()),
        Storage::Memory(address) => {
            let size = value_size(formatter.types().get(place.ty)?.size).ok()?;
            formatter.read_memory(*address, size).ok()
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn member(name: Option<&str>) -> Member
    {
        Member {
            name: name.map(str::to_owned),
            ty: None,
            offset: None,
            bit_offset: None,
            bit_size: None,
            artificial: false,
        }
    }

    #[test]
    fn tuple_fields_are_named_by_index()
    {
        assert_eq!(field_name(&member(Some("__0"))), "0");
        assert_eq!(field_name(&member(Some("__12"))), "12");
        assert_eq!(field_name(&member(Some("__x"))), "__x");
        assert_eq!(field_name(&member(Some("__"))), "__");
        assert_eq!(field_name(&member(Some("name"))), "name");
        assert_eq!(field_name(&member(None)), "?");
    }

    #[test]
    fn storage_children_slice_bytes_and_offset_addresses()
    {
        let bytes = Storage::Bytes(vec![1, 2, 3, 4], Some(Address::new(0x100)));
        assert_eq!(
            storage_child(&bytes, 1, 2),
            Some(Storage::Bytes(vec![2, 3], Some(Address::new(0x101))))
        );
        assert_eq!(storage_child(&bytes, 3, 2), None);
        assert_eq!(
            storage_child(&Storage::Memory(Address::new(0x100)), 8, 4),
            Some(Storage::Memory(Address::new(0x108)))
        );
    }
}
