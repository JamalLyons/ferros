//! Render typed target values, with bounded expansion and target byte order.

use std::collections::{BTreeMap, HashSet};
use std::fmt::{Display, Write as _};
use std::sync::Arc;

use gimli::RunTimeEndian;

use super::location::{Unavailable, value_size};
use super::pretty::{PRINTERS, PrettyPrinter};
use super::release::{RustRelease, older_release_note};
use super::types::{BaseEncoding, Member, PointerKind, PointerType, Type, TypeId, TypeKind, TypeTable};
pub use super::types::{format_rust_type_name, format_rust_type_names};
use crate::error::Result as DebuggerResult;
#[cfg(any(test, feature = "test-util"))]
use crate::objfile::ByteOrder;
use crate::symbols::BinaryImage;
use crate::types::Address;

pub(super) const ELLIPSIS: &str = "...";
// Depth and per-aggregate limits alone allow exponential expansion of wide, nested values.
const MAX_NODES: usize = 1024;
// Bytes a formatter keeps from reads it was asked to make ahead (`prefetch`).
const MAX_CACHED_BYTES: usize = 1024 * 1024;

/// Limits on rendering one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions
{
    /// Maximum number of levels shown, including the root.
    pub max_depth: usize,
    /// Maximum number of children shown per aggregate.
    pub max_elements: usize,
}

impl Default for FormatOptions
{
    fn default() -> Self
    {
        Self {
            max_depth: 8,
            max_elements: 16,
        }
    }
}

/// A value rendered as text, with its type name and, when it could not be read, why.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FormattedValue
{
    /// The value's type name, when known.
    pub type_name: Option<String>,
    /// The value's text; `<unavailable: reason>` when [`unavailable`](Self::unavailable)
    /// is set.
    pub text: String,
    /// Why the value as a whole could not be read; `None` when it rendered, even with
    /// unreadable fields or elements inside it.
    pub unavailable: Option<String>,
}

impl FormattedValue
{
    /// A value that rendered as `text`.
    #[must_use]
    pub fn new(type_name: Option<String>, text: String) -> Self
    {
        Self {
            type_name,
            text,
            unavailable: None,
        }
    }

    /// A value that could not be read, for `reason`.
    #[must_use]
    pub fn unavailable(type_name: Option<String>, reason: impl Display) -> Self
    {
        let reason = reason.to_string();
        Self {
            type_name,
            text: unavailable_text(&reason),
            unavailable: Some(reason),
        }
    }

    /// Whether the value could be read.
    #[must_use]
    pub const fn is_available(&self) -> bool
    {
        self.unavailable.is_none()
    }
}

/// Readable bytes of a value, in target memory order.
#[derive(Debug, Clone, Copy)]
pub struct ValueView<'a>
{
    /// The type id in the formatter's image table.
    pub ty: TypeId,
    /// The value's bytes.
    pub bytes: &'a [u8],
    /// Runtime address of the first byte, when the value is backed by memory.
    pub address: Option<Address>,
}

impl<'a> ValueView<'a>
{
    /// View an inline child at `offset`, keeping its address when known.
    #[must_use]
    pub fn slice(self, ty: TypeId, offset: u64, size: u64) -> Option<Self>
    {
        let end = usize::try_from(offset.checked_add(size)?).ok()?;
        let bytes = self.bytes.get(usize::try_from(offset).ok()?..end)?;
        let address = match self.address {
            Some(address) => Some(address.checked_add(offset)?),
            None => None,
        };
        Some(Self { ty, bytes, address })
    }

    pub(super) fn member(self, member: &Member, types: &TypeTable) -> Option<Self>
    {
        if member.bit_size.is_some() {
            return None;
        }
        let ty = member.ty?;
        self.slice(ty, member.offset?, types.get(ty)?.size?)
    }
}

