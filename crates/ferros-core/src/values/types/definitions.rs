//! Which definition a type name means when a program has several.
//!
//! rustc repeats a type in every unit that uses it, so most names have several entries that
//! describe one type. Two types can also share a name: ones declared in different blocks of
//! a function, or in two versions of a crate. [`TypeTable::type_named`] takes the first
//! entry; a caller that would show a value in the wrong type asks here instead, or takes the
//! type from the code that uses the value (`methods`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, PoisonError};

use gimli::{Reader as _, UnitOffset, constants};

use super::dwarf::{die_ref, type_ref, udata};
use super::model::{DieOffset, TypeId};
use super::{IndexedUnit, Node, TypeTable};

/// The most entries read to compare one definition with the first.
const MAX_PER_DEFINITION: usize = 1 << 19;
/// The most entries read to compare all definitions of one name.
const MAX_PER_NAME: usize = 1 << 21;

/// What the comparisons of one table found. Kept, because the types of a program share most
/// of what they are made of.
#[derive(Default)]
pub(super) struct Definitions
{
    /// By name, size and alignment: what `sole_type_named` found.
    sole_types: HashMap<(String, u64, u64), Option<TypeId>>,
    /// By name, owner, size and alignment: what `type_of_crate` found.
    pub(super) crate_types: HashMap<(String, String, u64, u64), Option<TypeId>>,
    /// An entry proven to describe the same type as this one: a forest whose roots stand for
    /// all entries of a type.
    same_as: HashMap<usize, usize>,
}

