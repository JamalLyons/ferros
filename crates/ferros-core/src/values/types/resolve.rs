//! Lazy DWARF type resolution into [`TypeTable`].
//!
//! # Map of this file
//!
//! - `---- TypeTable ----`: `TypeTable::build`, the lookups (`get`, `type_at`, `type_of`,
//!   `type_named`, `strip_aliases`), then resolution: `resolve`, `read_entry`, `composite`,
//!   `variant_part`, `member`, `scalar_info`.
//! - `---- Tests ----`: a synthetic DWARF unit builder, then `mod tests`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use gimli::{DwTag, RunTimeEndian, UnitOffset, constants};

use super::dwarf::{
    base_encoding, decl_location, derive_name, derive_size, die_ref, discriminant_list, flag, index_unit, is_type_tag,
    member_location, own_name, pointer_kind, qualified, raw_bits, type_ref, udata, unit_release, unreadable,
    variant_template_params,
};
use super::model::{
    ArrayType, BaseEncoding, Composite, DieOffset, Discriminant, DiscriminantRange, Enumeration, Enumerator, FunctionType,
    Member, PointerType, Qualifier, RustEnum, TemplateParam, Type, TypeId, TypeKind, Variant,
};
use super::{ALIAS_DEPTH, Arena, Entry, IndexedUnit, Node, TypeTable};
use crate::symbols::OwnedDwarf;
use crate::symbols::lines::SkippedDebugInfo;
use crate::values::release::RustRelease;

// ---- TypeTable ----
impl TypeTable
{
    /// Index the type names of every compilation unit of `dwarf` that can be parsed.
    pub(crate) fn build(dwarf: OwnedDwarf, endian: RunTimeEndian) -> Self
    {
        let mut units = Vec::new();
        let mut names = HashMap::new();
        let mut by_name = HashMap::<String, Vec<(bool, usize)>>::new();
        let mut arrays = Vec::new();
        let mut vtables = HashMap::new();
        let mut skipped = Vec::new();
        let mut headers = dwarf.units();
        loop {
            let header = match headers.next() {
                Ok(Some(header)) => header,
                Ok(None) => break,
                Err(error) => {
                    skipped.push(SkippedDebugInfo::new(None, "unit header", error));
                    break;
                }
            };
            let Some(start) = header.offset().as_debug_info_offset().map(|offset| offset.0) else {
                continue;
            };
            let end = start + header.length_including_self();
            let unit = match crate::symbols::frames::safe_unit(&dwarf, header) {
                Ok(unit) => unit,
                Err(error) => {
                    skipped.push(SkippedDebugInfo::new(Some(start as u64), "unit", error));
                    continue;
                }
            };
            let release = unit_release(&dwarf, &unit);
            let unit = IndexedUnit {
                start,
                end,
                unit,
                release,
            };
            index_unit(
                &dwarf,
                &unit,
                &mut names,
                &mut by_name,
                &mut arrays,
                &mut vtables,
                &mut skipped,
            );
            units.push(unit);
        }
        units.sort_by_key(|unit| unit.start);
        let by_name = by_name
            .into_iter()
            .map(|(name, mut entries)| {
                entries.sort_unstable();
                (name, entries.into_iter().map(|(_, offset)| offset).collect())
            })
            .collect();
        Self {
            dwarf,
            endian,
            units,
            names,
            by_name,
            arrays,
            vtables,
            sole_types: Mutex::default(),
            skipped,
            arena: RwLock::new(Arena::default()),
        }
    }

    /// Debug info left out of the name index because it could not be parsed.
    #[must_use]
    pub fn skipped(&self) -> &[SkippedDebugInfo]
    {
        &self.skipped
    }

    /// How many types have been resolved so far.
    #[must_use]
    pub fn len(&self) -> usize
    {
        self.arena.read().unwrap_or_else(PoisonError::into_inner).types.len()
    }

