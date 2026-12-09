//! Render ring buffers, linked lists and binary heaps from their debug info.

use std::collections::HashSet;

use gimli::RunTimeEndian;

use super::vec::VecLayout;
use super::{PrettyPrinter, field, raw_layout, usize_value, vec, vec_layout, word};
use crate::types::Address;
use crate::values::format::{ELLIPSIS, ValueFormatter, ValueView};
use crate::values::tree::Children;
use crate::values::types::{Type, TypeId, TypeKind, TypeTable};

const VEC_DEQUE_NAME: &str = "alloc::collections::vec_deque::VecDeque<";
const LINKED_LIST_NAME: &str = "alloc::collections::linked_list::LinkedList<";
const BINARY_HEAP_NAME: &str = "alloc::collections::binary_heap::BinaryHeap<";
const MAX_LIST_NODES: u64 = 4096;

#[derive(Clone, Copy)]
pub(in crate::values) enum CollectionKind
{
    VecDeque,
    LinkedList,
    BinaryHeap,
}

impl CollectionKind
{
    pub(in crate::values) fn of(ty: &Type) -> Option<Self>
    {
        let name = ty.name.as_deref()?;
        if name.starts_with(VEC_DEQUE_NAME) {
            Some(Self::VecDeque)
        } else if name.starts_with(LINKED_LIST_NAME) {
            Some(Self::LinkedList)
        } else if name.starts_with(BINARY_HEAP_NAME) {
            Some(Self::BinaryHeap)
        } else {
            None
        }
    }
}

pub(super) struct CollectionPrinter;

impl PrettyPrinter for CollectionPrinter
{
    fn reads_std_layout(&self, _ty: &Type) -> bool
    {
        true
    }

    fn matches(&self, ty: &Type, _types: &TypeTable) -> bool
    {
        CollectionKind::of(ty).is_some()
    }

