//! Types that can have no value, proven from their debug info.
//!
//! rustc writes no discriminant for an enum of which one variant alone can hold a value
//! (`Result<Infallible, E>`, the residual of `?`), but it still lists the other variants, and
//! nothing on a variant marks it as impossible. In an enum with a niche it does give an
//! impossible variant a tag, one that can be a value of the variant that uses the niche. So
//! picking a variant needs to know which ones have a field that can have no value.
//!
//! What is made of nothing else is an enum without variants, and the never type `!`
//! (`core::convert::Infallible` is the first of these before Rust 1.100, the second since).
//! A type that holds one by value has no value either: a struct or tuple with such a field, an
//! array of such elements, an enum of such variants. Anything the debug info leaves open (a
//! declaration, a union, a pointer, an entry that cannot be read) counts as a type with values.

use std::collections::HashMap;
use std::sync::PoisonError;

use super::TypeTable;
use super::model::{BaseEncoding, Member, Type, TypeId, TypeKind, Variant};

/// How many types deep the search looks. Only malformed debug info has a type that holds
/// itself by value; this also bounds the stack.
const MAX_DEPTH: usize = 64;

impl TypeTable
{
    /// Whether `variant` has a field whose type is proven to have no value, so that no value
    /// of the enum can be this variant.
    pub(in crate::values) fn is_impossible_variant(&self, variant: &Variant) -> bool
    {
        variant
            .members
            .iter()
            .filter_map(|member| member.ty)
            .any(|ty| self.is_uninhabited(ty))
    }

    /// Whether the debug info proves that the type `id` has no value. `false` when it has one,
    /// and when it cannot be told.
    pub(in crate::values) fn is_uninhabited(&self, id: TypeId) -> bool
    {
        let cache = || self.uninhabited.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&known) = cache().get(&id) {
            return known;
        }
        let found = self.search(id, 0, &mut HashMap::new());
        cache().insert(id, found);
        found
    }

    /// [`is_uninhabited`](Self::is_uninhabited), given what this search has `seen`. A type it is
    /// still inside of counts as one with values, which ends a cycle.
    fn search(&self, id: TypeId, depth: usize, seen: &mut HashMap<TypeId, bool>) -> bool
    {
        if let Some(&known) = seen.get(&id) {
            return known;
        }
        if depth >= MAX_DEPTH {
            return false;
        }
        let Some(ty) = self.get(id).filter(|ty| !ty.declaration) else {
            return false;
        };
        seen.insert(id, false);
        let mut any = |members: &[Member]| {
            members
                .iter()
                .filter_map(|member| member.ty)
                .any(|ty| self.search(ty, depth + 1, seen))
        };
        let found = match &ty.kind {
            TypeKind::Base(encoding) => is_never(&ty, *encoding),
            TypeKind::Struct(fields) | TypeKind::Tuple(fields) => any(&fields.members),
            // An entry that only leaves its variants out would still give a size.
            TypeKind::Enum(layout) if layout.variants.is_empty() => layout.discriminant.is_none() && ty.size == Some(0),
            TypeKind::Enum(layout) => layout.variants.iter().all(|variant| any(&variant.members)),
            TypeKind::Array(array) => {
                let has_elements =
                    !array.lengths.is_empty() && array.lengths.iter().all(|length| length.is_some_and(|length| length > 0));
                has_elements && array.element.is_some_and(|element| self.search(element, depth + 1, seen))
            }
            TypeKind::Typedef(target) | TypeKind::Qualified { target, .. } => {
                target.is_some_and(|target| self.search(target, depth + 1, seen))
            }
            _ => false,
        };
        seen.insert(id, found);
        found
    }
}

/// Whether `ty`, a base type, is `!`. rustc describes it as it does `()`, an unsigned integer
/// of no size, so the name is what tells them apart; no other type can be called `!`.
fn is_never(ty: &Type, encoding: BaseEncoding) -> bool
{
    encoding == BaseEncoding::Unsigned && ty.size == Some(0) && ty.name.as_deref() == Some("!")
}

#[cfg(test)]
mod tests
{
    use gimli::constants::*;
    use gimli::write::{AttributeValue as W, UnitEntryId};

    use super::super::resolve::tests::{Builder, base, member, name};
    use super::*;

    fn structure(b: &mut Builder, text: &str, size: u8, fields: &[UnitEntryId]) -> UnitEntryId
    {
        let root = b.root();
        let id = b.add(root, DW_TAG_structure_type, &[name(text), (DW_AT_byte_size, W::Data1(size))]);
        for (index, &field) in fields.iter().enumerate() {
            member(b, id, Some(&format!("__{index}")), field, 0);
        }
        id
    }

    /// An enum whose variants each have one field, without a discriminant.
    fn enumeration(b: &mut Builder, text: &str, size: u8, variants: &[UnitEntryId]) -> UnitEntryId
    {
        let id = structure(b, text, size, &[]);
        let part = b.add(id, DW_TAG_variant_part, &[]);
        for (index, &field) in variants.iter().enumerate() {
            let variant = b.add(part, DW_TAG_variant, &[]);
            member(b, variant, Some(&format!("V{index}")), field, 0);
        }
        id
    }

    fn array(b: &mut Builder, text: &str, element: UnitEntryId, lengths: &[Option<u8>]) -> UnitEntryId
    {
        let root = b.root();
        let id = b.add(root, DW_TAG_array_type, &[name(text), (DW_AT_type, W::UnitRef(element))]);
        for length in lengths {
            let count = length.map(|length| (DW_AT_count, W::Data1(length)));
            b.add(id, DW_TAG_subrange_type, count.as_slice());
        }
        id
    }

