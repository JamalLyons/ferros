//! Which type a method belongs to, from the method's own debug info.
//!
//! A symbol names the type of `<T as Trait>::method` by its path, and two versions of a
//! crate have types of one path. The debug info of the method itself refers to the exact
//! type ([`TypeTable::self_type`]). Code built without type information (`debug = 1`, line
//! tables only) refers to none. Then the name is enough only for a type of the standard
//! library ([`TypeTable::library`]), which a program has once; for another,
//! [`TypeTable::type_of_symbol`] looks for a function that was made for that very type.

use std::collections::HashSet;
use std::sync::{Arc, PoisonError};

use gimli::{Reader as _, UnitOffset, constants};

use super::display::shared_pointer_name;
use super::dwarf::{die_ref, type_ref, udata};
use super::mangled::{Library, argument_for, is_in_standard_name};
use super::model::{DieOffset, TypeId, TypeKind};
use super::{Entry, IndexedUnit, TypeTable};
use crate::symbols::lines::unit_file_path;

/// How many entries a function's name or parameter is looked for through: a bound on
/// reference cycles in malformed DWARF.
const MAX_ORIGINS: usize = 8;
/// The most entries read to find a function that was made for a type.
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

    /// Whether the function at `function` is from the source of the standard library. `None`
    /// when its debug info names no file.
    pub(in crate::values) fn is_library_source(&self, function: DieOffset) -> Option<bool>
    {
        self.through_origins(function, |unit, entry| {
            let file = udata(entry, constants::DW_AT_decl_file).ok()??;
            let file = unit_file_path(&self.dwarf, &unit.unit, file).ok()??;
            Some(is_library_path(&file))
        })
    }

    /// Which crates are the standard library. `functions` are all of the image's.
    pub(in crate::values) fn library(&self, functions: impl Iterator<Item = DieOffset>) -> Arc<Library>
    {
        let mut definitions = self.definitions.lock().unwrap_or_else(PoisonError::into_inner);
        let library = definitions.library.get_or_insert_with(|| {
            let functions = functions.filter_map(|function| {
                let mangled = self.linkage_name(function).filter(|name| is_in_standard_name(name))?;
                Some((mangled, self.is_library_source(function)?))
            });
            Arc::new(Library::new(functions))
        });
        Arc::clone(library)
    }

    /// The type of `size` and `align` that symbols write as `owner`
    /// ([`name_with_crate_ids`](super::name_with_crate_ids)) and debug info as `name`. With
    /// `coroutine`, `owner` is a coroutine's resume function.
    ///
    /// `None` when no function in the debug info proves that a type of that name is the one
    /// ([`argument_for`]).
    pub(in crate::values) fn type_of_symbol(
        &self,
        name: &str,
        size: u64,
        align: u64,
        owner: &str,
        library: &Library,
        coroutine: bool,
    ) -> Option<TypeId>
    {
        let mut definitions = self.definitions.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (name.to_owned(), owner.to_owned(), size, align);
        if let Some(&found) = definitions.symbol_types.get(&key) {
            return found;
        }
        let candidates = self.complete_definitions(name, size, align);
        let found = self
            .argument_among(&candidates, |mangled, parameters| {
                argument_for(mangled, parameters, owner, library, coroutine)
            })
            .and_then(|offset| self.type_at(DieOffset(offset as u64)));
        if found.is_none() {
            tracing::debug!(name, owner, "no function proves which crate's type this is");
        }
        definitions.symbol_types.insert(key, found);
        found
    }

    /// The first of the types at `candidates` that `place` finds to be a type argument of a
    /// function, given the function's mangled name and the names of its type parameters.
    fn argument_among(&self, candidates: &HashSet<usize>, place: impl Fn(&str, &[&str]) -> Option<usize>) -> Option<usize>
    {
        let mut starts: Vec<usize> = candidates
            .iter()
            .filter_map(|&offset| Some(self.unit_at(offset)?.start))
            .collect();
        starts.sort_unstable();
        starts.dedup();
        let mut left = MAX_ENTRIES;
        for start in starts {
            let Some(unit) = self.unit_at(start) else {
                continue;
            };
            let mut entries = unit.unit.entries();
            while let Ok(Some((_, entry))) = entries.next_dfs() {
                left = left.checked_sub(1)?;
                if entry.tag() != constants::DW_TAG_subprogram {
                    continue;
                }
                let Some(arguments) = self.type_arguments(unit, entry.offset()) else {
                    continue;
                };
                if !arguments.iter().any(|(_, ty)| candidates.contains(ty)) {
                    continue;
                }
                let function = DieOffset((unit.start + entry.offset().0) as u64);
                let Some(mangled) = self.linkage_name(function) else {
                    continue;
                };
                let parameters: Vec<&str> = arguments.iter().map(|(name, _)| name.as_str()).collect();
                let ty = place(&mangled, &parameters).and_then(|place| Some(arguments.get(place)?.1));
                if let Some(ty) = ty.filter(|ty| candidates.contains(ty)) {
                    return Some(ty);
                }
            }
        }
        None
    }

    /// The type parameters of the function at `function` itself, in order: name and argument.
    /// `None` when one cannot be read.
    fn type_arguments(&self, unit: &IndexedUnit, function: UnitOffset) -> Option<Vec<(String, usize)>>
    {
        let mut tree = unit.unit.entries_tree(Some(function)).ok()?;
        let mut children = tree.root().ok()?.children();
        let mut arguments = Vec::new();
        while let Some(child) = children.next().ok()? {
            let entry = child.entry();
            if entry.tag() == constants::DW_TAG_template_type_parameter {
                let name = String::from_utf8(self.entry_name(unit, entry)?).ok()?;
                arguments.push((name, type_ref(entry, unit.start).ok()??));
            }
        }
        Some(arguments)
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

/// Whether the source file `path` is of the standard library, as the compiler records it:
/// `/rustc/<commit>/library/..`, or where a toolchain keeps the library's source.
fn is_library_path(path: &str) -> bool
{
    let of_commit = || {
        let (commit, path) = path.strip_prefix("/rustc/")?.split_once('/')?;
        let is_commit = commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
        Some(is_commit && path.starts_with("library/"))
    };
    of_commit().unwrap_or(false) || path.contains("/lib/rustlib/src/rust/library/")
}

#[cfg(test)]
mod tests
{
    use gimli::write::{AttributeValue as W, UnitEntryId};

    use super::super::mangled::name_with_crate_ids;
    use super::super::resolve::tests::{Builder, base, member, name};
    use super::*;

    /// `dep::f::<dep::Thing>` of two crates `dep`.
    const ONE: &str = "_RINvCs2_3dep1fNtB2_5ThingE";
    const OTHER: &str = "_RINvCs3_3dep1fNtB2_5ThingE";

    /// A `dep::Thing` with one field.
    fn thing(b: &mut Builder, scope: UnitEntryId, field: &str) -> UnitEntryId
    {
        let u32_ty = base(b, "u32", 4, constants::DW_ATE_unsigned);
        let ty = [name("Thing"), (constants::DW_AT_byte_size, W::Data1(4))];
        let ty = b.add(scope, constants::DW_TAG_structure_type, &ty);
        member(b, ty, Some(field), u32_ty, 0);
        ty
    }

    /// A function `linkage`, or a struct without one, with a type parameter for each argument.
    fn with_arguments(b: &mut Builder, linkage: Option<&str>, arguments: &[UnitEntryId])
    {
        let root = b.root();
        let owner = match linkage {
            Some(linkage) => {
                let linkage = (constants::DW_AT_linkage_name, W::String(linkage.into()));
                b.add(root, constants::DW_TAG_subprogram, &[linkage])
            }
            None => b.add(root, constants::DW_TAG_structure_type, &[name("Hold")]),
        };
        for &ty in arguments {
            let argument = [name("T"), (constants::DW_AT_type, W::UnitRef(ty))];
            b.add(owner, constants::DW_TAG_template_type_parameter, &argument);
        }
    }

    /// The field of the `dep::Thing` that `owner` (`dep[2]::Thing`) is.
    fn field(table: &TypeTable, owner: &str) -> Option<String>
    {
        let ty = table.type_of_symbol("dep::Thing", 4, 4, owner, &Library::default(), false)?;
        match &table.get(ty)?.kind {
            TypeKind::Struct(layout) => layout.members[0].name.clone(),
            _ => None,
        }
    }

    /// `dep[..]::Thing`, as the name of `dep::f::<dep::Thing>` has it.
    fn owner(mangled: &str) -> String
    {
        let name = name_with_crate_ids(mangled).expect("a mangled name with crate ids");
        let (_, argument) = name.split_once('<').expect("an argument");
        argument.trim_end_matches('>').to_owned()
    }

    #[test]
    fn a_function_made_for_a_type_tells_it_from_another_of_its_name()
    {
        let mut b = Builder::new();
        let root = b.root();
        let dep = b.add(root, constants::DW_TAG_namespace, &[name("dep")]);
        for (field, linkage) in [("one", ONE), ("other", OTHER)] {
            let ty = thing(&mut b, dep, field);
            with_arguments(&mut b, Some(linkage), &[ty]);
        }
        let table = b.table();
        assert_eq!(field(&table, &owner(ONE)).as_deref(), Some("one"));
        assert_eq!(field(&table, &owner(OTHER)).as_deref(), Some("other"));
        assert_eq!(
            field(&table, "dep[ffff]::Thing"),
            None,
            "a third version, which nothing describes"
        );
        assert_eq!(field(&table, "dep::Thing"), None, "no crate id");
    }

    /// The parameter of a struct that follows a function in the debug info is not the function's.
    #[test]
    fn a_parameter_belongs_to_the_entry_that_holds_it()
    {
        let mut b = Builder::new();
        let root = b.root();
        let dep = b.add(root, constants::DW_TAG_namespace, &[name("dep")]);
        let ty = thing(&mut b, dep, "other");
        with_arguments(&mut b, Some(ONE), &[]);
        with_arguments(&mut b, None, &[ty]);
        // Nor are more parameters than the name has arguments.
        with_arguments(&mut b, Some(ONE), &[ty, ty]);
        let table = b.table();
        assert_eq!(field(&table, &owner(ONE)), None);
    }

    #[test]
    fn library_source_is_known_by_its_whole_path()
    {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_library_path(&format!("/rustc/{commit}/library/alloc/src/string.rs")));
        assert!(is_library_path("/opt/rust/lib/rustlib/src/rust/library/core/src/ptr/mod.rs"));
        for path in [
            "/work/alloc/src/lib.rs",
            "/work/library/alloc/src/lib.rs",
            "library/alloc/src/lib.rs",
            "/rustc/main/library/alloc/src/lib.rs",
            &format!("/rustc/{commit}/compiler/alloc/src/lib.rs"),
        ] {
            assert!(!is_library_path(path), "{path}");
        }
    }
}