    fn format(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> String
    {
        let types = formatter.types();
        let endian = formatter.endian();
        let text = match types.get(value.ty).as_deref().and_then(CollectionKind::of) {
            Some(CollectionKind::VecDeque) => ring_layout(value, types, endian).map(|ring| ring.format(formatter)),
            Some(CollectionKind::LinkedList) => list_layout(value, types, endian).map(|list| list.format(formatter)),
            Some(CollectionKind::BinaryHeap) => format_heap(value, formatter),
            None => None,
        };
        text.unwrap_or_else(|| raw_layout(value, formatter))
    }

    fn children(&self, value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<Children>
    {
        let types = formatter.types();
        let endian = formatter.endian();
        match types.get(value.ty).as_deref().and_then(CollectionKind::of)? {
            CollectionKind::VecDeque => {
                let ring = ring_layout(value, types, endian)?;
                ring.check().ok()?;
                Children::ring(ring)
            }
            CollectionKind::LinkedList => Children::list(list_layout(value, types, endian)?),
            CollectionKind::BinaryHeap => vec::contents_children(&heap_layout(value, types, endian)?, types),
        }
    }
}

/// Render up to the element limit of `len` elements of type `ty`, asking `next` for each
/// element's address in logical order. Returns the text and whether it omits elements.
fn format_elements(
    len: u64,
    ty: TypeId,
    formatter: &mut ValueFormatter<'_>,
    mut next: impl FnMut(&mut ValueFormatter<'_>) -> Result<Address, String>,
) -> (String, bool)
{
    let mut children = Vec::new();
    let mut truncated = false;
    for _ in 0..len {
        if children.len() == formatter.options().max_elements || formatter.remaining_children() == 0 {
            children.push(ELLIPSIS.to_owned());
            truncated = true;
            break;
        }
        match next(formatter) {
            Ok(address) => children.push(formatter.format_at(ty, address)),
            Err(reason) => {
                children.push(formatter.unavailable(reason));
                truncated = true;
                break;
            }
        }
    }
    (format!("[{}]", children.join(", ")), truncated)
}

/// A `VecDeque` ring buffer: `len` elements starting at physical slot `head`, wrapping to
/// slot 0 at `capacity`.
pub(in crate::values) struct Ring
{
    address: Address,
    head: u64,
    pub(in crate::values) len: u64,
    capacity: u64,
    pub(in crate::values) element: TypeId,
    stride: u64,
}

pub(in crate::values) fn ring_layout(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<Ring>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    let TypeKind::Struct(layout) = &ty.kind else {
        return None;
    };
    let element = layout.template_param("T")?.ty?;
    let stride = types.get(element)?.size?;
    let head = value.member(layout.member("head")?, types)?;
    // Recent releases wrap the physical head index in a newtype.
    let head = usize_value(field(head, "__0", types).unwrap_or(head), types, endian)?;
    let len = usize_value(value.member(layout.member("len")?, types)?, types, endian)?;
    let (address, capacity) = vec::raw_buffer(value.member(layout.member("buf")?, types)?, stride, types, endian)?;
    Some(Ring {
        address,
        head,
        len,
        capacity,
        element,
        stride,
    })
}

impl Ring
{
    /// Why the ring cannot be read, if its header is inconsistent.
    pub(in crate::values) fn check(&self) -> Result<(), String>
    {
        let Self {
            address,
            head,
            len,
            capacity,
            ..
        } = *self;
        if len > capacity {
            return Err(format!("VecDeque length {len} exceeds capacity {capacity}"));
        }
        if len > 0 && head >= capacity {
            return Err(format!("VecDeque head {head} is outside capacity {capacity}"));
        }
        if len > 0 && address == Address::ZERO {
            return Err("null VecDeque buffer pointer".to_owned());
        }
        Ok(())
    }

    /// The address of logical element `index`, for a ring that passed [`Self::check`] and
    /// an `index` below its length.
    pub(in crate::values) fn element_address(&self, index: u64) -> Result<Address, String>
    {
        // head < capacity and index < len <= capacity: the slot wraps at most once.
        let tail_room = self.capacity - self.head;
        let slot = if index < tail_room {
            self.head + index
        } else {
            index - tail_room
        };
        slot.checked_mul(self.stride)
            .and_then(|offset| self.address.checked_add(offset))
            .ok_or_else(|| "VecDeque element address overflows".to_owned())
    }

    fn format(&self, formatter: &mut ValueFormatter<'_>) -> String
    {
        if let Err(reason) = self.check() {
            return formatter.unavailable(reason);
        }
        let tail_len = self.len.min(self.capacity.saturating_sub(self.head));
        let limit = formatter.options().max_elements;
        let mut children = Vec::new();
        for (start, len) in [(0, tail_len), (tail_len, self.len - tail_len)] {
            let count = len.min((limit - children.len()).min(formatter.remaining_children()) as u64);
            if count == 0 {
                continue;
            }
            let span = self.element_address(start).and_then(|address| {
                formatter
                    .read_sequence_prefix(address, count, self.stride)
                    .map(|bytes| (address, bytes))
                    .map_err(|reason| reason.to_string())
            });
            let (address, bytes) = match span {
                Ok(span) => span,
                Err(reason) => {
                    children.push(formatter.unavailable(reason));
                    return self.format_summary(&children);
                }
            };
            let view = ValueView {
                ty: self.element,
                bytes: &bytes,
                address: Some(address),
            };
            for index in 0..count {
                if formatter.remaining_children() == 0 {
                    break;
                }
                match view.slice(self.element, index * self.stride, self.stride) {
                    Some(child) => children.push(formatter.format(child)),
                    None => {
                        children.push(formatter.unavailable("incomplete element read".to_owned()));
                        return self.format_summary(&children);
                    }
                }
            }
        }
        if (children.len() as u64) < self.len {
            children.push(ELLIPSIS.to_owned());
        }
        self.format_summary(&children)
    }

    fn format_summary(&self, children: &[String]) -> String
    {
        format!("[{}] (len: {}, capacity: {})", children.join(", "), self.len, self.capacity)
    }
}

/// A `LinkedList`: `len` nodes linked through `next` from `head`.
pub(in crate::values) struct List
{
    head: Address,
    pub(in crate::values) len: u64,
    next_offset: u64,
    next_size: usize,
    pub(in crate::values) element: TypeId,
    element_offset: u64,
}

pub(in crate::values) fn list_layout(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<List>
{
    let ty = types.get(types.strip_aliases(value.ty))?;
    let TypeKind::Struct(layout) = &ty.kind else {
        return None;
    };
    let head = value.member(layout.member("head")?, types)?;
    let node_ty = link_target(head.ty, types)?;
    let head = Address::new(word(head.bytes, endian)?);
    let len = usize_value(value.member(layout.member("len")?, types)?, types, endian)?;
    let node = types.get(node_ty)?;
    let TypeKind::Struct(node) = &node.kind else {
        return None;
    };
    let next = node.member("next")?;
    let next_ty = next.ty?;
    if next.bit_size.is_some() || link_target(next_ty, types)? != node_ty {
        return None;
    }
    let element = node.member("element")?;
    if element.bit_size.is_some() {
        return None;
    }
    Some(List {
        head,
        len,
        next_offset: next.offset?,
        next_size: usize::try_from(types.get(types.strip_aliases(next_ty))?.size?).ok()?,
        element: element.ty?,
        element_offset: element.offset?,
    })
}

/// The node type of an `Option<NonNull<Node>>` link that the null pointer encodes as
/// `None`, so the link is one pointer word.
fn link_target(option: TypeId, types: &TypeTable) -> Option<TypeId>
{
    let option = types.get(types.strip_aliases(option))?;
    let TypeKind::Enum(layout) = &option.kind else {
        return None;
    };
    let [payload] = layout.variant("Some")?.members.as_slice() else {
        return None;
    };
    let payload = only_member(payload.ty?, "__0", types)?;
    let pointer = only_member(payload, "pointer", types)?;
    let pointer = types.get(types.strip_aliases(pointer))?;
    let TypeKind::Pointer(target) = &pointer.kind else {
        return None;
    };
    let size = pointer.size?;
    if option.size? != size || !(1..=8).contains(&size) {
        return None;
    }
    Some(types.strip_aliases(target.pointee?))
}

/// The type of `name`, when it is a struct member at offset zero.
fn only_member(container: TypeId, name: &str, types: &TypeTable) -> Option<TypeId>
{
    let container = types.get(types.strip_aliases(container))?;
    let TypeKind::Struct(layout) = &container.kind else {
        return None;
    };
    let member = layout.member(name)?;
    (member.offset == Some(0) && member.bit_size.is_none()).then_some(member.ty?)
}

struct ListWalk<'a>
{
    list: &'a List,
    node: Address,
    seen: HashSet<Address>,
}

impl ListWalk<'_>
{
    fn next(&mut self, formatter: &mut ValueFormatter<'_>) -> Result<Address, String>
    {
        if self.node == Address::ZERO {
            return Err("LinkedList has fewer nodes than its length".to_owned());
        }
        if !self.seen.insert(self.node) {
            return Err("repeated LinkedList node".to_owned());
        }
        let overflow = || "LinkedList node address overflows".to_owned();
        let element = self.node.checked_add(self.list.element_offset).ok_or_else(overflow)?;
        let link = self.node.checked_add(self.list.next_offset).ok_or_else(overflow)?;
        let bytes = formatter
            .read_memory(link, self.list.next_size)
            .map_err(|err| err.to_string())?;
        self.node = Address::new(word(&bytes, formatter.endian()).ok_or("invalid LinkedList link")?);
        Ok(element)
    }
}

impl List
{
    fn walk(&self) -> ListWalk<'_>
    {
        ListWalk {
            list: self,
            node: self.head,
            seen: HashSet::new(),
        }
    }

    /// The address of an element below the list's length.
    pub(in crate::values) fn element_address(
        &self,
        index: u64,
        formatter: &mut ValueFormatter<'_>,
    ) -> Result<Address, String>
    {
        if index >= MAX_LIST_NODES {
            return Err(format!("LinkedList traversal limit reached ({MAX_LIST_NODES} nodes)"));
        }
        let corrupt = |reason| format!("corrupt LinkedList layout: {reason}");
        let mut walk = self.walk();
        for _ in 0..index {
            walk.next(formatter).map_err(corrupt)?;
        }
        let address = walk.next(formatter).map_err(corrupt)?;
        if walk.seen.contains(&walk.node) {
            return Err(corrupt("repeated LinkedList node".to_owned()));
        }
        if (walk.node == Address::ZERO) != (index + 1 == self.len) {
            return Err(corrupt("LinkedList links disagree with its length".to_owned()));
        }
        Ok(address)
    }

    /// The addresses of elements `start..start + count`, fewer past the list's length.
    pub(in crate::values) fn element_addresses(
        &self,
        start: u64,
        count: u64,
        formatter: &mut ValueFormatter<'_>,
    ) -> Result<Vec<Address>, String>
    {
        let end = start.saturating_add(count).min(self.len);
        if end > MAX_LIST_NODES {
            return Err(format!("LinkedList traversal limit reached ({MAX_LIST_NODES} nodes)"));
        }
        let mut walk = self.walk();
        let mut addresses = Vec::new();
        for index in 0..end {
            let address = walk
                .next(formatter)
                .map_err(|reason| format!("corrupt LinkedList layout: {reason}"))?;
            if index >= start {
                addresses.push(address);
            }
        }
        Ok(addresses)
    }

    fn format(&self, formatter: &mut ValueFormatter<'_>) -> String
    {
        let len = self.len;
        let mut walk = self.walk();
        let (elements, truncated) = format_elements(len, self.element, formatter, |formatter| walk.next(formatter));
        if truncated {
            format!("{elements} (len: {len})")
        } else {
            elements
        }
    }
}

/// A BinaryHeap is backed by a Vec in storage order.
pub(in crate::values) fn heap_layout(value: ValueView<'_>, types: &TypeTable, endian: RunTimeEndian) -> Option<VecLayout>
{
    vec_layout(field(value, "data", types)?, types, endian)
}

fn format_heap(value: ValueView<'_>, formatter: &mut ValueFormatter<'_>) -> Option<String>
{
    let data = heap_layout(value, formatter.types(), formatter.endian())?;
    Some(vec::format_contents(&data, "heap", formatter))
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::values::pretty::tests::with_mock_memory;

    #[test]
    fn linked_list_lookup_rejects_cycles_and_short_chains()
    {
        let head = Address::new(0x1000);
        for (link, reason) in [
            (head.value(), "repeated LinkedList node"),
            (0, "LinkedList links disagree with its length"),
        ] {
            with_mock_memory(head, link.to_le_bytes(), |element, formatter| {
                let list = List {
                    head,
                    len: 2,
                    next_offset: 0,
                    next_size: 8,
                    element,
                    element_offset: 8,
                };
                let error = list.element_address(0, formatter).unwrap_err();
                assert_eq!(error, format!("corrupt LinkedList layout: {reason}"));
            });
        }
    }

    #[test]
    fn linked_list_lookup_rejects_an_index_beyond_the_walk_limit_before_reading()
    {
        let address = Address::new(0x1000);
        with_mock_memory(address, [0], |element, formatter| {
            let list = List {
                head: Address::ZERO,
                len: MAX_LIST_NODES + 1,
                next_offset: 0,
                next_size: 8,
                element,
                element_offset: 8,
            };
            let error = list.element_address(MAX_LIST_NODES, formatter).unwrap_err();
            assert!(error.contains("traversal limit"), "{error}");
        });
    }
}
