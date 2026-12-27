//! Which definition a type name means when a program has several.
//!
//! rustc repeats a type in every unit that uses it, so most names have several entries that
//! describe one type. Two types can also share a name: ones declared in different blocks of
//! a function, or in two versions of a crate. [`TypeTable::type_named`] takes the first
//! entry; a caller that would show a value in the wrong type asks here instead.

use std::collections::HashSet;

use gimli::{Reader as _, UnitOffset, constants};

use super::dwarf::{die_ref, type_ref};
use super::model::{DieOffset, TypeId};
use super::{Entry, IndexedUnit, Node, TypeTable};

/// The most entries read to compare the definitions of one name.
const MAX_COMPARED: usize = 1 << 17;

/// What an entry says about a type, apart from the entries it refers to.
#[derive(PartialEq, Eq)]
struct Shape
{
    tag: gimli::DwTag,
    /// Attribute and value, in DWARF order.
    values: Vec<(gimli::DwAt, Value)>,
}

#[derive(PartialEq, Eq)]
enum Value
{
    Number(u64),
    Bytes(Vec<u8>),
    Flag(bool),
    Other(String),
    /// A reference, compared as an entry.
    Entry,
}

impl TypeTable
{
    /// The type of `size` and `align` named `name`, when the program has only one such type.
    /// `None` too when its definitions are too large to compare.
    pub(in crate::values) fn sole_type_named(&self, name: &str, size: u64, align: u64) -> Option<TypeId>
    {
        let key = (name.to_owned(), size, align);
        let known = self.sole_types.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(&found) = known.get(&key) {
            return found;
        }
        drop(known);
        let found = self.find_sole_type(name, size, align);
        self.sole_types
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, found);
        found
    }

    fn find_sole_type(&self, name: &str, size: u64, align: u64) -> Option<TypeId>
    {
        let mut entries = match self.by_name.get(name) {
            Some(entries) => entries.clone(),
            None => self.arrays_named(name).map(|(offset, _)| offset).collect(),
        }
        .into_iter()
        .filter(|&offset| self.may_have_layout(offset, size, align));
        let first = entries.next()?;
        let mut budget = MAX_COMPARED;
        if !entries.all(|other| self.same_entries(first, other, &mut budget)) {
            return None;
        }
        self.type_at(DieOffset(first as u64))
    }

    /// Whether `a` and `b` are one type, repeated in the debug info.
    pub(in crate::values) fn same_type(&self, a: TypeId, b: TypeId) -> bool
    {
        let offset = |id| usize::try_from(self.get(id)?.die.0).ok();
        a == b
            || offset(a)
                .zip(offset(b))
                .is_some_and(|(a, b)| self.same_entries(a, b, &mut { MAX_COMPARED }))
    }

    /// The type argument `Self` of the generic function at `function`, as its own debug info
    /// refers to it, or that of the function it is a copy of.
    pub(in crate::values) fn self_argument(&self, function: DieOffset) -> Option<TypeId>
    {
        let mut offset = usize::try_from(function.0).ok()?;
        // A short bound guards against reference cycles in malformed DWARF.
        for _ in 0..8 {
            let unit = self.unit_at(offset)?;
            let mut tree = unit.unit.entries_tree(Some(UnitOffset(offset - unit.start))).ok()?;
            let node = tree.root().ok()?;
            let next = [constants::DW_AT_specification, constants::DW_AT_abstract_origin]
                .into_iter()
                .find_map(|name| die_ref(node.entry().attr_value(name).ok()?, unit.start).ok()?);
            let mut children = node.children();
            while let Ok(Some(child)) = children.next() {
                let entry = child.entry();
                if entry.tag() == constants::DW_TAG_template_type_parameter
                    && self.entry_name(unit, entry).as_deref() == Some(b"Self")
                {
                    return self.type_at(DieOffset(type_ref(entry, unit.start).ok()?? as u64));
                }
            }
            offset = next?;
        }
        None
    }

    fn entry_name(&self, unit: &IndexedUnit, entry: &Entry<'_, '_>) -> Option<Vec<u8>>
    {
        let name = entry.attr_value(constants::DW_AT_name).ok()??;
        let name = self.dwarf.attr_string(&unit.unit, name).ok()?;
        Some(name.to_slice().ok()?.into_owned())
    }

    /// Whether the entry at `offset` defines a type that can have this size and alignment.
    fn may_have_layout(&self, offset: usize, size: u64, align: u64) -> bool
    {
        let layout = || {
            let unit = self.unit_at(offset)?;
            let entry = unit.unit.entry(UnitOffset(offset - unit.start)).ok()?;
            let number = |name| Some(entry.attr_value(name).ok()??.udata_value());
            Some(
                entry.attr_value(constants::DW_AT_declaration).ok()?.is_none()
                    && number(constants::DW_AT_byte_size).is_none_or(|found| found == Some(size))
                    && number(constants::DW_AT_alignment).is_none_or(|found| found == Some(align)),
            )
        };
        layout().unwrap_or(false)
    }

    /// Whether the entries at `a` and `b`, and every entry they refer to, say the same.
    /// Takes one from `budget` per pair compared; `false` once it is used up.
    fn same_entries(&self, a: usize, b: usize, budget: &mut usize) -> bool
    {
        let mut seen = HashSet::from([(a, b)]);
        let mut pending = vec![(a, b)];
        while let Some((a, b)) = pending.pop() {
            if a == b {
                continue;
            }
            if self.names.get(&a) != self.names.get(&b) {
                return false;
            }
            let mut read = |offset| {
                let (mut shapes, mut references) = (Vec::new(), Vec::new());
                let unit = self.unit_at(offset)?;
                let mut tree = unit.unit.entries_tree(Some(UnitOffset(offset - unit.start))).ok()?;
                self.read_shape(unit, tree.root().ok()?, &mut shapes, &mut references, budget)?;
                Some((shapes, references))
            };
            let (Some((a, a_references)), Some((b, b_references))) = (read(a), read(b)) else {
                return false;
            };
            // Equal shapes refer to equally many entries.
            if a != b {
                return false;
            }
            pending.extend(a_references.into_iter().zip(b_references).filter(|&pair| seen.insert(pair)));
        }
        true
    }

    /// Add the shape of `node` and of the entries that make it up, and what they refer to.
    /// `None` when it cannot be read within `budget`.
    fn read_shape(
        &self,
        unit: &IndexedUnit,
        node: Node<'_, '_, '_>,
        shapes: &mut Vec<Shape>,
        references: &mut Vec<usize>,
        budget: &mut usize,
    ) -> Option<()>
    {
        *budget = budget.checked_sub(1)?;
        let mut values = Vec::new();
        let mut attributes = node.entry().attrs();
        while let Some(attribute) = attributes.next().ok()? {
            let (name, value) = (attribute.name(), attribute.value());
            // Where an entry is, and file numbers, differ between units.
            if matches!(
                name,
                constants::DW_AT_sibling | constants::DW_AT_decl_file | constants::DW_AT_discr
            ) {
                continue;
            }
            let value = if let Some(target) = die_ref(Some(value.clone()), unit.start).ok()? {
                references.push(target);
                Value::Entry
            } else if let Some(number) = value.udata_value() {
                Value::Number(number)
            } else if let gimli::AttributeValue::Flag(flag) = value {
                Value::Flag(flag)
            } else if let gimli::AttributeValue::Block(block) | gimli::AttributeValue::Exprloc(gimli::Expression(block)) =
                value
            {
                Value::Bytes(block.to_slice().ok()?.into_owned())
            } else if let Some(number) = value.sdata_value() {
                Value::Number(number.cast_unsigned())
            } else if let Ok(text) = self.dwarf.attr_string(&unit.unit, value.clone()) {
                Value::Bytes(text.to_slice().ok()?.into_owned())
            } else {
                // Encodings, address classes and other small enumerations.
                Value::Other(format!("{value:?}"))
            };
            values.push((name, value));
        }
        shapes.push(Shape {
            tag: node.entry().tag(),
            values,
        });
        let mut children = node.children();
        while let Some(child) = children.next().ok()? {
            // A unit lists only the methods and nested types it uses itself.
            if matches!(
                child.entry().tag(),
                constants::DW_TAG_member
                    | constants::DW_TAG_inheritance
                    | constants::DW_TAG_variant_part
                    | constants::DW_TAG_variant
                    | constants::DW_TAG_enumerator
                    | constants::DW_TAG_subrange_type
                    | constants::DW_TAG_formal_parameter
                    | constants::DW_TAG_template_type_parameter
                    | constants::DW_TAG_template_value_parameter
            ) {
                self.read_shape(unit, child, shapes, references, budget)?;
            }
        }
        // Ends the entry's children, so nesting is part of the shape.
        shapes.push(Shape {
            tag: constants::DW_TAG_null,
            values: Vec::new(),
        });
        Some(())
    }
}