/// The type table a [`ValueFormatter`] reads types in: the image's own, or another image's
/// while a value of that image is formatted.
pub(super) enum Types<'a>
{
    Borrowed(&'a TypeTable),
    Shared(Arc<TypeTable>),
}

/// Formats typed values and reads additional bytes from the stopped target.
pub struct ValueFormatter<'a>
{
    types: Types<'a>,
    endian: RunTimeEndian,
    options: FormatOptions,
    read: &'a mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
    printers: &'a [&'a dyn PrettyPrinter],
    image_lookup: Option<&'a mut dyn FnMut(Address) -> Option<Arc<BinaryImage>>>,
    function_symbol: Option<&'a mut dyn FnMut(Address) -> Option<String>>,
    // Printers can follow links and render a value already on the stack.
    active: HashSet<(*const TypeTable, TypeId, Address)>,
    depth: usize,
    remaining: usize,
    in_pointee: bool,
    // Inside the raw fields of a value from a release older than the printers know.
    in_older_release: bool,
    // The reason of the latest unavailable rendering in this top-level value.
    last_unavailable: Option<String>,
    // Why the latest top-level value is unavailable as a whole.
    whole_unavailable: Option<String>,
    // The type of the first value in this top-level value whose layout its printer does not
    // know.
    unrecognized_layout: Option<String>,
    // Target ranges read ahead of use, served to `read_memory`. A formatter lives within
    // one stop and never writes, so the bytes stay current.
    cache: BTreeMap<Address, Vec<u8>>,
    cached_bytes: usize,
    // Bytes read from the target, for a caller that budgets reads.
    bytes_read: u64,
}

impl std::fmt::Debug for ValueFormatter<'_>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("ValueFormatter")
            .field("endian", &self.endian)
            .field("options", &self.options)
            .field("depth", &self.depth)
            .field("remaining", &self.remaining)
            .finish_non_exhaustive()
    }
}

impl<'a> ValueFormatter<'a>
{
    /// Use the built-in pretty-printer registry and the image's target byte order.
    #[cfg(any(test, feature = "test-util"))]
    pub fn new(
        types: &'a TypeTable,
        order: ByteOrder,
        options: FormatOptions,
        read: &'a mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
    ) -> Self
    {
        Self::reading(types, order.runtime(), options, read)
    }

    /// [`new`](Self::new) with the DWARF reader's byte order.
    pub(crate) fn reading(
        types: &'a TypeTable,
        endian: RunTimeEndian,
        options: FormatOptions,
        read: &'a mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
    ) -> Self
    {
        Self {
            types: Types::Borrowed(types),
            endian,
            options,
            read,
            printers: PRINTERS,
            image_lookup: None,
            function_symbol: None,
            active: HashSet::new(),
            depth: 0,
            remaining: MAX_NODES,
            in_pointee: false,
            in_older_release: false,
            last_unavailable: None,
            whole_unavailable: None,
            unrecognized_layout: None,
            cache: BTreeMap::new(),
            cached_bytes: 0,
            bytes_read: 0,
        }
    }

