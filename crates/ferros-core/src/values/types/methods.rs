//! Which type a method belongs to, from the method's own debug info.
//!
//! A symbol names the type of `<T as Trait>::method` by its path, and two versions of a
//! crate have types of one path. The debug info of the method itself refers to the exact
//! type ([`TypeTable::self_type`]). Code built without type information (`debug = 1`, line
//! tables only) refers to none. Then the name is enough only for a type of the standard
//! library, which a program has once; for another, [`TypeTable::type_of_crate`] looks for a
//! function that ties a described type to the same crate.

use std::collections::{HashMap, HashSet};
use std::sync::PoisonError;

use gimli::{Reader as _, UnitOffset, constants};

use super::display::shared_pointer_name;
use super::dwarf::{die_ref, type_ref};
use super::model::{DieOffset, TypeId, TypeKind};
use super::{Entry, IndexedUnit, TypeTable};

/// How many entries a function's name or parameter is looked for through: a bound on
/// reference cycles in malformed DWARF.
const MAX_ORIGINS: usize = 8;
/// The most entries read to find the crate of a type.
const MAX_ENTRIES: usize = 1 << 21;

/// Which parameter of a function points to the value it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::values) enum Receiver
{
    /// The `self` of a method.
    Method,
    /// The first, unnamed parameter of a coroutine's resume function.
    Resume,
}

impl TypeTable
{
    /// The type whose method the function at `function` is, as its own debug info refers to
    /// it: a method's type argument `Self`, or what the `receiver` points to. `None` when the
    /// function was built without type information.
    pub(in crate::values) fn self_type(&self, function: DieOffset, receiver: Receiver) -> Option<TypeId>
    {
        let argument = match receiver {
            Receiver::Method => self.self_argument(function),
            Receiver::Resume => None,
        };
        argument.or_else(|| self.pointed_to(self.receiver_type(function, receiver)?))
    }

    /// The type argument `Self` of the generic function at `function`, as its own debug info
    /// refers to it, or that of the function it is a copy of.
    pub(in crate::values) fn self_argument(&self, function: DieOffset) -> Option<TypeId>
    {
        self.in_function(function, |unit, entry| {
            let is_self = entry.tag() == constants::DW_TAG_template_type_parameter
                && self.entry_name(unit, entry).as_deref() == Some(b"Self");
            is_self
                .then(|| type_ref(entry, unit.start).ok()?)
                .flatten()
                .map(|ty| DieOffset(ty as u64))
        })
        .and_then(|ty| self.type_at(ty))
    }

    /// The type of the `receiver` parameter of the function at `function`.
    fn receiver_type(&self, function: DieOffset, receiver: Receiver) -> Option<TypeId>
    {
        self.in_function(function, |unit, entry| {
            if entry.tag() != constants::DW_TAG_formal_parameter {
                return None;
            }
            let own = DieOffset((unit.start + entry.offset().0) as u64);
            self.through_origins(own, |unit, entry| {
                let name = self.entry_name(unit, entry);
                let ty = DieOffset(type_ref(entry, unit.start).ok()?? as u64);
                let wanted = match receiver {
                    Receiver::Method => name.as_deref() == Some(b"self"),
                    Receiver::Resume => name.is_none(),
                };
                Some(wanted.then_some(ty))
            })
            .flatten()
        })
        .and_then(|ty| self.type_at(ty))
    }

    /// What a method receiver of type `ty` points to: `&T`, `&mut T`, `Box<T>`, `Rc<T>`,
    /// `Arc<T>`, or `Pin` of one of them.
    fn pointed_to(&self, ty: TypeId) -> Option<TypeId>
    {
        let mut ty = self.get(self.strip_aliases(ty))?;
        for _ in 0..MAX_ORIGINS {
            let composite = match &ty.kind {
                TypeKind::Pointer(pointer) => return pointer.pointee,
                TypeKind::Struct(composite) => composite,
                _ => return None,
            };
            let argument = composite.template_params.first()?.ty?;
            let (path, _) = ty.name.as_deref()?.split_once('<')?;
            if shared_pointer_name(path).is_some() {
                return Some(argument);
            }
            if path != "core::pin::Pin" {
                return None;
            }
            ty = self.get(self.strip_aliases(argument))?;
        }
        None
    }