    /// Whether no type has been resolved yet.
    #[cfg_attr(
        not(any(test, feature = "test-util")),
        allow(
            dead_code,
            reason = "reachable outside the crate only with `test-util` (through `BinaryImage::types`)"
        )
    )]
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        self.len() == 0
    }

    /// The type at `id`'s arena index. Pass an id obtained from this table.
    #[must_use]
    pub fn get(&self, id: TypeId) -> Option<Arc<Type>>
    {
        let arena = self.arena.read().unwrap_or_else(PoisonError::into_inner);
        arena.types.get(id.index()).cloned()
    }

    /// Up to `limit` `.debug_info` offsets indexed in this table (for fuzzing).
    #[cfg(any(test, fuzzing))]
    pub(in crate::values) fn indexed_offsets(&self, limit: usize) -> Vec<usize>
    {
        self.names.keys().copied().take(limit).collect()
    }

    /// The type described by the type entry at `die`, resolving it on first use. `None`
    /// when no unit holds `die` or the entry there is not a type.
    #[must_use]
    pub fn type_at(&self, die: DieOffset) -> Option<TypeId>
    {
        let offset = usize::try_from(die.0).ok()?;
        // A type already resolved needs no DWARF read.
        if let Some(&id) = self.arena.read().unwrap_or_else(PoisonError::into_inner).by_die.get(&offset) {
            return Some(id);
        }
        let unit = self.unit_at(offset)?;
        let entry = unit.unit.entry(UnitOffset(offset - unit.start)).ok()?;
        is_type_tag(entry.tag()).then(|| self.resolve(offset))
    }

    /// The type of the entry at `die` (its `DW_AT_type`): a variable's, a parameter's or a
    /// member's type. `None` when the entry cannot be read or has no type.
    #[must_use]
    pub fn type_of(&self, die: DieOffset) -> Option<TypeId>
    {
        let offset = usize::try_from(die.0).ok()?;
        let unit = self.unit_at(offset)?;
        let entry = unit.unit.entry(UnitOffset(offset - unit.start)).ok()?;
        let target = type_ref(&entry, unit.start).ok()??;
        self.type_at(DieOffset(target as u64))
    }

    /// Follow the vtable structure's DW_AT_containing_type to the concrete Rust type.
    pub(in crate::values) fn concrete_type_for_vtable(&self, address: u64) -> Option<TypeId>
    {
        let mut concrete = None;
        for &offset in self.vtables.get(&address)? {
            let unit = self.unit_at(offset)?;
            let entry = unit.unit.entry(UnitOffset(offset - unit.start)).ok()?;
            let target = die_ref(entry.attr_value(constants::DW_AT_containing_type).ok()?, unit.start).ok()??;
            let ty = self.type_at(DieOffset(target as u64))?;
            if concrete.is_some_and(|previous| previous != ty) {
                return None;
            }
            concrete = Some(ty);
        }
        concrete
    }

    /// The type whose qualified name is `name` (a leading `::` is ignored): the definition
    /// at the lowest offset, else a declaration. rustc repeats a type in every unit that
    /// uses it; any copy describes the same layout. An array, which DWARF does not name, is
    /// found by its derived Rust spelling `[T; N]`.
    #[must_use]
    pub fn type_named(&self, name: &str) -> Option<TypeId>
    {
        let name = name.trim();
        let name = name.strip_prefix("::").unwrap_or(name);
        if let Some(&offset) = self.by_name.get(name).and_then(|entries| entries.first()) {
            return Some(self.resolve(offset));
        }
        self.arrays_named(name).next().map(|(_, id)| id)
    }

    /// The unnamed array entries spelled `[element; length]`, and the type of each.
    pub(super) fn arrays_named(&self, name: &str) -> impl Iterator<Item = (usize, TypeId)>
    {
        let spelled = || {
            let (element, length) = name.strip_prefix('[')?.strip_suffix(']')?.rsplit_once(';')?;
            let element = element.trim();
            let element = element.strip_prefix("::").unwrap_or(element);
            let length: u64 = length.trim().parse().ok()?;
            Some((element, format!("[{element}; {length}]")))
        };
        spelled().into_iter().flat_map(move |(element, spelling)| {
            self.arrays
                .iter()
                .filter(move |&&(element_offset, _)| {
                    element.starts_with('[') || self.names.get(&element_offset).is_none_or(|found| found == element)
                })
                .filter_map(move |&(_, offset)| {
                    let id = self.resolve(offset);
                    (self.get(id)?.name.as_deref() == Some(spelling.as_str())).then_some((offset, id))
                })
        })
    }

    /// The Rust release that compiled the unit holding `id`'s entry, from the unit's
    /// `DW_AT_producer`. `None` for a unit that names no rustc release, such as C code.
    #[must_use]
    pub fn release(&self, id: TypeId) -> Option<RustRelease>
    {
        let ty = self.get(id)?;
        self.unit_at(usize::try_from(ty.die.0).ok()?)?.release
    }

    /// `id` with typedefs and qualifiers removed: the type a value of `id` is laid out as.
    #[must_use]
    pub fn strip_aliases(&self, id: TypeId) -> TypeId
    {
        self.alias_chain(id).last().unwrap_or(id)
    }

    /// Whether `id` is named `name`, or is an alias of a type that is.
    pub(in crate::values) fn is_named(&self, id: TypeId, name: &str) -> bool
    {
        self.alias_chain(id)
            .any(|id| self.get(id).is_some_and(|ty| ty.name.as_deref() == Some(name)))
    }

    /// `id`, then each type its typedefs and qualifiers lead to.
    fn alias_chain(&self, id: TypeId) -> impl Iterator<Item = TypeId>
    {
        std::iter::successors(Some(id), |&id| match self.get(id)?.kind {
            TypeKind::Typedef(target) | TypeKind::Qualified { target, .. } => target,
            _ => None,
        })
        .take(ALIAS_DEPTH + 1)
    }

    pub(super) fn unit_at(&self, offset: usize) -> Option<&IndexedUnit>
    {
        let after = self.units.partition_point(|unit| unit.start <= offset);
        let unit = &self.units[after.checked_sub(1)?];
        (offset < unit.end).then_some(unit)
    }

    /// The id of the type entry at `offset`, reading it and every type it refers to that is
    /// not resolved yet.
    fn resolve(&self, offset: usize) -> TypeId
    {
        if let Some(&id) = self.arena.read().unwrap_or_else(PoisonError::into_inner).by_die.get(&offset) {
            return id;
        }
        let mut arena = self.arena.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(&id) = arena.by_die.get(&offset) {
            return id;
        }
        let base = arena.types.len();
        let mut new_ids = HashMap::<usize, TypeId>::new();
        let mut queue = VecDeque::new();
        let intern = |offset: usize, new_ids: &mut HashMap<usize, TypeId>, queue: &mut VecDeque<(TypeId, usize)>| {
            if let Some(&id) = arena.by_die.get(&offset) {
                return id;
            }
            let next = TypeId(u32::try_from(base + new_ids.len()).expect("fewer than 2^32 types"));
            *new_ids.entry(offset).or_insert_with(|| {
                queue.push_back((next, offset));
                next
            })
        };
        let root = intern(offset, &mut new_ids, &mut queue);
        let mut pending = Vec::<Type>::new();
        while let Some((id, offset)) = queue.pop_front() {
            debug_assert_eq!(id.index(), base + pending.len());
            let ty = self.read_type(offset, &mut |target| intern(target, &mut new_ids, &mut queue));
            pending.push(ty);
        }
        let lookup = |id: TypeId| -> Option<&Type> {
            match id.index().checked_sub(base) {
                Some(at) => pending.get(at),
                None => arena.types.get(id.index()).map(Arc::as_ref),
            }
        };
        let derived: Vec<_> = pending
            .iter()
            .enumerate()
            .map(|(at, ty)| {
                let id = TypeId(u32::try_from(base + at).expect("fewer than 2^32 types"));
                let params = match &ty.kind {
                    TypeKind::Enum(value) if value.template_params.is_empty() => {
                        Some(variant_template_params(&lookup, &value.variants))
                    }
                    _ => None,
                };
                (
                    derive_name(&lookup, id, ALIAS_DEPTH),
                    derive_size(&lookup, id, ALIAS_DEPTH),
                    params,
                )
            })
            .collect();
        for (ty, (name, size, params)) in pending.iter_mut().zip(derived) {
            ty.name = name;
            ty.size = size;
            if let (TypeKind::Enum(value), Some(params)) = (&mut ty.kind, params) {
                value.template_params = params;
            }
        }
        arena.types.extend(pending.into_iter().map(Arc::new));
        arena.by_die.extend(new_ids);
        root
    }

    /// The type at `offset`, with references to other types interned through `intern`.
    fn read_type(&self, offset: usize, intern: &mut dyn FnMut(usize) -> TypeId) -> Type
    {
        let die = DieOffset(offset as u64);
        let Some(unit) = self.unit_at(offset) else {
            return unreadable(die, "no compilation unit holds this entry".to_owned());
        };
        self.read_entry(unit, offset, intern)
            .unwrap_or_else(|error| unreadable(die, error.to_string()))
    }

    fn read_entry(&self, unit: &IndexedUnit, offset: usize, intern: &mut dyn FnMut(usize) -> TypeId) -> gimli::Result<Type>
    {
        let mut tree = unit.unit.entries_tree(Some(UnitOffset(offset - unit.start)))?;
        let root = tree.root()?;
        let entry = root.entry().clone();
        let tag = entry.tag();
        let name = match self.names.get(&offset) {
            Some(name) => Some(name.clone()),
            None => own_name(&self.dwarf, &unit.unit, &entry)?,
        };
        let mut size = udata(&entry, constants::DW_AT_byte_size)?;
        let target = type_ref(&entry, unit.start)?.map(&mut *intern);
        let kind = match tag {
            constants::DW_TAG_base_type => TypeKind::Base(base_encoding(&entry)?),
            constants::DW_TAG_structure_type | constants::DW_TAG_class_type | constants::DW_TAG_union_type => {
                self.composite(unit, root, tag, name.as_deref(), intern)?
            }
            constants::DW_TAG_enumeration_type => {
                let mut enumerators = Vec::new();
                let mut children = root.children();
                while let Some(child) = children.next()? {
                    let child = child.entry();
                    if child.tag() == constants::DW_TAG_enumerator {
                        enumerators.push(Enumerator {
                            name: own_name(&self.dwarf, &unit.unit, child)?,
                            value: child
                                .attr_value(constants::DW_AT_const_value)?
                                .and_then(|value| raw_bits(&value, size, self.endian)),
                        });
                    }
                }
                TypeKind::Enumeration(Enumeration {
                    underlying: target,
                    enumerators,
                })
            }
            constants::DW_TAG_array_type => {
                let mut lengths = Vec::new();
                let mut children = root.children();
                while let Some(child) = children.next()? {
                    let child = child.entry();
                    if matches!(
                        child.tag(),
                        constants::DW_TAG_subrange_type | constants::DW_TAG_enumeration_type
                    ) {
                        let count = match udata(child, constants::DW_AT_count)? {
                            Some(count) => Some(count),
                            None => {
                                let lower = udata(child, constants::DW_AT_lower_bound)?.unwrap_or(0);
                                udata(child, constants::DW_AT_upper_bound)?
                                    .and_then(|upper| upper.checked_sub(lower))
                                    .and_then(|span| span.checked_add(1))
                            }
                        };
                        lengths.push(count);
                    }
                }
                TypeKind::Array(ArrayType {
                    element: target,
                    lengths,
                })
            }
            constants::DW_TAG_pointer_type | constants::DW_TAG_reference_type | constants::DW_TAG_rvalue_reference_type => {
                size = size.or_else(|| Some(u64::from(unit.unit.header.address_size())));
                TypeKind::Pointer(PointerType {
                    kind: pointer_kind(tag, name.as_deref()),
                    pointee: target,
                })
            }
            constants::DW_TAG_typedef => TypeKind::Typedef(target),
            constants::DW_TAG_const_type => qualified(Qualifier::Const, target),
            constants::DW_TAG_volatile_type => qualified(Qualifier::Volatile, target),
            constants::DW_TAG_restrict_type => qualified(Qualifier::Restrict, target),
            constants::DW_TAG_atomic_type => qualified(Qualifier::Atomic, target),
            constants::DW_TAG_immutable_type => qualified(Qualifier::Immutable, target),
            constants::DW_TAG_subroutine_type => {
                let mut parameters = Vec::new();
                let mut children = root.children();
                while let Some(child) = children.next()? {
                    let child = child.entry();
                    if child.tag() == constants::DW_TAG_formal_parameter {
                        parameters.push(type_ref(child, unit.start)?.map(&mut *intern));
                    }
                }
                TypeKind::Function(FunctionType {
                    return_type: target,
                    parameters,
                })
            }
            constants::DW_TAG_unspecified_type => TypeKind::Unspecified,
            other => TypeKind::Unsupported(other.0),
        };
        Ok(Type {
            die: DieOffset(offset as u64),
            name,
            size,
            alignment: udata(&entry, constants::DW_AT_alignment)?,
            declaration: flag(&entry, constants::DW_AT_declaration)?,
            kind,
        })
    }

    /// A struct, class or union: a [`TypeKind::Enum`] when it has a variant part.
    fn composite(
        &self,
        unit: &IndexedUnit,
        root: Node<'_, '_, '_>,
        tag: DwTag,
        name: Option<&str>,
        intern: &mut dyn FnMut(usize) -> TypeId,
    ) -> gimli::Result<TypeKind>
    {
        let mut members = Vec::new();
        let mut template_params = Vec::new();
        let mut variant_part = None;
        let mut children = root.children();
        while let Some(child) = children.next()? {
            let entry = child.entry();
            match entry.tag() {
                constants::DW_TAG_member | constants::DW_TAG_inheritance => {
                    // A declared member is a static (C++), which takes no space here.
                    if !flag(entry, constants::DW_AT_declaration)? {
                        members.push(self.member(unit, entry, intern)?);
                    }
                }
                constants::DW_TAG_template_type_parameter | constants::DW_TAG_template_value_parameter => {
                    let ty = type_ref(entry, unit.start)?;
                    let value = match entry.attr_value(constants::DW_AT_const_value)? {
                        Some(value) => {
                            let size = ty.and_then(|ty| self.scalar_info(ty).0);
                            raw_bits(&value, size, self.endian)
                        }
                        None => None,
                    };
                    template_params.push(TemplateParam {
                        name: own_name(&self.dwarf, &unit.unit, entry)?,
                        ty: ty.map(&mut *intern),
                        value,
                    });
                }
                constants::DW_TAG_variant_part if variant_part.is_none() => {
                    variant_part = Some(self.variant_part(unit, child, intern)?);
                }
                _ => {}
            }
        }
        if let Some((discriminant, variants)) = variant_part {
            return Ok(TypeKind::Enum(RustEnum {
                members,
                template_params,
                discriminant,
                variants,
            }));
        }
        if tag == constants::DW_TAG_union_type {
            for member in &mut members {
                if member.offset.is_none() && member.bit_offset.is_none() {
                    member.offset = Some(0);
                }
            }
            return Ok(TypeKind::Union(Composite {
                members,
                template_params,
            }));
        }
        let composite = Composite {
            members,
            template_params,
        };
        Ok(match name {
            Some(name) if name.starts_with('(') && name.ends_with(')') => TypeKind::Tuple(composite),
            _ => TypeKind::Struct(composite),
        })
    }

    /// The discriminant member and the variants of a `DW_TAG_variant_part`.
    fn variant_part(
        &self,
        unit: &IndexedUnit,
        node: Node<'_, '_, '_>,
        intern: &mut dyn FnMut(usize) -> TypeId,
    ) -> gimli::Result<(Option<Member>, Vec<Variant>)>
    {
        let discr = die_ref(node.entry().attr_value(constants::DW_AT_discr)?, unit.start)?;
        let mut discriminant = None;
        // (size, signed) of the discriminant member's type.
        let mut info = (None, false);
        // (DW_AT_discr_value, DW_AT_discr_list, members, source) of each variant.
        let mut raw_variants = Vec::new();
        let mut children = node.children();
        while let Some(child) = children.next()? {
            match child.entry().tag() {
                constants::DW_TAG_member
                    if unit
                        .start
                        .checked_add(child.entry().offset().0)
                        .is_some_and(|offset| discr == Some(offset)) =>
                {
                    let entry = child.entry();
                    if let Some(ty) = type_ref(entry, unit.start)? {
                        info = self.scalar_info(ty);
                    }
                    discriminant = Some(self.member(unit, entry, intern)?);
                }
                constants::DW_TAG_variant => {
                    let entry = child.entry().clone();
                    let mut members = Vec::new();
                    let mut source = None;
                    let mut fields = child.children();
                    while let Some(field) = fields.next()? {
                        let field = field.entry();
                        if field.tag() == constants::DW_TAG_member {
                            members.push(self.member(unit, field, intern)?);
                            // A malformed declaration file loses the location, not the enum.
                            if source.is_none() {
                                source = decl_location(&self.dwarf, &unit.unit, field).ok().flatten();
                            }
                        }
                    }
                    raw_variants.push((
                        entry.attr_value(constants::DW_AT_discr_value)?,
                        entry.attr_value(constants::DW_AT_discr_list)?,
                        members,
                        source,
                    ));
                }
                _ => {}
            }
        }
        let (size, signed) = info;
        let variants = raw_variants
            .into_iter()
            .map(|(value, list, members, source)| {
                let discriminant = match (value, list) {
                    (Some(value), _) => Discriminant::Values(
                        raw_bits(&value, size, self.endian)
                            .map(DiscriminantRange::single)
                            .into_iter()
                            .collect(),
                    ),
                    (None, Some(list)) => Discriminant::Values(discriminant_list(&list, size, signed).unwrap_or_default()),
                    (None, None) => Discriminant::Default,
                };
                Variant {
                    name: members.iter().find_map(|member| member.name.clone()),
                    discriminant,
                    members,
                    source,
                }
            })
            .collect();
        Ok((discriminant, variants))
    }

    fn member(
        &self,
        unit: &IndexedUnit,
        entry: &Entry<'_, '_>,
        intern: &mut dyn FnMut(usize) -> TypeId,
    ) -> gimli::Result<Member>
    {
        Ok(Member {
            name: own_name(&self.dwarf, &unit.unit, entry)?,
            ty: type_ref(entry, unit.start)?.map(intern),
            offset: member_location(entry, &unit.unit)?,
            bit_offset: udata(entry, constants::DW_AT_data_bit_offset)?,
            bit_size: udata(entry, constants::DW_AT_bit_size)?,
            artificial: flag(entry, constants::DW_AT_artificial)?,
        })
    }

    /// `(size, signed)` of the scalar type entry at `offset`, through typedefs, qualifiers
    /// and an enumeration's underlying type, without resolving it.
    fn scalar_info(&self, offset: usize) -> (Option<u64>, bool)
    {
        let mut size = None;
        let mut next = Some(offset);
        for _ in 0..ALIAS_DEPTH {
            let Some(offset) = next else {
                break;
            };
            let Some(unit) = self.unit_at(offset) else {
                break;
            };
            let Ok(entry) = unit.unit.entry(UnitOffset(offset - unit.start)) else {
                break;
            };
            size = size.or_else(|| udata(&entry, constants::DW_AT_byte_size).ok().flatten());
            if entry.tag() == constants::DW_TAG_base_type {
                let signed = matches!(base_encoding(&entry), Ok(BaseEncoding::Signed | BaseEncoding::SignedChar));
                return (size, signed);
            }
            next = type_ref(&entry, unit.start).ok().flatten();
        }
        (size, false)
    }
}