/// The entry that stands for all those joined with `entry` in the forest `same_as`. Shortens
/// the chain it follows, so that a long one is not walked again.
fn root(same_as: &mut HashMap<usize, usize>, mut entry: usize) -> usize
{
    while let Some(&next) = same_as.get(&entry) {
        let Some(&after) = same_as.get(&next) else {
            return next;
        };
        same_as.insert(entry, after);
        entry = after;
    }
    entry
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict
{
    Same,
    Different,
    /// Not known: more entries than the budget allows, or debug info that cannot be read.
    Unknown,
}

/// One type entry: its own content, encoded so that equal content is equal bytes, and the
/// entries it refers to, in order.
struct Shape
{
    content: Vec<u8>,
    references: Vec<usize>,
    /// Whether the entry leaves out what the type is made of: a declaration, or an
    /// enumeration without its variants, as a unit of an optimized program can hold.
    incomplete: bool,
    /// Its size, which an incomplete entry can still give.
    size: Option<u64>,
    /// The entry of an enumeration's underlying type.
    underlying: Option<usize>,
}

/// The entries read so far, and how many more may be.
struct Reading
{
    shapes: HashMap<usize, Arc<Shape>>,
    /// The complete entry that stands for the incomplete ones of a name and size.
    complete: HashMap<(String, Option<u64>), usize>,
    budget: usize,
}

impl TypeTable
{
    /// The type of `size` and `align` named `name`, when the program has only one such type.
    /// `None` too when its definitions are too large to compare.
    pub(in crate::values) fn sole_type_named(&self, name: &str, size: u64, align: u64) -> Option<TypeId>
    {
        let mut entries = match self.by_name.get(name) {
            Some(entries) => entries.clone(),
            None => self.arrays_named(name).map(|(offset, _)| offset).collect(),
        };
        let mut definitions = self.definitions.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (name.to_owned(), size, align);
        if let Some(&found) = definitions.sole_types.get(&key) {
            return found;
        }
        entries.retain(|&offset| self.may_have_layout(offset, size, align));
        // A complete entry shows more of the value than one without its variants.
        entries.sort_by_key(|&offset| self.lacks_variants(offset));
        let found = match self.compare_all(&entries, &mut definitions) {
            Verdict::Same => entries.first().copied(),
            Verdict::Different => {
                tracing::debug!(name, size, align, "several types have this name");
                None
            }
            Verdict::Unknown => {
                tracing::debug!(name, size, align, "cannot tell whether several types have this name");
                None
            }
        };
        let found = found.and_then(|offset| self.type_at(DieOffset(offset as u64)));
        definitions.sole_types.insert(key, found);
        found
    }

    /// Whether `a` and `b` are one type, repeated in the debug info.
    pub(crate) fn same_type(&self, a: TypeId, b: TypeId) -> bool
    {
        let offset = |id| usize::try_from(self.get(id)?.die.0).ok();
        let (Some(a), Some(b)) = (offset(a), offset(b)) else {
            return false;
        };
        let mut definitions = self.definitions.lock().unwrap_or_else(PoisonError::into_inner);
        self.compare_all(&[a, b], &mut definitions) == Verdict::Same
    }

    /// Whether `entries` are known to describe one type.
    pub(super) fn are_one_type(&self, entries: &HashSet<usize>, definitions: &mut Definitions) -> bool
    {
        let mut entries: Vec<usize> = entries.iter().copied().collect();
        entries.sort_unstable();
        self.compare_all(&entries, definitions) == Verdict::Same
    }

    /// Whether every one of `entries` describes the same type.
    fn compare_all(&self, entries: &[usize], definitions: &mut Definitions) -> Verdict
    {
        let Some((&first, others)) = entries.split_first() else {
            return Verdict::Same;
        };
        let mut reading = Reading {
            shapes: HashMap::new(),
            complete: HashMap::new(),
            budget: 0,
        };
        let mut left = MAX_PER_NAME;
        for &other in others {
            let budget = left.min(MAX_PER_DEFINITION);
            reading.budget = budget;
            let verdict = self.compare(first, other, &mut reading, definitions);
            left -= budget - reading.budget;
            if verdict != Verdict::Same {
                return verdict;
            }
        }
        Verdict::Same
    }

    /// Whether the entries at `a` and `b`, and every entry they refer to, say the same.
    fn compare(&self, a: usize, b: usize, reading: &mut Reading, definitions: &mut Definitions) -> Verdict
    {
        // Two entries are the same unless a difference is reachable from them. So a pair is
        // joined before what it refers to is compared, which also ends cycles, and the joins
        // are kept only when the walk finds no difference.
        let mut joined = HashMap::new();
        let mut pending = vec![(a, b)];
        while let Some((a, b)) = pending.pop() {
            let [a, b] = [a, b].map(|entry| root(&mut joined, root(&mut definitions.same_as, entry)));
            if a == b {
                continue;
            }
            if self.names.get(&a) != self.names.get(&b) {
                return Verdict::Different;
            }
            let (Some(a_shape), Some(b_shape)) = (self.shape(a, reading), self.shape(b, reading)) else {
                return Verdict::Unknown;
            };
            if a_shape.incomplete != b_shape.incomplete {
                // Another unit's entry stands for the incomplete one, if all of them agree.
                let (complete, incomplete) = if a_shape.incomplete { (b, a) } else { (a, b) };
                if let (Some(a), Some(b)) = (a_shape.size, b_shape.size)
                    && a != b
                {
                    return Verdict::Different;
                }
                pending.extend(a_shape.underlying.zip(b_shape.underlying));
                match self.complete_entry(incomplete, reading, &mut pending) {
                    Some(other) => pending.push((complete, other)),
                    None => return Verdict::Unknown,
                }
                continue;
            }
            // Equal content refers to equally many entries.
            if a_shape.content != b_shape.content {
                return Verdict::Different;
            }
            // Only the entries that stand for others are read again.
            reading.shapes.remove(&b);
            joined.insert(b, a);
            pending.extend(a_shape.references.iter().copied().zip(b_shape.references.iter().copied()));
        }
        // Every entry joined was a root, so the forest stays one.
        definitions.same_as.extend(joined);
        Verdict::Same
    }

    /// A complete entry named as the incomplete one at `offset` is, and of its size if it gives
    /// one. The others join `pending`, because the incomplete entry could mean any of them.
    fn complete_entry(&self, offset: usize, reading: &mut Reading, pending: &mut Vec<(usize, usize)>) -> Option<usize>
    {
        let size = self.shape(offset, reading)?.size;
        let key = (self.names.get(&offset)?.clone(), size);
        if let Some(&known) = reading.complete.get(&key) {
            return Some(known);
        }
        let mut first = None;
        for &other in self.by_name.get(&key.0)? {
            let shape = self.shape(other, reading)?;
            if shape.incomplete || size.is_some_and(|size| shape.size.is_some_and(|other| other != size)) {
                continue;
            }
            match first {
                None => first = Some(other),
                Some(first) => pending.push((first, other)),
            }
        }
        reading.complete.insert(key, first?);
        first
    }

    /// Whether `ty` lists what it is made of.
    pub(in crate::values) fn is_complete(&self, ty: TypeId) -> bool
    {
        self.get(ty)
            .is_some_and(|ty| !ty.declaration && usize::try_from(ty.die.0).is_ok_and(|offset| !self.lacks_variants(offset)))
    }

    /// The entries that define a type of `size` and `align` named `name`, with its variants.
    pub(super) fn complete_definitions(&self, name: &str, size: u64, align: u64) -> HashSet<usize>
    {
        let entries = self.by_name.get(name).into_iter().flatten().copied();
        entries
            .filter(|&offset| self.may_have_layout(offset, size, align) && !self.lacks_variants(offset))
            .collect()
    }

    /// Whether the entry at `offset` is an enumeration that lists no variants.
    fn lacks_variants(&self, offset: usize) -> bool
    {
        let lacks = || {
            let unit = self.unit_at(offset)?;
            let mut tree = unit.unit.entries_tree(Some(UnitOffset(offset - unit.start))).ok()?;
            let node = tree.root().ok()?;
            if node.entry().tag() != constants::DW_TAG_enumeration_type {
                return Some(false);
            }
            let mut children = node.children();
            while let Some(child) = children.next().ok()? {
                if child.entry().tag() == constants::DW_TAG_enumerator {
                    return Some(false);
                }
            }
            Some(true)
        };
        lacks().unwrap_or(false)
    }

    /// The entry at `offset`. `None` when it cannot be read within the budget.
    fn shape(&self, offset: usize, reading: &mut Reading) -> Option<Arc<Shape>>
    {
        if let Some(shape) = reading.shapes.get(&offset) {
            return Some(Arc::clone(shape));
        }
        let unit = self.unit_at(offset)?;
        let mut tree = unit.unit.entries_tree(Some(UnitOffset(offset - unit.start))).ok()?;
        let root = tree.root().ok()?;
        let entry = root.entry();
        let is_enumeration = entry.tag() == constants::DW_TAG_enumeration_type;
        let mut shape = Shape {
            content: Vec::new(),
            references: Vec::new(),
            incomplete: entry.attr_value(constants::DW_AT_declaration).ok()?.is_some() || self.lacks_variants(offset),
            size: udata(entry, constants::DW_AT_byte_size).ok()?,
            underlying: is_enumeration.then(|| type_ref(entry, unit.start).ok()?).flatten(),
        };
        self.read_shape(unit, tree.root().ok()?, &mut shape, &mut reading.budget)?;
        let shape = Arc::new(shape);
        reading.shapes.insert(offset, Arc::clone(&shape));
        Some(shape)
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

    /// Add the content of `node` and of the entries that make it up, and what they refer to.
    /// `None` when it cannot be read within `budget`.
    fn read_shape(&self, unit: &IndexedUnit, node: Node<'_, '_, '_>, shape: &mut Shape, budget: &mut usize) -> Option<()>
    {
        /// Add a value of the kind `kind`: its length keeps values apart.
        fn push(content: &mut Vec<u8>, kind: u8, bytes: &[u8])
        {
            content.push(kind);
            content.extend(bytes.len().to_le_bytes());
            content.extend(bytes);
        }
        *budget = budget.checked_sub(1)?;
        let content = &mut shape.content;
        content.extend(node.entry().tag().0.to_le_bytes());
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
            content.extend(name.0.to_le_bytes());
            if let Some(target) = die_ref(Some(value.clone()), unit.start).ok()? {
                shape.references.push(target);
                push(content, b'r', &[]);
            } else if let Some(number) = value.udata_value() {
                push(content, b'n', &number.to_le_bytes());
            } else if let gimli::AttributeValue::Flag(flag) = value {
                push(content, b'f', &[u8::from(flag)]);
            } else if let gimli::AttributeValue::Block(block) | gimli::AttributeValue::Exprloc(gimli::Expression(block)) =
                value
            {
                push(content, b'b', &block.to_slice().ok()?);
            } else if let Some(number) = value.sdata_value() {
                push(content, b'n', &number.to_le_bytes());
            } else if let Ok(text) = self.dwarf.attr_string(&unit.unit, value.clone()) {
                push(content, b's', &text.to_slice().ok()?);
            } else {
                // Encodings, address classes and other small enumerations.
                push(content, b'o', format!("{value:?}").as_bytes());
            }
        }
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
                self.read_shape(unit, child, shape, budget)?;
            }
        }
        // Ends the entry's children, so nesting is part of the content. No entry has tag 0.
        shape.content.extend([0, 0]);
        Some(())
    }
}