    /// The mangled name of the function at `function`.
    pub(in crate::values) fn linkage_name(&self, function: DieOffset) -> Option<String>
    {
        self.through_origins(function, |unit, entry| {
            let name = entry.attr_value(constants::DW_AT_linkage_name).ok()??;
            let name = self.dwarf.attr_string(&unit.unit, name).ok()?;
            Some(name.to_string_lossy().ok()?.into_owned())
        })
    }

    /// The type of `size` and `align` named `name` that belongs to the very crates `owner`
    /// names. `owner` is a type or function as a mangled name writes it, with the id that
    /// tells crates of one name apart (`dep[1c9a]::Thing`).
    ///
    /// Debug info does not say which crate a type is from. A function that has the type as an
    /// argument does, with its own mangled name (`Box::<dep[1c9a]::Thing>::new`). `None` when
    /// there is no such function, and when the compiler mangled names without crate ids.
    pub(in crate::values) fn type_of_crate(&self, name: &str, size: u64, align: u64, owner: &str) -> Option<TypeId>
    {
        let crates = crate_ids(owner).filter(|crates| !crates.is_empty())?;
        if crate_roots(name).any(|root| !crates.contains_key(root)) {
            return None;
        }
        let mut definitions = self.definitions.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (name.to_owned(), owner.to_owned(), size, align);
        if let Some(&found) = definitions.crate_types.get(&key) {
            return found;
        }
        let found = self
            .argument_of_crate(&self.complete_definitions(name, size, align), &crates)
            .and_then(|offset| self.type_at(DieOffset(offset as u64)));
        if found.is_none() {
            tracing::debug!(name, owner, "no function says which crate's type this is");
        }
        definitions.crate_types.insert(key, found);
        found
    }

    /// The first of the types at `candidates` that is an argument of a function whose mangled
    /// name has the crates of `crates`, and no other crate of the same name.
    fn argument_of_crate(&self, candidates: &HashSet<usize>, crates: &HashMap<&str, &str>) -> Option<usize>
    {
        let mut starts: Vec<usize> = candidates
            .iter()
            .filter_map(|&offset| Some(self.unit_at(offset)?.start))
            .collect();
        starts.sort_unstable();
        starts.dedup();
        let mut left = MAX_ENTRIES;
        for start in starts {
            let unit = self.unit_at(start)?;
            let mut entries = unit.unit.entries();
            let mut depth = 0;
            // The function whose children are being read, and its depth.
            let mut function = None;
            while let Ok(Some((delta, entry))) = entries.next_dfs() {
                left = left.checked_sub(1)?;
                depth += delta;
                match entry.tag() {
                    constants::DW_TAG_subprogram => function = Some((depth, entry.offset())),
                    constants::DW_TAG_template_type_parameter => {
                        let Some((_, function)) = function.filter(|&(parent, _)| depth == parent + 1) else {
                            continue;
                        };
                        let Ok(Some(ty)) = type_ref(entry, unit.start) else {
                            continue;
                        };
                        if !candidates.contains(&ty) {
                            continue;
                        }
                        let function = DieOffset((unit.start + function.0) as u64);
                        let same_crates = || {
                            let name = name_with_crate_ids(&self.linkage_name(function)?)?;
                            let found = crate_ids(&name)?;
                            Some(crates.iter().all(|(name, id)| found.get(name) == Some(id)))
                        };
                        if same_crates() == Some(true) {
                            return Some(ty);
                        }
                    }
                    _ => {}
                }
            }
        }
        None
    }

