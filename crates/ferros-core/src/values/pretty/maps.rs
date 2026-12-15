//! Walk initialized entries in Rust's hash tables and B-trees for rendering and lookup.

mod keys;

use std::collections::HashSet;

use gimli::RunTimeEndian;

use self::keys::Key;
use super::{PrettyPrinter, field, raw_layout, thin_pointer, usize_value, word};
use crate::types::Address;
use crate::values::format::{ELLIPSIS, ValueFormatter, ValueView, unsigned};
use crate::values::path::IndexLiteral;
use crate::values::tree::Children;
use crate::values::types::{BaseEncoding, Type, TypeId, TypeKind, TypeTable};

const STD_MAP: &str = "std::collections::hash::map::HashMap<";
const STD_SET: &str = "std::collections::hash::set::HashSet<";
const HASH_MAP: &str = "hashbrown::map::HashMap<";
const HASH_SET: &str = "hashbrown::set::HashSet<";
const TREE_MAP: &str = "alloc::collections::btree::map::BTreeMap<";
const TREE_SET: &str = "alloc::collections::btree::set::BTreeSet<";
const MAX_CONTROL_BYTES: u64 = 64 * 1024;
const CONTROL_CHUNK: u64 = 4096;
// Paging seeks through control bytes, counting occupied buckets without reading entries.
const MAX_SEEK_CONTROL_BYTES: u64 = 4 * 1024 * 1024;
const SEEK_CHUNK: u64 = 64 * 1024;
// Nodes a B-tree page may walk, skipped ones included, before it gives up.
const MAX_TREE_NODES: u64 = 1 << 18;
const MAX_LOOKUP_ENTRIES: u64 = 4096;
// A valid tree with a 64-bit element count cannot have this many levels.
const MAX_TREE_HEIGHT: u64 = 63;

#[derive(Clone, Copy)]
pub(in crate::values) enum MapKind
{
    HashMap,
    HashSet,
    BTreeMap,
    BTreeSet,
}

impl MapKind
{
    fn of(ty: &Type) -> Option<Self>
    {
        let name = ty.name.as_deref()?;
        if name.starts_with(STD_MAP) || name.starts_with(HASH_MAP) {
            Some(Self::HashMap)
        } else if name.starts_with(STD_SET) || name.starts_with(HASH_SET) {
            Some(Self::HashSet)
        } else if name.starts_with(TREE_MAP) {
            Some(Self::BTreeMap)
        } else if name.starts_with(TREE_SET) {
            Some(Self::BTreeSet)
        } else {
            None
        }
    }

    pub(in crate::values) fn indexable(ty: &Type) -> Option<Self>
    {
        Self::of(ty).filter(|kind| matches!(kind, Self::HashMap | Self::BTreeMap))
    }

    pub(in crate::values) fn lookup(
        self,
        view: ValueView<'_>,
        literal: &IndexLiteral,
        formatter: &mut ValueFormatter<'_>,
    ) -> Result<(TypeId, Address), String>
    {
        let noun = match self {
            Self::HashMap => "HashMap",
            Self::BTreeMap => "BTreeMap",
            _ => return Err("map lookup requires a HashMap or BTreeMap".to_owned()),
        };
        let unknown = || format!("unrecognized {noun} layout");
        let corrupt = |reason| format!("corrupt {noun} layout: {reason}");
        let types = formatter.types();
        let endian = formatter.endian();
        let ty = resolved(types, view.ty).ok_or_else(unknown)?;
        let TypeKind::Struct(fields) = &ty.kind else {
            return Err(unknown());
        };
        let key_ty = fields.template_param("K").and_then(|param| param.ty).ok_or_else(unknown)?;
        let key = Key::new(key_ty, literal, types)?;
        let mut found = None;
        let mut visited = 0;
        let mut compare = |entry: Entry, formatter: &mut ValueFormatter<'_>| {
            visited += 1;
            if key.matches(entry.key, formatter)? {
                found = entry.value;
                return Ok(true);
            }
            Ok(false)
        };
        let len = match self {
            Self::HashMap => {
                let raw = hash_raw(view, self, types).ok_or_else(unknown)?;
                let len = raw.len(types, endian).ok_or_else(unknown)?;
                if len > 0 {
                    let table = raw.layout(self, len, types, endian).ok_or_else(unknown)?.map_err(corrupt)?;
                    table
                        .visit(len.min(MAX_LOOKUP_ENTRIES), formatter, &mut compare)
                        .map_err(corrupt)?;
                }
                len
            }
            Self::BTreeMap => {
                let len = tree_len(view, types, endian).ok_or_else(unknown)?;
                if len > 0 {
                    let (tree, address, height) = tree_root(view, types, endian)
                        .ok_or_else(|| corrupt("invalid B-tree root or node layout".to_owned()))?
                        .map_err(corrupt)?;
                    tree.visit_entries(address, height, 0, len.min(MAX_LOOKUP_ENTRIES), formatter, &mut compare)
                        .map_err(corrupt)?;
                }
                len
            }
            _ => unreachable!(),
        };
        if let Some(value) = found {
            Ok((value.ty, value.address))
        } else if visited < len {
            Err(format!("{noun} lookup traversal limit reached"))
        } else {
            Err("map key not found".to_owned())
        }
    }
}