#[cfg(test)]
mod tests
{
    use gimli::write::{AttributeValue as W, UnitEntryId};

    use super::super::resolve::tests::{Builder, base, member, name};
    use super::*;

    fn structure(b: &mut Builder, text: &str, size: u8) -> UnitEntryId
    {
        let root = b.root();
        let attributes = [name(text), (constants::DW_AT_byte_size, W::Data1(size))];
        b.add(root, constants::DW_TAG_structure_type, &attributes)
    }

    fn pointer_to(b: &mut Builder, target: UnitEntryId) -> UnitEntryId
    {
        let root = b.root();
        let attributes = [name("&T"), (constants::DW_AT_type, W::UnitRef(target))];
        b.add(root, constants::DW_TAG_pointer_type, &attributes)
    }

    /// An enumeration of `variants`, whose only attributes are its name and size.
    fn enumeration(b: &mut Builder, text: &str, variants: &[&str]) -> UnitEntryId
    {
        let root = b.root();
        let attributes = [name(text), (constants::DW_AT_byte_size, W::Data1(1))];
        let id = b.add(root, constants::DW_TAG_enumeration_type, &attributes);
        for (value, variant) in (0..).zip(variants) {
            let attributes = [name(variant), (constants::DW_AT_const_value, W::Udata(value))];
            b.add(id, constants::DW_TAG_enumerator, &attributes);
        }
        id
    }