    /// The first answer of `find` among the entries that make up the function at `function`,
    /// or else among those of the function it is a copy of.
    fn in_function<R>(
        &self,
        function: DieOffset,
        mut find: impl FnMut(&IndexedUnit, &Entry<'_, '_>) -> Option<R>,
    ) -> Option<R>
    {
        self.through_origins(function, |unit, entry| {
            let mut tree = unit.unit.entries_tree(Some(entry.offset())).ok()?;
            let mut children = tree.root().ok()?.children();
            while let Ok(Some(child)) = children.next() {
                if let Some(found) = find(unit, child.entry()) {
                    return Some(found);
                }
            }
            None
        })
    }

    /// The first answer of `find` for the entry at `offset`, the one it completes or is a copy
    /// of, and so on.
    fn through_origins<R>(
        &self,
        offset: DieOffset,
        mut find: impl FnMut(&IndexedUnit, &Entry<'_, '_>) -> Option<R>,
    ) -> Option<R>
    {
        let mut offset = usize::try_from(offset.0).ok()?;
        for _ in 0..MAX_ORIGINS {
            let unit = self.unit_at(offset)?;
            let entry = unit.unit.entry(UnitOffset(offset - unit.start)).ok()?;
            if let Some(found) = find(unit, &entry) {
                return Some(found);
            }
            offset = [constants::DW_AT_specification, constants::DW_AT_abstract_origin]
                .into_iter()
                .find_map(|name| die_ref(entry.attr_value(name).ok()?, unit.start).ok()?)?;
        }
        None
    }

    fn entry_name(&self, unit: &IndexedUnit, entry: &Entry<'_, '_>) -> Option<Vec<u8>>
    {
        let name = entry.attr_value(constants::DW_AT_name).ok()??;
        let name = self.dwarf.attr_string(&unit.unit, name).ok()?;
        Some(name.to_slice().ok()?.into_owned())
    }
}

/// `mangled` as Rust writes it, with the id of every crate (`<dep[1c9a]::Thing>::new`). `None`
/// for a name mangled another way, which has no crate ids.
pub(in crate::values) fn name_with_crate_ids(mangled: &str) -> Option<String>
{
    let mangled = mangled.starts_with("_R").then_some(mangled)?;
    Some(rustc_demangle::try_demangle(mangled).ok()?.to_string())
}

/// The id of each crate that `name` ([`name_with_crate_ids`]) mentions. `None` when it
/// mentions two crates of one name.
fn crate_ids(name: &str) -> Option<HashMap<&str, &str>>
{
    let mut crates = HashMap::new();
    for (open, _) in name.match_indices('[') {
        let before = &name[..open];
        let start = before
            .rfind(|c| !is_identifier(c))
            .map_or(0, |at| at + before[at..].chars().next().map_or(1, char::len_utf8));
        let Some((id, rest)) = name[open + 1..].split_once(']') else {
            continue;
        };
        // An array or slice type has no name before its bracket and no path after it.
        if start == open || !rest.starts_with("::") || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        if crates.insert(&before[start..], id).is_some_and(|other| other != id) {
            return None;
        }
    }
    Some(crates)
}

/// The crates whose items the type name `name` mentions: the first segment of each path.
fn crate_roots(name: &str) -> impl Iterator<Item = &str>
{
    name.match_indices("::").filter_map(|(end, _)| {
        let before = &name[..end];
        let start = before
            .rfind(|c| !is_identifier(c))
            .map_or(0, |at| at + before[at..].chars().next().map_or(1, char::len_utf8));
        // A later segment follows `::`, and `{impl#0}` or `Vec<T>` ends in a bracket.
        (start < end && !before[..start].ends_with("::")).then(|| &before[start..])
    })
}

/// Whether every path in the type name `name` is of the standard library, which a program
/// has only one of.
pub(in crate::values) fn is_standard(name: &str) -> bool
{
    crate_roots(name).all(|root| matches!(root, "core" | "alloc" | "std"))
}