    fn wrapper(b: &mut Builder, text: &str, tag: gimli::DwTag, target: UnitEntryId) -> UnitEntryId
    {
        let root = b.root();
        b.add(root, tag, &[name(text), (DW_AT_type, W::UnitRef(target))])
    }

    #[test]
    fn a_type_that_holds_an_empty_enum_or_never_by_value_has_no_value()
    {
        let mut b = Builder::new();
        let int = base(&mut b, "u32", 4, DW_ATE_unsigned);
        let never = base(&mut b, "!", 0, DW_ATE_unsigned);
        let void = enumeration(&mut b, "Void", 0, &[]);
        let private = structure(&mut b, "Private", 0, &[void]);
        structure(&mut b, "Nested", 4, &[int, private]);
        structure(&mut b, "(u32, !)", 4, &[int, never]);
        enumeration(&mut b, "AllGone", 0, &[never, private]);
        let pair = structure(&mut b, "Pair", 4, &[int, void]);
        enumeration(&mut b, "AllPairs", 4, &[pair, pair]);
        array(&mut b, "Two", void, &[Some(2)]);
        wrapper(&mut b, "Alias", DW_TAG_typedef, void);
        wrapper(&mut b, "Const", DW_TAG_const_type, never);
        let table = b.table();

        for text in [
            "!", "Void", "Private", "Nested", "(u32, !)", "AllGone", "AllPairs", "Two", "Alias", "Const",
        ] {
            let id = table.type_named(text).expect(text);
            assert!(table.is_uninhabited(id), "{text}");
            assert!(table.is_uninhabited(id), "{text}, from the cache");
        }
    }

    #[test]
    fn a_type_that_has_a_value_or_may_have_one_is_never_ruled_out()
    {
        let mut b = Builder::new();
        let root = b.root();
        let int = base(&mut b, "u32", 4, DW_ATE_unsigned);
        base(&mut b, "()", 0, DW_ATE_unsigned);
        // Names alone prove nothing.
        structure(&mut b, "Infallible", 0, &[]);
        base(&mut b, "Never", 0, DW_ATE_unsigned);
        let void = enumeration(&mut b, "Void", 0, &[]);
        let unit = structure(&mut b, "Unit", 0, &[]);
        enumeration(&mut b, "Single", 0, &[unit]);
        enumeration(&mut b, "Either", 4, &[void, int]);
        // Has a size, so its variants were left out.
        enumeration(&mut b, "Incomplete", 4, &[]);
        array(&mut b, "None", void, &[Some(0)]);
        array(&mut b, "NoneOfTwo", void, &[Some(2), Some(0)]);
        array(&mut b, "Unknown", void, &[None]);
        array(&mut b, "Boundless", void, &[]);
        wrapper(&mut b, "Pointer", DW_TAG_pointer_type, void);
        let union = b.add(root, DW_TAG_union_type, &[name("Union"), (DW_AT_byte_size, W::Data1(0))]);
        member(&mut b, union, Some("value"), void, 0);
        let declared = b.add(
            root,
            DW_TAG_structure_type,
            &[name("Declared"), (DW_AT_declaration, W::Flag(true))],
        );
        member(&mut b, declared, Some("void"), void, 0);
        let table = b.table();

        for text in [
            "u32",
            "()",
            "Infallible",
            "Never",
            "Unit",
            "Single",
            "Either",
            "Incomplete",
            "None",
            "NoneOfTwo",
            "Unknown",
            "Boundless",
            "Pointer",
            "Union",
            "Declared",
        ] {
            assert!(!table.is_uninhabited(table.type_named(text).expect(text)), "{text}");
        }
    }

    #[test]
    fn recursive_types_end_the_search()
    {
        let mut b = Builder::new();
        // `struct Node { next: *const Node }`, and what no compiler writes: types that hold
        // themselves by value.
        let node = structure(&mut b, "Node", 8, &[]);
        let next = wrapper(&mut b, "Next", DW_TAG_pointer_type, node);
        member(&mut b, node, Some("next"), next, 0);
        let own = structure(&mut b, "Own", 0, &[]);
        member(&mut b, own, Some("own"), own, 0);
        let left = structure(&mut b, "Left", 0, &[]);
        let right = structure(&mut b, "Right", 0, &[left]);
        member(&mut b, left, Some("right"), right, 0);
        let alias = wrapper(&mut b, "Alias", DW_TAG_typedef, own);
        b.set(alias, DW_AT_type, W::UnitRef(alias));
        // Each type holds the last one twice: 2^40 paths, 41 types.
        let mut wide = structure(&mut b, "Wide", 0, &[]);
        for index in 0..40 {
            wide = structure(&mut b, &format!("Wide{index}"), 0, &[wide, wide]);
        }
        // Deeper than the search goes, through each kind of type it follows.
        let void = enumeration(&mut b, "Void", 0, &[]);
        let (mut fields, mut elements, mut aliases) = (void, void, void);
        for index in 0..=MAX_DEPTH {
            fields = structure(&mut b, &format!("Fields{index}"), 0, &[fields]);
            elements = array(&mut b, &format!("Elements{index}"), elements, &[Some(1)]);
            aliases = wrapper(&mut b, &format!("Aliases{index}"), DW_TAG_typedef, aliases);
        }
        let table = b.table();

        for text in ["Node", "Own", "Left", "Right", "Alias", "Wide39"] {
            assert!(!table.is_uninhabited(table.type_named(text).expect(text)), "{text}");
        }
        for text in ["Fields", "Elements", "Aliases"] {
            let proven = |index| table.is_uninhabited(table.type_named(&format!("{text}{index}")).expect(text));
            assert!(!proven(MAX_DEPTH), "{text}");
            assert!(proven(MAX_DEPTH - 2), "{text}");
        }
    }
}