    #[test]
    fn a_name_means_one_type_only_when_its_definitions_agree()
    {
        let mut b = Builder::new();
        let root = b.root();
        let u32_ty = base(&mut b, "u32", 4, constants::DW_ATE_unsigned);
        let f32_ty = base(&mut b, "f32", 4, constants::DW_ATE_float);
        // `name { field: ty }`, with a method only some units list.
        let mut holder = |text: &str, size: u8, field: &str, ty, method: bool| {
            let id = structure(&mut b, text, size);
            member(&mut b, id, Some(field), ty, 0);
            if method {
                b.add(id, constants::DW_TAG_subprogram, &[name("new")]);
            }
            let pointer = b.add(
                root,
                constants::DW_TAG_pointer_type,
                &[name("&T"), (constants::DW_AT_type, W::UnitRef(id))],
            );
            (id, pointer)
        };
        holder("Repeated", 4, "x", u32_ty, false);
        holder("Repeated", 4, "x", u32_ty, true);
        holder("Member", 4, "x", u32_ty, false);
        holder("Member", 4, "y", u32_ty, false);
        holder("Sized", 4, "x", u32_ty, false);
        holder("Sized", 8, "x", u32_ty, false);
        // Alike themselves, but what they point to differs.
        let (_, int) = holder("Inner", 4, "x", u32_ty, false);
        let (_, float) = holder("Inner", 4, "x", f32_ty, false);
        holder("Outer", 8, "inner", int, false);
        holder("Outer", 8, "inner", float, false);
        let declared = [name("Declared"), (constants::DW_AT_declaration, W::Flag(true))];
        b.add(root, constants::DW_TAG_structure_type, &declared);
        let table = b.table();

        let sole = |name, size| table.sole_type_named(name, size, 4);
        assert_eq!(sole("Repeated", 4), table.type_named("Repeated"));
        assert!(sole("Repeated", 4).is_some());
        assert_eq!(sole("Member", 4), None);
        assert_eq!(sole("Sized", 4), table.type_named("Sized"), "one has this size");
        assert_ne!(sole("Sized", 8), sole("Sized", 4));
        assert!(sole("Sized", 8).is_some());
        assert_eq!(sole("Outer", 8), None);
        assert_eq!(sole("Declared", 4), None);
        assert_eq!(sole("Absent", 4), None);
    }

    #[test]
    fn a_large_type_in_many_units_is_still_one_type()
    {
        const COPIES: usize = 40;
        const MEMBERS: usize = 2000;
        let mut b = Builder::new();
        let u32_ty = base(&mut b, "u32", 4, constants::DW_ATE_unsigned);
        for _ in 0..COPIES {
            let id = structure(&mut b, "Large", 4);
            for _ in 0..MEMBERS {
                member(&mut b, id, Some("x"), u32_ty, 0);
            }
        }
        let table = b.table();
        assert!(table.sole_type_named("Large", 4, 4).is_some());
    }

    #[test]
    fn a_comparison_that_runs_out_of_budget_is_not_an_answer()
    {
        let mut b = Builder::new();
        let u32_ty = base(&mut b, "u32", 4, constants::DW_ATE_unsigned);
        for _ in 0..2 {
            let id = structure(&mut b, "Pair", 8);
            member(&mut b, id, Some("a"), u32_ty, 0);
            member(&mut b, id, Some("b"), u32_ty, 4);
        }
        let table = b.table();
        let entries = table.by_name["Pair"].clone();
        let compare = |budget| {
            let mut reading = Reading {
                shapes: HashMap::new(),
                complete: HashMap::new(),
                budget,
            };
            let mut definitions = Definitions::default();
            let verdict = table.compare(entries[0], entries[1], &mut reading, &mut definitions);
            (verdict, definitions.same_as.len())
        };
        // A struct and its two members, twice.
        assert!(compare(6) == (Verdict::Same, 1));
        assert!(compare(5) == (Verdict::Unknown, 0), "nothing is remembered as proven");
    }