pub(super) struct MapPrinter;

impl PrettyPrinter for MapPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        MapKind::of(ty).is_some()
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let limit = formatter.options().max_elements.min(formatter.remaining_children()) as u64;
        let Some(kind) = formatter.types().get(value.ty).and_then(|ty| MapKind::of(&ty)) else {
            return raw_layout(value, formatter);
        };
        let preview = match kind {
            MapKind::BTreeMap => tree_preview(value, limit, formatter),
            // A set is a map whose zero-sized values are not shown.
            MapKind::BTreeSet => field(value, "map", formatter.types()).and_then(|map| {
                let (len, entries) = tree_preview(map, limit, formatter)?;
                let keys = entries.map(|entries| entries.into_iter().map(|entry| Entry { value: None, ..entry }).collect());
                Some((len, keys))
            }),
            kind => hash_preview(value, kind, limit, formatter),
        };
        let Some((len, entries)) = preview else {
            return raw_layout(value, formatter);
        };
        let entries = match entries {
            Ok(entries) => entries,
            Err(reason) => return formatter.unavailable(reason),
        };
        let mut children = Vec::new();
        for entry in entries {
            if formatter.remaining_children() == 0 {
                break;
            }
            let key = formatter.format_at(entry.key.ty, entry.key.address);
            children.push(match entry.value {
                Some(value) => format!("{key}: {}", formatter.format_at(value.ty, value.address)),
                None => key,
            });
        }
        if (children.len() as u64) < len {
            children.push(ELLIPSIS.to_owned());
            format!("{{{}}} (len: {len})", children.join(", "))
        } else {
            format!("{{{}}}", children.join(", "))
        }
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let types = formatter.types();
        let kind = MapKind::of(&*types.get(value.ty)?)?;
        let len = map_len(value, kind, types, formatter.endian())?;
        Children::entries(value, kind, len)
    }
}

/// A key or value in target memory.
pub(in crate::values) struct Location
{
    pub(in crate::values) ty: TypeId,
    pub(in crate::values) address: Address,
}

/// A map entry, or a set's key without a value.
pub(in crate::values) struct Entry
{
    pub(in crate::values) key: Location,
    pub(in crate::values) value: Option<Location>,
}

const UNRECOGNIZED_MAP: &str = "unrecognized map layout";

/// Entries `start..start + count` of `value`, a map or set of `kind`, in the order the
/// printer lists them, fewer past its length.
///
/// Entries before `start` are counted, not read, so memory is proportional to `count`.
/// A page beyond the walk's budget (control bytes of a hash table, nodes of a B-tree) is
/// a traversal-limit error, never a short page.
pub(in crate::values) fn map_entries(
    value: ValueView<'_>,
    kind: MapKind,
    start: u64,
    count: u64,
    formatter: &mut ValueFormatter<'_>,
) -> Result<Vec<Entry>, String>
{
    match kind {
        MapKind::BTreeMap => tree_page(value, start, count, formatter),
        MapKind::BTreeSet => {
            let map = field(value, "map", formatter.types()).ok_or(UNRECOGNIZED_MAP)?;
            Ok(tree_page(map, start, count, formatter)?
                .into_iter()
                .map(|entry| Entry { value: None, ..entry })
                .collect())
        }
        kind => hash_page(value, kind, start, count, formatter),
    }
}

