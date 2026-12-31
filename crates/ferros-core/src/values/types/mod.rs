//! Types of a target program, read from an image's DWARF.
//!
//! A [`TypeTable`] belongs to one [`BinaryImage`] and is built on the first call to
//! [`BinaryImage::types`], which this module defines and keeps in the image's extension
//! slot ([`ImageValues`]). Building
//! it walks every compilation unit once to index type names and Rust vtable locations;
//! the types themselves are resolved lazily, the first time something asks for them:
//!
//! - by DIE offset: [`TypeTable::type_at`] for a type entry, [`TypeTable::type_of`] for the
//!   `DW_AT_type` of any entry (a variable, a parameter, a member);
//! - by qualified Rust name: [`TypeTable::type_named`], such as
//!   `core::option::Option<u32>` or `my_crate::shapes::Point`.
//!
//! Each resolved type gets a [`TypeId`] into the table's arena and keeps it for the life of
//! the table, so a second lookup of the same entry returns the same id. Resolving a type
//! also resolves every type it refers to (member types, pointees, elements, template
//! parameters), each once: an entry already in the arena, or already queued, is not read
//! again, so a recursive type (a linked-list node whose `next` points back at the node)
//! resolves to a finite graph whose pointee id is the node's own id.
//!
//! # What a type records
//!
//! [`Type`] carries the entry's qualified name, size, alignment and [`TypeKind`]: base
//! types, structs, tuples, unions, Rust enums (`DW_TAG_variant_part`: the discriminant
//! member and each variant's discriminant values), C-like enumerations, arrays with their
//! lengths, pointers and references with their pointee, typedefs, qualifiers and function
//! types. Members keep their names and byte offsets; structs and enums keep their
//! template type parameters (`T` of `Option<T>` and `Vec<T>`), so pretty-printers can find
//! element types. When an enum declares none, the table collects named parameters from
//! its variant payload structs, preferring the first parameter with a type or value.
//!
//! Discriminant values are raw: the unsigned bits of the discriminant member, at its size,
//! whatever the form DWARF used to encode them. A niche-encoded enum's dataful variant has
//! no value ([`Discriminant::Default`]); a list of values or ranges (`DW_AT_discr_list`) is
//! kept as [`DiscriminantRange`]s, which wrap like niche ranges do. Reading a value and
//! deciding which variant it is are the formatter's job.
//!
//! Which types can have no value (`Infallible`), and so which variants an enum cannot be in, is
//! worked out from the same entries (`inhabited`).
//!
//! Names are qualified by the namespaces and types that enclose the entry, joined with
//! `::`. An array without a name is named `[T; N]` after its element, and an unnamed pointer
//! `*mut T` after its pointee, so arrays read the way Rust writes them.
//!
//! # Unreadable debug info
//!
//! Failures to read a unit or its entries are recorded in [`TypeTable::skipped`]. Names
//! found before the failure and in other readable units remain indexed. A type entry that
//! cannot be read when it is resolved becomes [`TypeKind::Unreadable`] with the reason, so a
//! walker shows it as such instead of failing the whole value. Type units (`.debug_types`)
//! are not read: a reference into them resolves to no type.

mod definitions;
mod display;
mod dwarf;
mod inhabited;
mod mangled;
mod methods;
mod model;
mod resolve;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use gimli::{DebuggingInformationEntry, EntriesTreeNode, RunTimeEndian};

pub(in crate::values) use self::display::shared_pointer_name;
// Used only by `crate::test_util`; gated so a default build does not warn on them.
#[cfg(any(test, feature = "test-util"))]
pub use self::display::{display_type_name, rust_type_name, rust_type_names};
pub use self::display::{format_rust_type_name, format_rust_type_names};
pub(in crate::values) use self::mangled::{
    has_no_path, implementation, is_identifier, mentions_local_item, name_with_crate_ids,
};
pub(in crate::values) use self::methods::Receiver;
#[cfg(any(test, feature = "test-util"))]
pub use self::model::{
    ArrayType, Composite, DiscriminantRange, Enumeration, Enumerator, FunctionType, Qualifier, TemplateParam,
};
pub use self::model::{
    BaseEncoding, DieOffset, Discriminant, Member, PointerKind, PointerType, RustEnum, Type, TypeId, TypeKind, Variant,
};
#[cfg(test)]
pub(in crate::values) use self::resolve::tests as test_dwarf;
use super::ImageValues;
use super::release::RustRelease;
use crate::symbols::lines::SkippedDebugInfo;
use crate::symbols::source_map::SourcePaths;
use crate::symbols::{BinaryImage, OwnedDwarf, OwnedReader, SourceLookupError};