// ---- Tests ----
#[cfg(test)]
mod tests
{
    use std::collections::HashMap;

    use gimli::write::{self, AttributeValue as W, EndianVec, LineProgram, Sections, UnitEntryId};
    use gimli::{DwAt, DwTag, LittleEndian, RunTimeEndian, constants};

    use super::super::PointerKind;
    use super::*;
    use crate::symbols::lines::synthetic::{ENCODING, TestDwarf};

    /// A unit under construction.
    struct Builder
    {
        unit: write::Unit,
    }

    impl Builder
    {
        fn new() -> Self
        {
            Self {
                unit: write::Unit::new(ENCODING, LineProgram::none()),
            }
        }

        fn root(&self) -> UnitEntryId
        {
            self.unit.root()
        }

        fn add(&mut self, parent: UnitEntryId, tag: DwTag, attributes: &[(DwAt, W)]) -> UnitEntryId
        {
            let id = self.unit.add(parent, tag);
            for (name, value) in attributes {
                self.unit.get_mut(id).set(*name, value.clone());
            }
            id
        }

        fn set(&mut self, id: UnitEntryId, name: DwAt, value: W)
        {
            self.unit.get_mut(id).set(name, value);
        }

        fn table(self) -> TypeTable
        {
            let mut dwarf = write::Dwarf::new();
            dwarf.units.add(self.unit);
            let mut sections = Sections::new(EndianVec::new(LittleEndian));
            dwarf.write(&mut sections).expect("write DWARF");
            let mut bytes = HashMap::new();
            sections
                .for_each(|id, section| {
                    bytes.insert(id, section.slice().to_vec());
                    Ok::<_, gimli::Error>(())
                })
                .expect("collect sections");
            TypeTable::build(TestDwarf { sections: bytes }.load(), RunTimeEndian::Little)
        }
    }