/// The number of entries of `value`, a map or set of `kind`.
fn map_len(value: ValueView<'_>, kind: MapKind, types: &TypeTable, endian: RunTimeEndian) -> Option<u64>
{
    match kind {
        MapKind::BTreeMap => tree_len(value, types, endian),
        MapKind::BTreeSet => tree_len(field(value, "map", types)?, types, endian),
        kind => hash_raw(value, kind, types)?.len(types, endian),
    }
}

#[derive(Clone, Copy)]
struct Slot
{
    ty: TypeId,
    offset: u64,
    size: u64,
}

impl Slot
{
    fn named(container: &Type, name: &str, types: &TypeTable) -> Option<Self>
    {
        let (TypeKind::Struct(fields) | TypeKind::Tuple(fields)) = &container.kind else {
            return None;
        };
        let member = fields.member(name)?;
        let ty = member.ty?;
        let size = types.get(ty)?.size?;
        let offset = member.offset?;
        if member.bit_size.is_some() || offset.checked_add(size)? > container.size? {
            return None;
        }
        Some(Self { ty, offset, size })
    }

    fn at(self, base: Address) -> Result<Location, String>
    {
        Ok(Location {
            ty: self.ty,
            address: base.checked_add(self.offset).ok_or("map slot address overflows")?,
        })
    }

    fn read_word(self, base: Address, formatter: &mut ValueFormatter<'_>) -> Result<u64, String>
    {
        let bytes = formatter
            .read_memory(
                self.at(base)?.address,
                usize::try_from(self.size).map_err(|_| "map word too large".to_owned())?,
            )
            .map_err(|err| err.to_string())?;
        word(&bytes, formatter.endian()).ok_or_else(|| "invalid map word".to_owned())
    }
}

type Preview = (u64, Result<Vec<Entry>, String>);

struct HashTable
{
    control: Address,
    buckets: u64,
    stride: u64,
    key: Slot,
    value: Option<Slot>,
}

struct RawHash<'a>
{
    table: ValueView<'a>,
    header: ValueView<'a>,
}

fn hash_raw<'a>(value: ValueView<'a>, kind: MapKind, types: &TypeTable) -> Option<RawHash<'a>>
{
    let ty = resolved(types, value.ty)?;
    let name = ty.name.as_deref()?;
    let base = if name.starts_with(STD_MAP) || name.starts_with(STD_SET) {
        field(value, "base", types)?
    } else {
        value
    };
    let map = if matches!(kind, MapKind::HashSet) {
        field(base, "map", types)?
    } else {
        base
    };
    let table = field(map, "table", types)?;
    Some(RawHash {
        table,
        header: field(table, "table", types)?,
    })
}

impl RawHash<'_>
{
    fn len(&self, types: &TypeTable, endian: RunTimeEndian) -> Option<u64>
    {
        usize_value(field(self.header, "items", types)?, types, endian)
    }

    fn layout(&self, kind: MapKind, len: u64, types: &TypeTable, endian: RunTimeEndian)
    -> Option<Result<HashTable, String>>
    {
        let table_type = resolved(types, self.table.ty)?;
        let TypeKind::Struct(fields) = &table_type.kind else {
            return None;
        };
        let tuple = resolved(types, fields.template_param("T")?.ty?)?;
        let key = Slot::named(&tuple, "__0", types)?;
        let value = if matches!(kind, MapKind::HashSet) {
            None
        } else {
            Some(Slot::named(&tuple, "__1", types)?)
        };
        let mask = usize_value(field(self.header, "bucket_mask", types)?, types, endian)?;
        let control = field(field(self.header, "ctrl", types)?, "pointer", types)?;
        let (control, byte) = thin_pointer(control, types, endian)?;
        let byte = resolved(types, byte)?;
        if byte.name.as_deref() != Some("u8") || byte.size != Some(1) {
            return None;
        }
        let Some(buckets) = mask.checked_add(1).filter(|n| n.is_power_of_two() && *n > len) else {
            return Some(Err("invalid hash table bucket count".to_owned()));
        };
        if control == Address::ZERO {
            return Some(Err("null hash table control pointer".to_owned()));
        }
        Some(Ok(HashTable {
            control,
            buckets,
            stride: tuple.size?,
            key,
            value,
        }))
    }
}

fn hash_preview(value: ValueView<'_>, kind: MapKind, limit: u64, formatter: &mut ValueFormatter<'_>) -> Option<Preview>
{
    let types = formatter.types();
    let endian = formatter.endian();
    let raw = hash_raw(value, kind, types)?;
    let len = raw.len(types, endian)?;
    if len == 0 || limit == 0 {
        return Some((len, Ok(Vec::new())));
    }
    let table = raw.layout(kind, len, types, endian)?;
    let mut entries = Vec::new();
    let result = table.and_then(|table| {
        table.visit(len.min(limit), formatter, &mut |entry, _| {
            entries.push(entry);
            Ok(false)
        })
    });
    Some((len, result.map(|()| entries)))
}

/// Entries `start..start + count` of a hash map or set, fewer past its length.
fn hash_page(
    value: ValueView<'_>,
    kind: MapKind,
    start: u64,
    count: u64,
    formatter: &mut ValueFormatter<'_>,
) -> Result<Vec<Entry>, String>
{
    let types = formatter.types();
    let endian = formatter.endian();
    let raw = hash_raw(value, kind, types).ok_or(UNRECOGNIZED_MAP)?;
    let len = raw.len(types, endian).ok_or(UNRECOGNIZED_MAP)?;
    let count = count.min(len.saturating_sub(start));
    if count == 0 {
        return Ok(Vec::new());
    }
    raw.layout(kind, len, types, endian)
        .ok_or(UNRECOGNIZED_MAP)??
        .page(start, count, formatter)
}

impl HashTable
{
    /// The entry in occupied `bucket`.
    fn entry(&self, bucket: u64) -> Result<Entry, String>
    {
        // Occupied buckets run backwards immediately before the control bytes.
        let distance = (bucket + 1).checked_mul(self.stride).ok_or("hash bucket offset overflows")?;
        let address = self.control.checked_sub(distance).ok_or("hash bucket address underflows")?;
        Ok(Entry {
            key: self.key.at(address)?,
            value: self.value.map(|slot| slot.at(address)).transpose()?,
        })
    }

    /// Pass each occupied bucket among the first `scan_len` to `visitor`, reading control
    /// bytes `chunk` at a time. True when `visitor` stops the scan.
    fn scan(
        &self,
        scan_len: u64,
        chunk: u64,
        formatter: &mut ValueFormatter<'_>,
        visitor: &mut impl FnMut(u64, &mut ValueFormatter<'_>) -> Result<bool, String>,
    ) -> Result<bool, String>
    {
        let mut offset = 0;
        while offset < scan_len {
            let size = (scan_len - offset).min(chunk);
            let address = self.control.checked_add(offset).ok_or("hash control address overflows")?;
            let controls = formatter
                .read_memory(address, usize::try_from(size).map_err(|_| "hash control chunk too large")?)
                .map_err(|err| err.to_string())?;
            for (index, tag) in controls.into_iter().enumerate() {
                if tag & 0x80 == 0 && visitor(offset + index as u64, formatter)? {
                    return Ok(true);
                }
            }
            offset += size;
        }
        Ok(false)
    }

    /// Visit up to `limit` entries from the start of the table, for a preview or lookup.
    fn visit(
        &self,
        limit: u64,
        formatter: &mut ValueFormatter<'_>,
        visitor: &mut impl FnMut(Entry, &mut ValueFormatter<'_>) -> Result<bool, String>,
    ) -> Result<(), String>
    {
        let mut visited = 0;
        // Sparse tables can have far more buckets than entries. Limit work even when
        // few occupied buckets appear in the scanned prefix.
        let scan_len = self.buckets.min(MAX_CONTROL_BYTES);
        let stopped = self.scan(scan_len, CONTROL_CHUNK, formatter, &mut |bucket, formatter| {
            visited += 1;
            Ok(visitor(self.entry(bucket)?, formatter)? || visited == limit)
        })?;
        if !stopped && scan_len == self.buckets {
            return Err("hash table has fewer occupied buckets than its count".to_owned());
        }
        Ok(())
    }

    /// Entries `start..start + count`, all below the table's count. Buckets before
    /// `start` are counted from their control bytes, not read.
    fn page(&self, start: u64, count: u64, formatter: &mut ValueFormatter<'_>) -> Result<Vec<Entry>, String>
    {
        let mut seen = 0;
        let mut entries = Vec::new();
        let scan_len = self.buckets.min(MAX_SEEK_CONTROL_BYTES);
        let filled = self.scan(scan_len, SEEK_CHUNK, formatter, &mut |bucket, _| {
            if seen >= start {
                entries.push(self.entry(bucket)?);
            }
            seen += 1;
            Ok(entries.len() as u64 == count)
        })?;
        if filled {
            Ok(entries)
        } else if scan_len == self.buckets {
            Err("hash table has fewer occupied buckets than its count".to_owned())
        } else {
            Err(format!(
                "hash table traversal limit reached ({MAX_SEEK_CONTROL_BYTES} buckets)"
            ))
        }
    }
}

struct Tree
{
    len: Slot,
    keys: Slots,
    values: Slots,
    edges: Option<(Slots, Slot)>,
}

struct Slots
{
    offset: u64,
    stride: u64,
    count: u64,
    ty: TypeId,
}

impl Slots
{
    fn of(slot: Slot, types: &TypeTable) -> Option<Self>
    {
        let array = resolved(types, slot.ty)?;
        let TypeKind::Array(array) = &array.kind else {
            return None;
        };
        let [Some(count)] = array.lengths.as_slice() else {
            return None;
        };
        let wrapper = resolved(types, array.element?)?;
        let TypeKind::Union(fields) = &wrapper.kind else {
            return None;
        };
        if !wrapper.name.as_deref()?.starts_with("core::mem::maybe_uninit::MaybeUninit<") {
            return None;
        }
        // MaybeUninit has the size and alignment of its type parameter.
        let ty = fields.template_param("T")?.ty?;
        let stride = types.get(ty)?.size?;
        if wrapper.size != Some(stride) || stride.checked_mul(*count)? != slot.size {
            return None;
        }
        Some(Self {
            offset: slot.offset,
            stride,
            count: *count,
            ty,
        })
    }

    fn at(&self, base: Address, index: u64) -> Result<Location, String>
    {
        let offset = index
            .checked_mul(self.stride)
            .and_then(|offset| offset.checked_add(self.offset))
            .ok_or("B-tree slot offset overflows")?;
        Ok(Location {
            ty: self.ty,
            address: base.checked_add(offset).ok_or("B-tree slot address overflows")?,
        })
    }
}

fn resolved(types: &TypeTable, ty: TypeId) -> Option<std::sync::Arc<Type>>
{
    types.get(types.strip_aliases(ty))
}

fn some_payload<'a>(option: ValueView<'a>, types: &TypeTable, endian: RunTimeEndian) -> Option<ValueView<'a>>
{
    let ty = resolved(types, option.ty)?;
    let TypeKind::Enum(layout) = &ty.kind else {
        return None;
    };
    let tag = option.member(layout.discriminant.as_ref()?, types)?;
    let variant = layout.variant_for(unsigned(tag.bytes, endian)?)?;
    let [payload] = variant.members.as_slice() else {
        return None;
    };
    if variant.name.as_deref() != Some("Some") {
        return None;
    }
    field(option.member(payload, types)?, "__0", types)
}

fn pointer_slot(non_null: TypeId, types: &TypeTable) -> Option<(Slot, TypeId)>
{
    let wrapper = resolved(types, non_null)?;
    let slot = Slot::named(&wrapper, "pointer", types)?;
    let ty = resolved(types, slot.ty)?;
    let TypeKind::Pointer(pointer) = &ty.kind else {
        return None;
    };
    (1..=8).contains(&slot.size).then_some((slot, pointer.pointee?))
}

fn tree_layout(leaf_ty: TypeId, height: u64, types: &TypeTable) -> Option<Tree>
{
    let leaf = resolved(types, leaf_ty)?;
    let len = Slot::named(&leaf, "len", types)?;
    if len.size != 2 || !matches!(resolved(types, len.ty)?.kind, TypeKind::Base(BaseEncoding::Unsigned)) {
        return None;
    }
    let keys = Slots::of(Slot::named(&leaf, "keys", types)?, types)?;
    let values = Slots::of(Slot::named(&leaf, "vals", types)?, types)?;
    if keys.count == 0 || keys.count != values.count {
        return None;
    }
    let edges = if height == 0 {
        None
    } else {
        // A leaf's parent type identifies its corresponding internal node in this unit.
        let parent = resolved(types, Slot::named(&leaf, "parent", types)?.ty)?;
        let TypeKind::Enum(layout) = &parent.kind else {
            return None;
        };
        let (_, internal_ty) = pointer_slot(layout.template_param("T")?.ty?, types)?;
        let internal = resolved(types, internal_ty)?;
        let data = Slot::named(&internal, "data", types)?;
        let edges = Slots::of(Slot::named(&internal, "edges", types)?, types)?;
        let (pointer, child) = pointer_slot(edges.ty, types)?;
        let leaf = types.strip_aliases(leaf_ty);
        if data.offset != 0
            || types.strip_aliases(data.ty) != leaf
            || types.strip_aliases(child) != leaf
            || edges.count != keys.count.checked_add(1)?
        {
            return None;
        }
        Some((edges, pointer))
    };
    Some(Tree {
        len,
        keys,
        values,
        edges,
    })
}

fn tree_len(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<u64>
{
    usize_value(field(value, "length", types)?, types, endian)
}

fn tree_root(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian)
-> Option<Result<(Tree, Address, u64), String>>
{
    let root = some_payload(field(value, "root", types)?, types, endian)?;
    let height = usize_value(field(root, "height", types)?, types, endian)?;
    if height > MAX_TREE_HEIGHT {
        return Some(Err("invalid B-tree height".to_owned()));
    }
    let pointer = field(field(root, "node", types)?, "pointer", types)?;
    let (address, leaf_ty) = thin_pointer(pointer, types, endian)?;
    let tree = tree_layout(leaf_ty, height, types)?;
    Some(Ok((tree, address, height)))
}

fn tree_preview(value: ValueView<'_>, limit: u64, formatter: &mut ValueFormatter<'_>) -> Option<Preview>
{
    let types = formatter.types();
    let endian = formatter.endian();
    let len = tree_len(value, types, endian)?;
    if len == 0 || limit == 0 {
        return Some((len, Ok(Vec::new())));
    }
    let root = tree_root(value, types, endian)?;
    let mut entries = Vec::new();
    let result = root.and_then(|(tree, address, height)| {
        tree.visit_entries(address, height, 0, len.min(limit), formatter, &mut |entry, _| {
            entries.push(entry);
            Ok(false)
        })
    });
    Some((len, result.map(|()| entries)))
}

/// Entries `start..start + count` of a B-tree map, fewer past its length.
fn tree_page(value: ValueView<'_>, start: u64, count: u64, formatter: &mut ValueFormatter<'_>)
-> Result<Vec<Entry>, String>
{
    let types = formatter.types();
    let endian = formatter.endian();
    let len = tree_len(value, types, endian).ok_or(UNRECOGNIZED_MAP)?;
    let count = count.min(len.saturating_sub(start));
    if count == 0 {
        return Ok(Vec::new());
    }
    let (tree, address, height) = tree_root(value, types, endian).ok_or(UNRECOGNIZED_MAP)??;
    let mut entries = Vec::new();
    tree.visit_entries(address, height, start, count, formatter, &mut |entry, _| {
        entries.push(entry);
        Ok(false)
    })?;
    Ok(entries)
}

struct TreeWalk<'a, F>
{
    seen: HashSet<Address>,
    /// Entries still to pass over, counted but not read.
    skip: u64,
    remaining: u64,
    /// Nodes the walk may still enter.
    nodes: u64,
    visitor: &'a mut F,
}

impl Tree
{
    /// Visit `limit` entries in key order after skipping `skip`, within [`MAX_TREE_NODES`].
    fn visit_entries(
        &self,
        node: Address,
        height: u64,
        skip: u64,
        limit: u64,
        formatter: &mut ValueFormatter<'_>,
        visitor: &mut impl FnMut(Entry, &mut ValueFormatter<'_>) -> Result<bool, String>,
    ) -> Result<(), String>
    {
        self.walk_entries(node, height, skip, limit, MAX_TREE_NODES, formatter, visitor)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "recursive walk threads its depth, bounds, and sinks through each call"
    )]
    fn walk_entries(
        &self,
        node: Address,
        height: u64,
        skip: u64,
        limit: u64,
        nodes: u64,
        formatter: &mut ValueFormatter<'_>,
        visitor: &mut impl FnMut(Entry, &mut ValueFormatter<'_>) -> Result<bool, String>,
    ) -> Result<(), String>
    {
        let mut walk = TreeWalk {
            seen: HashSet::new(),
            skip,
            remaining: limit,
            nodes,
            visitor,
        };
        if self.visit(node, height, &mut walk, formatter)? {
            Ok(())
        } else {
            Err("B-tree has fewer entries than its count".to_owned())
        }
    }

    /// Visit initialized entries in key order, stopping at the limit or on a visitor match.
    fn visit(
        &self,
        node: Address,
        height: u64,
        walk: &mut TreeWalk<'_, impl FnMut(Entry, &mut ValueFormatter<'_>) -> Result<bool, String>>,
        formatter: &mut ValueFormatter<'_>,
    ) -> Result<bool, String>
    {
        if node == Address::ZERO || !walk.seen.insert(node) {
            return Err("null or repeated B-tree node".to_owned());
        }
        if walk.nodes == 0 {
            return Err(format!("B-tree traversal limit reached ({MAX_TREE_NODES} nodes)"));
        }
        walk.nodes -= 1;
        let len = self.len.read_word(node, formatter)?;
        if len == 0 || len > self.keys.count {
            return Err("invalid B-tree node length".to_owned());
        }
        if height == 0 && walk.skip >= len {
            walk.skip -= len;
            return Ok(false);
        }
        for index in 0..=len {
            if height > 0 {
                let (edges, pointer) = self.edges.as_ref().ok_or("missing B-tree edge layout")?;
                let edge = edges.at(node, index)?;
                let child = Address::new(pointer.read_word(edge.address, formatter)?);
                if self.visit(child, height - 1, walk, formatter)? {
                    return Ok(true);
                }
            }
            if index < len && walk.skip > 0 {
                walk.skip -= 1;
            } else if index < len {
                let entry = Entry {
                    key: self.keys.at(node, index)?,
                    value: Some(self.values.at(node, index)?),
                };
                walk.remaining -= 1;
                if (walk.visitor)(entry, formatter)? || walk.remaining == 0 {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::values::pretty::tests::with_mock_memory;

    #[test]
    fn hash_walk_rejects_missing_occupied_buckets()
    {
        let control = Address::new(0x1000);
        // Both empty (`0xff`) and deleted (`0x80`) control bytes share the high bit.
        for controls in [[0xff; 4], [0x80; 4], [0xff, 0x80, 0xff, 0x80]] {
            with_mock_memory(control, controls, |ty, formatter| {
                let table = HashTable {
                    control,
                    buckets: 4,
                    stride: 1,
                    key: Slot { ty, offset: 0, size: 1 },
                    value: None,
                };
                let error = table
                    .visit(1, formatter, &mut |_, _| panic!("all buckets are empty or deleted"))
                    .unwrap_err();
                assert_eq!(error, "hash table has fewer occupied buckets than its count");
            });
        }
    }

    #[test]
    fn btree_walk_rejects_invalid_node_lengths_and_cycles()
    {
        let node = Address::new(0x1000);
        for (len, reason) in [(2, "invalid B-tree node length"), (1, "null or repeated B-tree node")] {
            let mut bytes = vec![len, 0];
            bytes.extend(node.value().to_le_bytes());
            with_mock_memory(node, bytes, |ty, formatter| {
                let pointer = Slot { ty, offset: 0, size: 8 };
                let entries = || Slots {
                    ty,
                    offset: 0,
                    stride: 1,
                    count: 1,
                };
                let tree = Tree {
                    len: Slot { ty, offset: 0, size: 2 },
                    keys: entries(),
                    values: entries(),
                    edges: Some((
                        Slots {
                            ty,
                            offset: 2,
                            stride: 8,
                            count: 2,
                        },
                        pointer,
                    )),
                };
                let error = tree
                    .visit_entries(node, 1, 0, 1, formatter, &mut |_, _| panic!("invalid node"))
                    .unwrap_err();
                assert_eq!(error, reason);
            });
        }
    }

    /// A height-1 tree: a root with one entry over two leaves with one entry each.
    fn three_entry_tree(test: impl FnOnce(&Tree, Address, &mut ValueFormatter<'_>))
    {
        let base = Address::new(0x1000);
        let mut bytes = vec![0; 0x300];
        bytes[0] = 1;
        bytes[2..10].copy_from_slice(&0x1100_u64.to_le_bytes());
        bytes[10..18].copy_from_slice(&0x1200_u64.to_le_bytes());
        bytes[0x100] = 1;
        bytes[0x200] = 1;
        with_mock_memory(base, bytes, |ty, formatter| {
            let entries = || Slots {
                ty,
                offset: 0,
                stride: 1,
                count: 1,
            };
            let tree = Tree {
                len: Slot { ty, offset: 0, size: 2 },
                keys: entries(),
                values: entries(),
                edges: Some((
                    Slots {
                        ty,
                        offset: 2,
                        stride: 8,
                        count: 2,
                    },
                    Slot { ty, offset: 0, size: 8 },
                )),
            };
            test(&tree, base, formatter);
        });
    }

    #[test]
    fn btree_page_skips_entries_before_start_without_visiting_them()
    {
        // Key order: the first leaf, the root, the second leaf.
        for (skip, key) in [(0, 0x1100), (1, 0x1000), (2, 0x1200)] {
            three_entry_tree(|tree, root, formatter| {
                let mut keys = Vec::new();
                tree.visit_entries(root, 1, skip, 1, formatter, &mut |entry, _| {
                    keys.push(entry.key.address.value());
                    Ok(false)
                })
                .expect("a page");
                assert_eq!(keys, vec![key], "skip {skip}");
            });
        }
    }

    #[test]
    fn btree_walk_stops_at_its_node_budget()
    {
        three_entry_tree(|tree, root, formatter| {
            let error = tree
                .walk_entries(root, 1, 2, 1, 2, formatter, &mut |_, _| panic!("past the budget"))
                .unwrap_err();
            assert!(error.contains("B-tree traversal limit"), "{error}");
        });
    }

    fn byte_table(control: Address, buckets: u64, ty: TypeId) -> HashTable
    {
        HashTable {
            control,
            buckets,
            stride: 1,
            key: Slot { ty, offset: 0, size: 1 },
            value: None,
        }
    }

    #[test]
    fn hash_page_seeks_past_the_buckets_before_start()
    {
        let control = Address::new(0x1000);
        // Occupied buckets 1, 4, 5 and 7.
        let controls = [0xff, 0x01, 0x80, 0xff, 0x02, 0x03, 0xff, 0x04];
        with_mock_memory(control, controls, |ty, formatter| {
            let table = byte_table(control, 8, ty);
            let keys: Vec<_> = table
                .page(1, 2, formatter)
                .expect("a page")
                .into_iter()
                .map(|entry| entry.key.address.value())
                .collect();
            // Bucket `b`'s entry sits `b + 1` strides before the control bytes.
            assert_eq!(keys, vec![0x1000 - 5, 0x1000 - 6]);
            let error = table.page(3, 2, formatter).err().expect("only four occupied");
            assert_eq!(error, "hash table has fewer occupied buckets than its count");
        });
    }

    #[test]
    fn hash_page_beyond_its_scan_budget_is_an_error_not_a_short_page()
    {
        let control = Address::new(0x10_0000);
        let mut controls = vec![0xff; usize::try_from(MAX_SEEK_CONTROL_BYTES).unwrap()];
        controls[0] = 0;
        with_mock_memory(control, controls, |ty, formatter| {
            let table = byte_table(control, MAX_SEEK_CONTROL_BYTES * 2, ty);
            let error = table.page(1, 1, formatter).err().expect("past the budget");
            assert!(error.contains("hash table traversal limit"), "{error}");
        });
    }
}