type Unit = gimli::Unit<OwnedReader>;
type Entry<'abbrev, 'unit> = DebuggingInformationEntry<'abbrev, 'unit, OwnedReader>;
type Node<'abbrev, 'unit, 'tree> = EntriesTreeNode<'abbrev, 'unit, 'tree, OwnedReader>;

/// How many typedefs and qualifiers a size, name or alias lookup follows before giving up
/// (malformed DWARF can make them a cycle).
const ALIAS_DEPTH: usize = 16;

// ---- Table storage ----
/// One compilation unit and the `.debug_info` range it covers.
struct IndexedUnit
{
    start: usize,
    end: usize,
    unit: Unit,
    /// The Rust release its `DW_AT_producer` names.
    release: Option<RustRelease>,
}

/// The resolved types and the entry each came from.
#[derive(Default)]
struct Arena
{
    types: Vec<Arc<Type>>,
    by_die: HashMap<usize, TypeId>,
}

/// The types of one image, resolved on demand (see the module documentation).
pub struct TypeTable
{
    dwarf: OwnedDwarf,
    endian: RunTimeEndian,
    /// The local files of the source paths in `dwarf`.
    sources: Arc<SourcePaths>,
    /// Sorted by `start`.
    units: Vec<IndexedUnit>,
    /// Qualified name of every named type entry, by `.debug_info` offset.
    names: HashMap<usize, String>,
    /// Type entries by qualified name: definitions in offset order, then declarations.
    by_name: HashMap<String, Vec<usize>>,
    /// `(element entry, array entry)` of every unnamed array entry, in offset order: rustc
    /// names no array, so [`type_named`](Self::type_named) finds `[T; N]` through these.
    arrays: Vec<(usize, usize)>,
    /// Vtable type entries by link-time address of the vtable variable.
    vtables: HashMap<u64, Vec<usize>>,
    definitions: Mutex<definitions::Definitions>,
    /// What [`is_uninhabited`](Self::is_uninhabited) found, by type.
    uninhabited: Mutex<HashMap<TypeId, bool>>,
    skipped: Vec<SkippedDebugInfo>,
    arena: RwLock<Arena>,
}

impl std::fmt::Debug for TypeTable
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("TypeTable")
            .field("units", &self.units.len())
            .field("names", &self.by_name.len())
            .field("resolved", &self.len())
            .field("skipped", &self.skipped)
            .finish_non_exhaustive()
    }
}

// ---- Per-image table ----
impl BinaryImage
{
    /// The image's types, resolved from its DWARF on demand (see the module
    /// documentation). The name index is built on the first call and cached, and so is a
    /// failure to load the DWARF sections.
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::DebugInfo`] when the image has no debug information or its
    /// DWARF sections cannot be loaded.
    ///
    /// Public only with the `test-util` feature, because [`TypeTable`] is nameable
    /// outside the crate only through `test_util`; crate-internal otherwise.
    #[cfg(any(test, feature = "test-util"))]
    pub fn types(&self) -> Result<&TypeTable, SourceLookupError>
    {
        self.type_table().map(Arc::as_ref)
    }

    /// The image's types; see the `test-util` build of this method.
    #[cfg(not(any(test, feature = "test-util")))]
    pub(crate) fn types(&self) -> Result<&TypeTable, SourceLookupError>
    {
        self.type_table().map(Arc::as_ref)
    }

    /// The image's types, shared, for a value that outlives the borrow of the image.
    pub(crate) fn type_table(&self) -> Result<&Arc<TypeTable>, SourceLookupError>
    {
        self.extension::<ImageValues>()
            .types
            .get_or_init(|| {
                let mut table = TypeTable::build(self.load_dwarf()?, self.endian());
                table.sources = Arc::clone(self.sources());
                crate::symbols::lines::warn_skipped(self, "type", table.skipped());
                Ok(Arc::new(table))
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}