    #[test]
    fn an_incomplete_copy_is_the_type_its_complete_copies_agree_on()
    {
        let mut b = Builder::new();
        let root = b.root();
        enumeration(&mut b, "Kind", &[]);
        enumeration(&mut b, "Kind", &["Red", "Blue"]);
        enumeration(&mut b, "Kind", &["Red", "Blue"]);
        enumeration(&mut b, "Two", &["A"]);
        enumeration(&mut b, "Two", &[]);
        enumeration(&mut b, "Two", &["B"]);
        enumeration(&mut b, "Empty", &[]);
        enumeration(&mut b, "Empty", &[]);
        // One holder's copies refer to a type that some units describe and one only declares.
        let u32_ty = base(&mut b, "u32", 4, constants::DW_ATE_unsigned);
        for (holder, declared, fields) in [("One", "Part", ["x", "x"]), ("Either", "Parts", ["x", "y"])] {
            let attributes = [name(declared), (constants::DW_AT_declaration, W::Flag(true))];
            let mut parts = vec![b.add(root, constants::DW_TAG_structure_type, &attributes)];
            for field in fields {
                let part = structure(&mut b, declared, 4);
                member(&mut b, part, Some(field), u32_ty, 0);
                parts.push(part);
            }
            // The second complete part is in no holder, but could be what is declared.
            for part in &parts[..2] {
                let pointer = pointer_to(&mut b, *part);
                let id = structure(&mut b, holder, 8);
                member(&mut b, id, Some("part"), pointer, 0);
            }
        }
        let table = b.table();

        let kind = table.sole_type_named("Kind", 1, 1).expect("one enumeration");
        let kind = table.get(kind).expect("resolved");
        let super::super::TypeKind::Enumeration(kind) = &kind.kind else {
            panic!("Kind is an enumeration");
        };
        assert_eq!(kind.enumerators.len(), 2, "the copy with variants is shown");
        assert_eq!(table.sole_type_named("Two", 1, 1), None);
        assert!(table.sole_type_named("Empty", 1, 1).is_some());
        assert!(table.sole_type_named("One", 8, 8).is_some());
        assert_eq!(table.sole_type_named("Either", 8, 8), None);
    }

    #[test]
    fn an_incomplete_copy_is_not_a_type_of_another_size()
    {
        let mut b = Builder::new();
        let root = b.root();
        // A one-byte `Kind` that lists no variants, and a complete one of four bytes.
        let small = enumeration(&mut b, "Kind", &[]);
        let attributes = [name("Kind"), (constants::DW_AT_byte_size, W::Data1(4))];
        let large = b.add(root, constants::DW_TAG_enumeration_type, &attributes);
        let attributes = [name("X"), (constants::DW_AT_const_value, W::Udata(0))];
        b.add(large, constants::DW_TAG_enumerator, &attributes);
        // Copies that differ in the type underneath only.
        let [byte, signed] = [("u8", constants::DW_ATE_unsigned), ("i8", constants::DW_ATE_signed)]
            .map(|(text, encoding)| base(&mut b, text, 1, encoding));
        let bare = enumeration(&mut b, "Under", &[]);
        let full = enumeration(&mut b, "Under", &["X"]);
        for (id, underlying) in [(bare, byte), (full, signed)] {
            b.set(id, constants::DW_AT_type, W::UnitRef(underlying));
        }
        for (holder, kinds) in [("Sizes", [small, large]), ("Types", [bare, full])] {
            for kind in kinds {
                let pointer = pointer_to(&mut b, kind);
                let id = structure(&mut b, holder, 8);
                member(&mut b, id, Some("kind"), pointer, 0);
            }
        }
        let table = b.table();
        assert_eq!(table.sole_type_named("Sizes", 8, 8), None);
        assert_eq!(table.sole_type_named("Types", 8, 8), None);
    }

    #[test]
    fn following_a_chain_shortens_it()
    {
        const LENGTH: usize = 1000;
        let mut same_as: HashMap<usize, usize> = (0..LENGTH).map(|entry| (entry, entry + 1)).collect();
        let steps = |same_as: &HashMap<usize, usize>| {
            std::iter::successors(Some(0), |entry| same_as.get(entry).copied()).count() - 1
        };
        assert_eq!(steps(&same_as), LENGTH);
        // Each search at least halves what the next one has to follow.
        for _ in 0..LENGTH.ilog2() + 1 {
            assert_eq!(root(&mut same_as, 0), LENGTH);
        }
        assert_eq!(steps(&same_as), 1);
    }
}