    pub(crate) fn with_image_lookup(mut self, lookup: &'a mut dyn FnMut(Address) -> Option<Arc<BinaryImage>>) -> Self
    {
        self.image_lookup = Some(lookup);
        self
    }

    /// Name a function pointer's target. `lookup` takes the raw pointer and names
    /// the function starting at that address.
    pub(crate) fn with_function_symbols(mut self, lookup: &'a mut dyn FnMut(Address) -> Option<String>) -> Self
    {
        self.function_symbol = Some(lookup);
        self
    }

    pub(super) fn image_at(&mut self, address: Address) -> Option<Arc<BinaryImage>>
    {
        self.image_lookup.as_mut()?(address)
    }

    /// Replace the registry with an ordered list of printers for this formatter.
    #[must_use]
    pub fn with_printers(mut self, printers: &'a [&'a dyn PrettyPrinter]) -> Self
    {
        self.printers = printers;
        self
    }

    /// The image's type table.
    #[must_use]
    pub fn types(&self) -> &TypeTable
    {
        match &self.types {
            Types::Borrowed(types) => types,
            Types::Shared(types) => types.as_ref(),
        }
    }

    /// Byte order for target scalars and addresses.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub const fn byte_order(&self) -> ByteOrder
    {
        match self.endian {
            RunTimeEndian::Little => ByteOrder::Little,
            RunTimeEndian::Big => ByteOrder::Big,
        }
    }

    /// Byte order for target scalars and addresses, as the DWARF reader's.
    pub(crate) const fn endian(&self) -> RunTimeEndian
    {
        self.endian
    }

    /// The limits in effect for this render.
    #[must_use]
    pub const fn options(&self) -> FormatOptions
    {
        self.options
    }

    pub(super) fn remaining_children(&self) -> usize
    {
        if self.depth >= self.options.max_depth {
            return 0;
        }
        self.remaining
    }

    /// Read a range on behalf of a renderer.
    ///
    /// # Errors
    /// Returns an unavailable reason for an oversized, overflowing or incomplete read,
    /// or an error reading the target.
    pub fn read_memory(&mut self, address: Address, len: usize) -> Result<Vec<u8>, Unavailable>
    {
        value_size(Some(len as u64))?;
        if len == 0 {
            return Ok(Vec::new());
        }
        if address.checked_add((len - 1) as u64).is_none() {
            return Err(Unavailable::Memory("memory range overflows address space".to_owned()));
        }
        if let Some(bytes) = self.cached(address, len) {
            return Ok(bytes.to_vec());
        }
        self.bytes_read = self.bytes_read.saturating_add(len as u64);
        let bytes = (self.read)(address, len).map_err(|error| Unavailable::Memory(error.to_string()))?;
        if bytes.len() != len {
            return Err(Unavailable::Memory(format!("expected {len} bytes, read {}", bytes.len())));
        }
        Ok(bytes)
    }

    /// How many bytes this formatter has asked the target for, cached reads excluded.
    pub(crate) const fn bytes_read(&self) -> u64
    {
        self.bytes_read
    }

    /// Read `len` bytes at `address` now, so later [`read_memory`](Self::read_memory)
    /// calls inside that range use them instead of reading the target again. Nothing is
    /// kept when the range is longer than `limit`, already kept, or cannot be read: later
    /// reads then go to the target as they would have.
    pub(super) fn prefetch(&mut self, address: Address, len: usize, limit: usize)
    {
        if len == 0 || len > limit || len > MAX_CACHED_BYTES || self.cached(address, len).is_some() {
            return;
        }
        let Ok(bytes) = self.read_memory(address, len) else {
            return;
        };
        if self.cached_bytes + len > MAX_CACHED_BYTES {
            self.cache.clear();
            self.cached_bytes = 0;
        }
        // Drop any cached sub-ranges shadowed by `[address, address + len)` so the
        // highest start `<= query` in `cached` always covers `query` when any entry does.
        let end = address.value().saturating_add(len as u64);
        let shadowed: Vec<Address> = self
            .cache
            .range(address..Address::new(end))
            .filter(|(start, cached)| start.value().saturating_add(cached.len() as u64) <= end)
            .map(|(start, _)| *start)
            .collect();
        for start in shadowed {
            if let Some(removed) = self.cache.remove(&start) {
                self.cached_bytes = self.cached_bytes.saturating_sub(removed.len());
            }
        }
        self.cached_bytes += len;
        self.cache.insert(address, bytes);
    }

    /// `len` bytes at `address` from a range read ahead, when one holds them all.
    fn cached(&self, address: Address, len: usize) -> Option<&[u8]>
    {
        let (start, bytes) = self.cache.range(..=address).next_back()?;
        let offset = usize::try_from(address.value().checked_sub(start.value())?).ok()?;
        bytes.get(offset..offset.checked_add(len)?)
    }

    /// Render a value whose bytes are already available.
    pub fn format(&mut self, value: ValueView<'_>) -> String
    {
        self.render(value.ty, value.address, Some(value.bytes))
    }

    /// Read and render a typed value at a runtime address.
    pub fn format_at(&mut self, ty: TypeId, address: Address) -> String
    {
        self.render(ty, Some(address), None)
    }

    pub(super) fn format_at_in(&mut self, types: Arc<TypeTable>, ty: TypeId, address: Address) -> String
    {
        let previous = self.replace_types(types);
        let text = self.format_at(ty, address);
        self.restore_types(previous);
        text
    }

    /// Read types in `types`, another image's table, until [`Self::restore_types`] puts back
    /// the table this returns.
    pub(super) fn replace_types(&mut self, types: Arc<TypeTable>) -> Types<'a>
    {
        std::mem::replace(&mut self.types, Types::Shared(types))
    }

    /// Read types in `previous`, a table [`Self::replace_types`] returned, again.
    pub(super) fn restore_types(&mut self, previous: Types<'a>)
    {
        self.types = previous;
    }

    fn render(&mut self, ty: TypeId, address: Option<Address>, bytes: Option<&[u8]>) -> String
    {
        // One span per top-level value; children render inside it.
        let _span = (self.depth == 0).then(|| tracing::trace_span!("format_value", ?ty, ?address).entered());
        let top = self.depth == 0;
        if top {
            self.remaining = MAX_NODES;
            self.last_unavailable = None;
            self.whole_unavailable = None;
            self.unrecognized_layout = None;
        }
        if self.remaining == 0 {
            return ELLIPSIS.to_owned();
        }
        self.remaining -= 1;
        if self.depth >= self.options.max_depth {
            return ELLIPSIS.to_owned();
        }
        let types = self.types();
        let key = address.map(|address| (std::ptr::from_ref(types), types.strip_aliases(ty), address));
        if key.is_some_and(|key| !self.active.insert(key)) {
            return "<cycle>".to_owned();
        }
        self.depth += 1;
        let text = self.render_value(ty, address, bytes);
        self.depth -= 1;
        if let Some(key) = key {
            self.active.remove(&key);
        }
        if top {
            // The value is unavailable only when its text is the marker itself, not one
            // that a field or element renders inside it.
            self.whole_unavailable = self.last_unavailable.take().filter(|reason| text == unavailable_text(reason));
        }
        text
    }

    /// Why the latest top-level value ([`format`](Self::format) or
    /// [`format_at`](Self::format_at)) could not be rendered as a whole: `None` when it
    /// rendered, even with unreadable parts inside it.
    pub(crate) fn whole_unavailable(&mut self) -> Option<String>
    {
        self.whole_unavailable.take()
    }

    /// Record that a printer matched a value whose layout it does not know.
    pub(super) fn note_unrecognized_layout(&mut self, ty: TypeId)
    {
        if self.unrecognized_layout.is_none() {
            let name = self.types().get(ty).and_then(|ty| ty.name.clone());
            self.unrecognized_layout = Some(name.unwrap_or_else(|| "the value".to_owned()));
        }
    }

    /// Why the value `render` renders does not show what it holds: it is unavailable as a
    /// whole, or its layout, or that of a value in it, is not one the printers know.
    pub(super) fn unreadable_reason(&mut self, render: impl FnOnce(&mut Self)) -> Option<String>
    {
        // The caller's limits may hide the part that is not recognized.
        let options = std::mem::take(&mut self.options);
        render(self);
        self.options = options;
        self.whole_unavailable()
            .or_else(|| Some(format!("unrecognized layout of {}", self.unrecognized_layout.take()?)))
    }

    /// The note for a standard library value from a release older than the printers know.
    pub(super) fn older_release_reason(&self, id: TypeId) -> Option<String>
    {
        let types = self.types();
        let ty = types.get(types.strip_aliases(id))?;
        let release = types.release(id).filter(|release| !release.is_supported())?;
        self.printer(&ty)?
            .reads_std_layout(&ty)
            .then(|| older_release_note(release).trim_matches(['<', '>']).to_owned())
    }

    /// The text of a value that cannot be read, kept as the latest unavailable reason.
    pub(super) fn unavailable(&mut self, reason: impl Display) -> String
    {
        let reason = reason.to_string();
        let text = unavailable_text(&reason);
        self.last_unavailable = Some(reason);
        text
    }

    fn render_value(&mut self, mut id: TypeId, address: Option<Address>, bytes: Option<&[u8]>) -> String
    {
        let Some(mut ty) = self.types().get(id) else {
            return self.unavailable("type unknown");
        };
        let mut printer = self.printer(&ty);
        if printer.is_none() {
            let underlying = self.types().strip_aliases(id);
            if underlying != id
                && let Some(base) = self.types().get(underlying)
            {
                ty = base;
                id = underlying;
                printer = self.printer(&ty);
            }
        }
        // The generic array renderer can work with a prefix. Printers get a complete value.
        if printer.is_none()
            && let (None, Some(_), TypeKind::Array(array)) = (bytes, address, &ty.kind)
        {
            return self.format_sequence(array.element, &array.lengths, address, None);
        }
        let owned;
        let bytes = match (bytes, address) {
            (Some(bytes), _) => bytes,
            (None, Some(address)) => {
                owned = match value_size(ty.size).and_then(|size| self.read_memory(address, size)) {
                    Ok(bytes) => bytes,
                    Err(reason) => return self.unavailable(reason),
                };
                &owned
            }
            (None, None) => return self.unavailable("no storage"),
        };
        if let Some(size) = ty.size
            && size != bytes.len() as u64
        {
            return self.unavailable(format!("expected {size} value bytes, got {}", bytes.len()));
        }
        let value = ValueView { ty: id, bytes, address };
        if let Some(printer) = printer {
            let older = printer
                .reads_std_layout(&ty)
                .then(|| self.types().release(id))
                .flatten()
                .filter(|release| !release.is_supported());
            match older {
                None => return printer.format(value, self),
                Some(release) if !self.in_older_release => return self.format_older_release(value, &ty, release),
                // A field of such a value: raw too, and the outer value carries the note.
                Some(_) => {}
            }
        }
        let name = ty.name.as_deref().unwrap_or("?");
        match &ty.kind {
            TypeKind::Base(encoding) => {
                format_base(*encoding, name, self.endian, value.bytes).unwrap_or_else(|reason| self.unavailable(reason))
            }
            TypeKind::Struct(fields) if !ty.declaration => self.format_members(value, &fields.members, Some(name)),
            TypeKind::Tuple(fields) if !ty.declaration => self.format_members(value, &fields.members, None),
            // Every member is a view of the same bytes; show each reading.
            TypeKind::Union(fields) if !ty.declaration => self.format_members(value, &fields.members, Some(name)),
            TypeKind::Array(array) => self.format_sequence(array.element, &array.lengths, address, Some(bytes)),
            TypeKind::Pointer(pointer) => self.format_pointer(value, pointer),
            TypeKind::Enum(_) | TypeKind::Enumeration(_) => format!("<enum {name}>"),
            TypeKind::Unreadable(reason) => self.unavailable(reason),
            _ => format_raw(Ok(value.bytes)),
        }
    }

    /// A standard library value from a release older than the printers know: its raw
    /// fields, then the note naming the release. Standard library fields from that release
    /// are raw as well, without a note of their own.
    fn format_older_release(&mut self, value: ValueView<'_>, ty: &Type, release: RustRelease) -> String
    {
        let name = ty.name.as_deref();
        let previous = std::mem::replace(&mut self.in_older_release, true);
        let raw = match &ty.kind {
            TypeKind::Struct(fields) | TypeKind::Union(fields) if !ty.declaration => {
                self.format_members(value, &fields.members, name)
            }
            TypeKind::Tuple(fields) if !ty.declaration => self.format_members(value, &fields.members, None),
            _ => format_raw(Ok(value.bytes)),
        };
        self.in_older_release = previous;
        format!("{raw} {}", older_release_note(release))
    }

    /// The printer that renders a value of `id`, with the type it matched (`id` or the type
    /// under its aliases). `None` when the generic renderer applies, including a standard
    /// library type from a release older than the printers know.
    pub(super) fn active_printer(&self, id: TypeId) -> Option<(TypeId, &'a dyn PrettyPrinter)>
    {
        let types = self.types();
        let mut id = id;
        let mut ty = types.get(id)?;
        let mut printer = self.printer(&ty);
        if printer.is_none() {
            let underlying = types.strip_aliases(id);
            if underlying != id {
                ty = types.get(underlying)?;
                id = underlying;
                printer = self.printer(&ty);
            }
        }
        let printer = printer?;
        let older = printer.reads_std_layout(&ty) && types.release(id).is_some_and(|release| !release.is_supported());
        (!older).then_some((id, printer))
    }

    /// Run `f` with the type table, byte order and a target reader whose errors are text.
    pub(super) fn with_reader<R>(
        &mut self,
        f: impl FnOnce(&TypeTable, RunTimeEndian, &mut dyn FnMut(Address, usize) -> Result<Vec<u8>, String>) -> R,
    ) -> R
    {
        let types = match &self.types {
            Types::Borrowed(types) => *types,
            Types::Shared(types) => types.as_ref(),
        };
        let read = &mut *self.read;
        let mut read = |address: Address, len: usize| {
            let bytes = read(address, len).map_err(|error| error.to_string())?;
            if bytes.len() == len {
                Ok(bytes)
            } else {
                Err(format!("expected {len} bytes, read {}", bytes.len()))
            }
        };
        f(types, self.endian, &mut read)
    }

    fn printer(&self, ty: &Type) -> Option<&'a dyn PrettyPrinter>
    {
        // Scalars always render generically; no printer is asked.
        if matches!(ty.kind, TypeKind::Base(_)) {
            return None;
        }
        self.printers
            .iter()
            .copied()
            .find(|printer| printer.matches(ty, self.types()))
    }

    pub(super) fn format_members(&mut self, value: ValueView<'_>, members: &[Member], name: Option<&str>) -> String
    {
        // Rust describes tuple-struct fields with sequential names such as `__0`.
        let tuple_struct = name.is_some()
            && !members.is_empty()
            && members.iter().enumerate().all(|(index, member)| {
                member
                    .name
                    .as_deref()
                    .and_then(|name| name.strip_prefix("__"))
                    .and_then(|index| index.parse::<usize>().ok())
                    == Some(index)
            });
        let mut children = Vec::new();
        for member in members {
            if children.len() == self.options.max_elements || self.depth >= self.options.max_depth || self.remaining == 0 {
                children.push(ELLIPSIS.to_owned());
                break;
            }
            let text = match value.member(member, self.types()) {
                Some(child) => self.format(child),
                None => {
                    self.remaining -= 1;
                    self.unavailable("member layout or bytes unknown")
                }
            };
            children.push(if name.is_some() && !tuple_struct {
                format!("{}: {text}", member.name.as_deref().unwrap_or("?"))
            } else {
                text
            });
        }
        match (name, children.as_slice()) {
            (Some(name), _) if tuple_struct => format!("{name}({})", children.join(", ")),
            (Some(name), []) => format!("{name} {{}}"),
            (Some(name), _) => format!("{name} {{ {} }}", children.join(", ")),
            (None, [child]) if members.len() == 1 && child != ELLIPSIS => format!("({child},)"),
            (None, _) => format!("({})", children.join(", ")),
        }
    }

    pub(super) fn format_sequence(
        &mut self,
        element: Option<TypeId>,
        lengths: &[Option<u64>],
        address: Option<Address>,
        bytes: Option<&[u8]>,
    ) -> String
    {
        let Some(element) = element else {
            return self.unavailable("array element type unknown");
        };
        let Some(size) = self.types().get(element).and_then(|ty| ty.size) else {
            return self.unavailable("array element size unknown");
        };
        self.format_dimensions(address, bytes, element, size, lengths)
    }

    pub(super) fn read_sequence_prefix(&mut self, address: Address, count: u64, stride: u64)
    -> Result<Vec<u8>, Unavailable>
    {
        value_size(count.checked_mul(stride)).and_then(|size| self.read_memory(address, size))
    }

    fn format_dimensions(
        &mut self,
        address: Option<Address>,
        bytes: Option<&[u8]>,
        element: TypeId,
        size: u64,
        lengths: &[Option<u64>],
    ) -> String
    {
        let Some((&Some(len), inner)) = lengths.split_first() else {
            return self.unavailable("array length unknown");
        };
        let Some(stride) = inner.iter().try_fold(size, |stride, len| stride.checked_mul((*len)?)) else {
            return self.unavailable("invalid array layout");
        };
        let owned;
        let bytes = match (bytes, address) {
            (Some(bytes), _) => bytes,
            (None, Some(address)) => {
                let count = len.min(self.options.max_elements.min(self.remaining_children()) as u64);
                owned = match self.read_sequence_prefix(address, count, stride) {
                    Ok(bytes) => bytes,
                    Err(reason) => return self.unavailable(reason),
                };
                &owned
            }
            (None, None) => return self.unavailable("no storage"),
        };
        let value = ValueView {
            ty: element,
            bytes,
            address,
        };
        let mut children = Vec::new();
        for index in 0..len {
            if children.len() == self.options.max_elements || self.depth >= self.options.max_depth || self.remaining == 0 {
                children.push(ELLIPSIS.to_owned());
                break;
            }
            let child = index
                .checked_mul(stride)
                .and_then(|offset| value.slice(element, offset, stride));
            let text = match child {
                None => {
                    self.remaining -= 1;
                    self.unavailable("array element bytes missing")
                }
                Some(child) if inner.is_empty() => self.format(child),
                Some(child) => {
                    self.remaining -= 1;
                    self.depth += 1;
                    let text = self.format_dimensions(child.address, Some(child.bytes), element, size, inner);
                    self.depth -= 1;
                    text
                }
            };
            children.push(text);
        }
        format!("[{}]", children.join(", "))
    }

    fn format_pointer(&mut self, value: ValueView<'_>, pointer: &PointerType) -> String
    {
        if value.bytes.len() > 8 {
            return self.unavailable("invalid pointer width");
        }
        let Some(address) = unsigned(value.bytes, self.endian).and_then(|raw| u64::try_from(raw).ok()) else {
            return self.unavailable("invalid pointer bytes");
        };
        let text = format!("{address:#x}");
        if self.points_to_function(pointer) {
            return match self.function_name(Address::new(address)) {
                Some(name) => format!("{text} <{name}>"),
                None => text,
            };
        }
        if !matches!(pointer.kind, PointerKind::Reference { .. }) || self.in_pointee {
            return text;
        }
        self.in_pointee = true;
        let pointee = match pointer.pointee {
            _ if address == 0 => self.unavailable("null reference"),
            Some(ty) => self.format_at(ty, Address::new(address)),
            None => self.unavailable("pointee type unknown"),
        };
        self.in_pointee = false;
        format!("{text} -> {pointee}")
    }
}

impl ValueFormatter<'_>
{
    fn points_to_function(&self, pointer: &PointerType) -> bool
    {
        let types = self.types();
        pointer
            .pointee
            .and_then(|pointee| types.get(types.strip_aliases(pointee)))
            .is_some_and(|pointee| matches!(pointee.kind, TypeKind::Function(_)))
    }

    fn function_name(&mut self, address: Address) -> Option<String>
    {
        if address == Address::ZERO {
            return None;
        }
        self.function_symbol.as_mut()?(address)
    }
}

/// Render bytes in memory order as hex, or preserve the unavailable reason.
#[must_use]
pub(crate) fn format_raw(bytes: Result<&[u8], &Unavailable>) -> String
{
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(reason) => return unavailable_text(&reason.to_string()),
    };
    let mut text = String::from("0x");
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub(in crate::values) fn unavailable_text(reason: &str) -> String
{
    format!("<unavailable: {reason}>")
}

pub(super) fn unsigned(bytes: &[u8], endian: RunTimeEndian) -> Option<u128>
{
    if bytes.is_empty() || bytes.len() > 16 {
        return None;
    }
    let step = |bits, &byte| (bits << 8) | u128::from(byte);
    Some(match endian {
        RunTimeEndian::Big => bytes.iter().fold(0, step),
        RunTimeEndian::Little => bytes.iter().rev().fold(0, step),
    })
}

/// A base-type value's text, or why its bytes are not a valid value.
fn format_base(encoding: BaseEncoding, name: &str, endian: RunTimeEndian, bytes: &[u8]) -> Result<String, &'static str>
{
    if name == "()" && bytes.is_empty() {
        return Ok("()".to_owned());
    }
    let Some(bits) = unsigned(bytes, endian) else {
        return Ok(format_raw(Ok(bytes)));
    };
    Ok(match encoding {
        BaseEncoding::Signed | BaseEncoding::SignedChar => {
            let shift = 128 - 8 * bytes.len();
            (((bits << shift) as i128) >> shift).to_string()
        }
        BaseEncoding::Unsigned | BaseEncoding::UnsignedChar => bits.to_string(),
        BaseEncoding::Float => match bytes.len() {
            // `bits` holds exactly `bytes.len()` bytes, so each conversion succeeds.
            4 => u32::try_from(bits).map_or_else(|_| format_raw(Ok(bytes)), |bits| format!("{:?}", f32::from_bits(bits))),
            8 => u64::try_from(bits).map_or_else(|_| format_raw(Ok(bytes)), |bits| format!("{:?}", f64::from_bits(bits))),
            _ => format_raw(Ok(bytes)),
        },
        BaseEncoding::Boolean => match bits {
            0 => "false".to_owned(),
            1 => "true".to_owned(),
            _ => return Err("invalid bool"),
        },
        BaseEncoding::Char => u32::try_from(bits)
            .ok()
            .and_then(char::from_u32)
            .map(|ch| format!("{ch:?}"))
            .ok_or("invalid char")?,
        BaseEncoding::Other(_) => format_raw(Ok(bytes)),
    })
}

#[cfg(test)]
mod cache_tests
{
    use gimli::write::DwarfUnit;
    use gimli::{Encoding, Format};

    use super::super::location::tests::synthetic_dwarf;
    use super::*;

    #[test]
    fn prefetch_cache_handles_shadowed_and_overlapping_ranges()
    {
        let encoding = Encoding {
            format: Format::Dwarf64,
            version: 5,
            address_size: 8,
        };
        let types = TypeTable::build(
            synthetic_dwarf(DwarfUnit::new(encoding), RunTimeEndian::Little),
            RunTimeEndian::Little,
        );
        let mem: Vec<u8> = (0..128u8).collect();
        let mut reads = Vec::new();
        let mut read = |addr: Address, len: usize| -> DebuggerResult<Vec<u8>> {
            reads.push((addr.value(), len));
            let start = usize::try_from(addr.value() - 0x1000).expect("offset");
            Ok(mem[start..start + len].to_vec())
        };
        let mut formatter = ValueFormatter::reading(&types, RunTimeEndian::Little, FormatOptions::default(), &mut read);

        // Cache a narrow entry, then a wider range that shadows it, then a partial overlap.
        formatter.prefetch(Address::new(0x1010), 8, 64);
        formatter.prefetch(Address::new(0x1000), 32, 64);
        formatter.prefetch(Address::new(0x1018), 32, 64);

        // Every sub-range across both spans must hit the cache with no extra target reads.
        assert_eq!(formatter.read_memory(Address::new(0x1004), 4).unwrap(), &mem[4..8]);
        assert_eq!(formatter.read_memory(Address::new(0x1010), 8).unwrap(), &mem[16..24]);
        assert_eq!(formatter.read_memory(Address::new(0x1018), 16).unwrap(), &mem[24..40]);
        assert_eq!(formatter.read_memory(Address::new(0x1028), 16).unwrap(), &mem[40..56]);
        drop(formatter);
        assert_eq!(reads, [(0x1010, 8), (0x1000, 32), (0x1018, 32)]);
    }
}