fn is_identifier(c: char) -> bool
{
    c == '_' || c.is_alphanumeric()
}

#[cfg(test)]
mod tests
{
    use gimli::write::{AttributeValue as W, UnitEntryId};

    use super::super::resolve::tests::{Builder, base, member, name};
    use super::*;

    /// `dep::Thing` of a crate `dep` that symbols call `dep[..]`, for the ids below.
    const ONE: &str = "_RNvMNtCs1_5alloc5boxedINtB2_3BoxNtCs2_3dep5ThingE3new";
    const OTHER: &str = "_RNvMNtCs1_5alloc5boxedINtB2_3BoxNtCs3_3dep5ThingE3new";

    /// A `dep::Thing` with one field, and a function named `linkage` that has it as argument.
    fn thing(b: &mut Builder, scope: UnitEntryId, field: &str, linkage: &str)
    {
        let u32_ty = base(b, "u32", 4, constants::DW_ATE_unsigned);
        let ty = [name("Thing"), (constants::DW_AT_byte_size, W::Data1(4))];
        let ty = b.add(scope, constants::DW_TAG_structure_type, &ty);
        member(b, ty, Some(field), u32_ty, 0);
        let root = b.root();
        let linkage = (constants::DW_AT_linkage_name, W::String(linkage.into()));
        let function = b.add(root, constants::DW_TAG_subprogram, &[linkage]);
        let argument = [name("T"), (constants::DW_AT_type, W::UnitRef(ty))];
        b.add(function, constants::DW_TAG_template_type_parameter, &argument);
    }

    #[test]
    fn a_function_that_names_the_crate_tells_its_types_apart()
    {
        let mut b = Builder::new();
        let root = b.root();
        let dep = b.add(root, constants::DW_TAG_namespace, &[name("dep")]);
        thing(&mut b, dep, "one", ONE);
        thing(&mut b, dep, "other", OTHER);
        let table = b.table();
        let owner = |mangled| name_with_crate_ids(mangled).expect("a mangled name with crate ids");
        let field = |owner: &str| {
            let ty = table.type_of_crate("dep::Thing", 4, 4, owner)?;
            match &table.get(ty)?.kind {
                TypeKind::Struct(layout) => layout.members[0].name.clone(),
                _ => None,
            }
        };
        assert_eq!(field(&owner(ONE)).as_deref(), Some("one"));
        assert_eq!(field(&owner(OTHER)).as_deref(), Some("other"));
        assert_eq!(field("dep[ffff]::Thing"), None, "a third version, which nothing describes");
        assert_eq!(field("dep::Thing"), None, "no crate id");
        assert_eq!(field("core[1]::Thing"), None, "not the crate of the type");
    }

    #[test]
    fn crates_are_read_from_names()
    {
        let ids = |name| {
            let mut ids: Vec<_> = crate_ids(name)?.into_iter().collect();
            ids.sort_unstable();
            Some(ids)
        };
        assert_eq!(
            ids("<alloc[1]::vec::Vec<dep[2f]::Q> as dep[2f]::Shape>::area"),
            Some(vec![("alloc", "1"), ("dep", "2f")])
        );
        assert_eq!(ids("dep[2]::pair::<dep[3]::Q>"), None, "two crates of one name");
        assert_eq!(ids("[u8; 4]"), Some(vec![]));
        for name in [
            "u32",
            "&str",
            "alloc::vec::Vec<core::option::Option<u8>, alloc::alloc::Global>",
            "[std::io::error::Error; 2]",
        ] {
            assert!(is_standard(name), "{name}");
        }
        for name in [
            "dep::Q",
            "alloc::vec::Vec<dep::Q>",
            "&dyn dep::Shape",
            "dep::core::Q",
            "core::option::Option<(u8, dep::std::Q)>",
        ] {
            assert!(!is_standard(name), "{name}");
        }
        assert_eq!(name_with_crate_ids("_ZN3dep5Thing4area17h0123456789abcdefE"), None);
    }
}