    fn name(text: &str) -> (DwAt, W)
    {
        (constants::DW_AT_name, W::String(text.into()))
    }

    fn base(b: &mut Builder, text: &str, size: u8, encoding: gimli::DwAte) -> UnitEntryId
    {
        let root = b.root();
        b.add(
            root,
            constants::DW_TAG_base_type,
            &[
                name(text),
                (constants::DW_AT_byte_size, W::Data1(size)),
                (constants::DW_AT_encoding, W::Encoding(encoding)),
            ],
        )
    }

    fn member(b: &mut Builder, parent: UnitEntryId, text: Option<&str>, ty: UnitEntryId, offset: u8) -> UnitEntryId
    {
        let id = b.add(
            parent,
            constants::DW_TAG_member,
            &[
                (constants::DW_AT_type, W::UnitRef(ty)),
                (constants::DW_AT_data_member_location, W::Data1(offset)),
            ],
        );
        if let Some(text) = text {
            b.set(id, constants::DW_AT_name, W::String(text.into()));
        }
        id
    }

    fn kind(table: &TypeTable, id: TypeId) -> TypeKind
    {
        table.get(id).expect("resolved").kind.clone()
    }

    #[test]
    fn a_recursive_struct_resolves_to_itself_once()
    {
        let mut b = Builder::new();
        let u32_ty = base(&mut b, "u32", 4, constants::DW_ATE_unsigned);
        let root = b.root();
        let ns = b.add(root, constants::DW_TAG_namespace, &[name("list")]);
        let node = b.add(
            ns,
            constants::DW_TAG_structure_type,
            &[name("Node"), (constants::DW_AT_byte_size, W::Data1(16))],
        );
        let pointer = b.add(
            root,
            constants::DW_TAG_pointer_type,
            &[(constants::DW_AT_type, W::UnitRef(node))],
        );
        member(&mut b, node, Some("value"), u32_ty, 8);
        member(&mut b, node, Some("next"), pointer, 0);
        let table = b.table();

        let id = table.type_named("list::Node").expect("Node by qualified name");
        assert_eq!(table.type_named("::list::Node"), Some(id));
        assert_eq!(table.type_named("Node"), None, "names are qualified");
        let TypeKind::Struct(node) = kind(&table, id) else {
            panic!("Node is a struct");
        };
        let next = node.member("next").expect("next");
        assert_eq!(next.offset, Some(0));
        let TypeKind::Pointer(pointer) = kind(&table, next.ty.expect("typed")) else {
            panic!("next is a pointer");
        };
        assert_eq!(pointer.pointee, Some(id), "the pointee is the node itself");
        assert_eq!(pointer.kind, PointerKind::Raw { mutable: true });
        let pointer = table.get(next.ty.expect("typed")).expect("pointer");
        assert_eq!(pointer.name.as_deref(), Some("*mut list::Node"));
        assert_eq!(pointer.size, Some(8), "a pointer without a size has the address size");
        assert_eq!(table.len(), 3, "Node, its pointer and u32, each once");
        assert_eq!(table.type_named("list::Node"), Some(id));
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn a_name_means_one_type_only_when_its_definitions_agree()
    {
        let mut b = Builder::new();
        let root = b.root();
        let u32_ty = base(&mut b, "u32", 4, constants::DW_ATE_unsigned);
        let f32_ty = base(&mut b, "f32", 4, constants::DW_ATE_float);
        // `name { field: ty }`, with a method only some units list.
        let mut structure = |text: &str, size: u8, field: &str, ty, method: bool| {
            let id = b.add(
                root,
                constants::DW_TAG_structure_type,
                &[name(text), (constants::DW_AT_byte_size, W::Data1(size))],
            );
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
        structure("Repeated", 4, "x", u32_ty, false);
        structure("Repeated", 4, "x", u32_ty, true);
        structure("Member", 4, "x", u32_ty, false);
        structure("Member", 4, "y", u32_ty, false);
        structure("Sized", 4, "x", u32_ty, false);
        structure("Sized", 8, "x", u32_ty, false);
        // Alike themselves, but what they point to differs.
        let (_, int) = structure("Inner", 4, "x", u32_ty, false);
        let (_, float) = structure("Inner", 4, "x", f32_ty, false);
        structure("Outer", 8, "inner", int, false);
        structure("Outer", 8, "inner", float, false);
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
    fn variant_parts_keep_raw_discriminants_and_ranges()
    {
        let mut b = Builder::new();
        let i8_ty = base(&mut b, "i8", 1, constants::DW_ATE_signed);
        let root = b.root();
        let shape = b.add(
            root,
            constants::DW_TAG_structure_type,
            &[name("Shape"), (constants::DW_AT_byte_size, W::Data1(8))],
        );
        let part = b.add(shape, constants::DW_TAG_variant_part, &[]);
        let tag = member(&mut b, part, None, i8_ty, 0);
        b.set(tag, constants::DW_AT_artificial, W::Flag(true));
        b.set(part, constants::DW_AT_discr, W::UnitRef(tag));
        let variants: [(&str, Option<W>, Option<W>); 4] = [
            ("Minus", Some(W::Sdata(-1)), None),
            ("Three", Some(W::Data1(3)), None),
            // Label 5, then the range -3..=-2 (wrapping as raw bits: 0xfd..=0xfe).
            ("Listed", None, Some(W::Block(vec![0, 5, 1, 0x7d, 0x7e]))),
            ("Rest", None, None),
        ];
        for (text, value, list) in variants {
            let variant = b.add(part, constants::DW_TAG_variant, &[]);
            if let Some(value) = value {
                b.set(variant, constants::DW_AT_discr_value, value);
            }
            if let Some(list) = list {
                b.set(variant, constants::DW_AT_discr_list, list);
            }
            member(&mut b, variant, Some(text), i8_ty, 0);
        }
        let table = b.table();

        let TypeKind::Enum(shape) = kind(&table, table.type_named("Shape").expect("Shape")) else {
            panic!("a struct with a variant part is an enum");
        };
        let discriminant = shape.discriminant.as_ref().expect("discriminant");
        assert!(discriminant.artificial);
        assert_eq!(discriminant.offset, Some(0));
        let values = |text: &str| shape.variant(text).expect("variant").discriminant.clone();
        assert_eq!(values("Minus"), Discriminant::Values(vec![DiscriminantRange::single(0xff)]));
        assert_eq!(values("Three"), Discriminant::Values(vec![DiscriminantRange::single(3)]));
        assert_eq!(
            values("Listed"),
            Discriminant::Values(vec![
                DiscriminantRange::single(5),
                DiscriminantRange { low: 0xfd, high: 0xfe }
            ])
        );
        assert_eq!(values("Rest"), Discriminant::Default);
        let named = |raw| shape.variant_for(raw).and_then(|variant| variant.name.clone());
        assert_eq!(named(0xff).as_deref(), Some("Minus"));
        assert_eq!(named(0xfe).as_deref(), Some("Listed"));
        assert_eq!(named(7).as_deref(), Some("Rest"));
        assert!(DiscriminantRange { low: 0xfe, high: 1 }.contains(0));
        assert!(!DiscriminantRange { low: 0xfe, high: 1 }.contains(2));
    }

    #[test]
    fn arrays_typedefs_and_declarations_derive_names_and_sizes()
    {
        let mut b = Builder::new();
        let u16_ty = base(&mut b, "u16", 2, constants::DW_ATE_unsigned);
        let root = b.root();
        let array = b.add(
            root,
            constants::DW_TAG_array_type,
            &[(constants::DW_AT_type, W::UnitRef(u16_ty))],
        );
        b.add(
            array,
            constants::DW_TAG_subrange_type,
            &[(constants::DW_AT_count, W::Data1(4))],
        );
        b.add(
            array,
            constants::DW_TAG_subrange_type,
            &[(constants::DW_AT_upper_bound, W::Data1(2))],
        );
        let alias = b.add(
            root,
            constants::DW_TAG_typedef,
            &[name("Grid"), (constants::DW_AT_type, W::UnitRef(array))],
        );
        b.add(
            root,
            constants::DW_TAG_variable,
            &[name("grid"), (constants::DW_AT_type, W::UnitRef(alias))],
        );
        b.add(
            root,
            constants::DW_TAG_structure_type,
            &[name("Later"), (constants::DW_AT_declaration, W::Flag(true))],
        );
        let later = b.add(
            root,
            constants::DW_TAG_structure_type,
            &[name("Later"), (constants::DW_AT_byte_size, W::Data1(2))],
        );
        member(&mut b, later, Some("grid"), alias, 0);
        let table = b.table();

        let grid = table.type_named("Grid").expect("Grid");
        let indexed = &table.units[0];
        let mut entries = indexed.unit.entries();
        let variable = loop {
            let (_, entry) = entries.next_dfs().expect("read entry").expect("variable");
            if entry.tag() == constants::DW_TAG_variable {
                break DieOffset((indexed.start + entry.offset().0) as u64);
            }
        };
        assert_eq!(table.type_at(variable), None, "a variable is not a type");
        assert_eq!(table.type_of(variable), Some(grid), "follow the variable's DW_AT_type");
        let array = table.strip_aliases(grid);
        assert_ne!(array, grid);
        let array_ty = table.get(array).expect("array");
        assert_eq!(array_ty.name.as_deref(), Some("[[u16; 3]; 4]"));
        assert_eq!(table.type_named("[[u16; 3]; 4]"), Some(array));
        assert_eq!(table.type_named("[u16; 4]"), None, "lengths must match every dimension");
        assert_eq!(array_ty.size, Some(24));
        assert_eq!(
            array_ty.kind,
            TypeKind::Array(ArrayType {
                element: table.type_named("u16"),
                lengths: vec![Some(4), Some(3)],
            })
        );
        assert_eq!(
            table.get(grid).expect("typedef").size,
            Some(24),
            "a typedef has its target's size"
        );
        let later_ty = table.get(table.type_named("Later").expect("Later")).expect("Later");
        assert!(!later_ty.declaration, "the definition wins over a declaration listed first");
        assert_eq!(table.type_of(later_ty.die), None, "a struct has no DW_AT_type");
        assert_eq!(table.type_at(DieOffset(u64::MAX)), None);
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "these DWARF constants fit one byte")]
    fn overflowing_unit_refs_make_types_unreadable()
    {
        // A 32-bit DWARF v4 unit can still use an eight-byte unit-relative reference.
        let abbrev = vec![
            1,
            constants::DW_TAG_compile_unit.0 as u8,
            1,
            0,
            0,
            2,
            constants::DW_TAG_pointer_type.0 as u8,
            0,
            constants::DW_AT_name.0 as u8,
            constants::DW_FORM_string.0 as u8,
            constants::DW_AT_type.0 as u8,
            constants::DW_FORM_ref8.0 as u8,
            0,
            0,
            3,
            constants::DW_TAG_structure_type.0 as u8,
            1,
            constants::DW_AT_name.0 as u8,
            constants::DW_FORM_string.0 as u8,
            0,
            0,
            4,
            constants::DW_TAG_variant_part.0 as u8,
            0,
            constants::DW_AT_discr.0 as u8,
            constants::DW_FORM_ref8.0 as u8,
            0,
            0,
            0,
        ];
        let mut info = Vec::new();
        let mut add_unit = |entries: &[u8]| {
            info.extend_from_slice(&(7 + u32::try_from(entries.len()).expect("small unit")).to_le_bytes());
            info.extend_from_slice(&4_u16.to_le_bytes()); // Version.
            info.extend_from_slice(&0_u32.to_le_bytes()); // Abbreviation table offset.
            info.push(8); // Address size.
            info.extend_from_slice(entries);
        };
        add_unit(&[1, 0]);

        // Both references overflow when the reader adds the nonzero start of this unit.
        let mut entries = b"\x01\x02BadPointer\0".to_vec();
        entries.extend_from_slice(&u64::MAX.to_le_bytes());
        entries.extend_from_slice(b"\x03BadEnum\0\x04");
        entries.extend_from_slice(&u64::MAX.to_le_bytes());
        entries.extend_from_slice(&[0, 0]);
        add_unit(&entries);

        let table = TypeTable::build(
            TestDwarf {
                sections: HashMap::from([(gimli::SectionId::DebugAbbrev, abbrev), (gimli::SectionId::DebugInfo, info)]),
            }
            .load(),
            RunTimeEndian::Little,
        );
        for name in ["BadPointer", "BadEnum"] {
            let id = table.type_named(name).expect("indexed type");
            assert_eq!(
                kind(&table, id),
                TypeKind::Unreadable(gimli::Error::OffsetOutOfBounds.to_string()),
                "{name}"
            );
        }
    }

    #[test]
    fn a_union_member_may_omit_its_zero_offset()
    {
        let mut b = Builder::new();
        let u16_ty = base(&mut b, "u16", 2, constants::DW_ATE_unsigned);
        let union = b.add(
            b.root(),
            constants::DW_TAG_union_type,
            &[name("Word"), (constants::DW_AT_byte_size, W::Data1(2))],
        );
        b.add(
            union,
            constants::DW_TAG_member,
            &[name("bits"), (constants::DW_AT_type, W::UnitRef(u16_ty))],
        );
        let table = b.table();

        let word = table.type_named("Word").expect("Word");
        let TypeKind::Union(fields) = kind(&table, word) else {
            panic!("Word is a union");
        };
        let bits = fields.member("bits").expect("bits");
        assert_eq!(bits.ty, table.type_named("u16"));
        assert_eq!(bits.offset, Some(0));
    }
}
