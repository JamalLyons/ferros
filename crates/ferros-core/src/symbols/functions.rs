//! Function index: function name to entry and post-prologue addresses.
//!
//! The index is built once per [`BinaryImage`], on the first lookup, from the concrete
//! `DW_TAG_subprogram` DIEs of every compilation unit: those with code (`DW_AT_low_pc` and
//! `DW_AT_high_pc`, or `DW_AT_ranges`) that are not declarations. A concrete DIE's name
//! comes from its own attributes or, through `DW_AT_specification` /
//! `DW_AT_abstract_origin`, from the DIE it refers to.
//!
//! Abstract-only DIEs (functions that exist only as inlined copies) have no code of their
//! own. Each of their inlined copies (`DW_TAG_inlined_subroutine` with code) is kept apart,
//! named through its `DW_AT_abstract_origin`, and a name lookup falls back to these copies
//! only when no concrete function matches (issue #923): `break` on an `#[inline(always)]`
//! function then stops at the start of every inlined call. Copies never count as entries
//! (`starts`), fragments or containing functions.
//!
//! # Names and paths
//!
//! A function's display name is its demangled linkage name (`DW_AT_linkage_name`, Rust v0
//! or legacy, demangled without the hash), for example
//! `ferros_fixture_symbols::generic_identity::<u64>` or `<my_crate::Counter>::bump`.
//! Without a linkage name, it is the enclosing namespace and type names joined with `::`,
//! followed by `DW_AT_name`.
//!
//! A build with line tables only has neither for its Rust functions. Each then gets its path
//! from the linker's symbols at its entry, when they are certain (see `full_names`), and so do
//! its inlined copies; a function that was only ever inlined has no symbol and keeps its
//! `DW_AT_name`. When a function is one of several functions that were merged, it is shown by its
//! `DW_AT_name` and matches a query for any of their paths.
//!
//! The display name is normalized to a path of `::` segments for matching:
//!
//! - generic arguments are removed (`generic_identity::<u64>` -> `generic_identity`,
//!   `<alloc::vec::Vec<T>>::push` -> `alloc::vec::Vec::push`);
//! - an inherent-impl qualifier `<Type>::m` becomes `Type`'s path followed by `m`;
//! - a trait-impl qualifier `<Type as Trait>::m` also becomes `Type`'s path followed by
//!   `m`: a trait method matches through its self type (`Counter::fmt`), not through the
//!   trait path. References, raw pointers and `dyn` in front of the self type are dropped;
//!   a slice, array or tuple self type stays one segment (`[u8]`).
//!
//! A query is normalized the same way. It matches a function when its segments equal the
//! trailing segments of the function's path, so a full path (`my_crate::shapes::area`) and
//! any trailing part of it (`shapes::area`, `area`, `Counter::bump`) match. When the matches
//! have more than one distinct path, the lookup is ambiguous, unless exactly one of those
//! paths equals the whole query, which then wins (so `main` picks a function whose whole
//! path is `main`, such as a C entry point, over `my_crate::main`).
//!
//! A function's entry is `DW_AT_low_pc`, else `DW_AT_entry_pc`, else the start of the first
//! range in `DW_AT_ranges`, and its end is the end of the range holding the entry. With
//! hot/cold splitting, the first range is the hot (entry) part and can lie above the cold
//! part, so the lowest address is not used.
//!
//! Separately from entries, the index keeps every non-empty range of every concrete
//! function (its fragments: the hot and cold parts of a split function, for example), which
//! the line index uses to tell functions apart within one line-table sequence.
//!
//! # Unreadable debug info
//!
//! A compilation unit whose header or root entry cannot be parsed is skipped. A unit whose
//! line-program header alone cannot be parsed is still indexed: functions do not need the
//! line program, so units are loaded without it (the line index still skips and reports
//! such a unit). Only subprogram, inlined-subroutine, namespace and named-type DIEs are
//! read; one whose attributes, strings or range list cannot be read is skipped alone;
//! when the DIE tree itself cannot be walked further, the rest of that unit is skipped. Every other unit is
//! still indexed, and each skip is recorded and reported as for the line index (see
//! [`BinaryImage::skipped_debug_info`] and the `lines` module documentation). The built
//! index is cached, and so is a failure to load the DWARF sections at all.
//!
//! All public lookups return runtime [`Address`]es; the index stores file virtual addresses
//! and translates through the image mapping.
//!
//! # Map of this file
//!
//! - `---- FunctionAddress ----`: a lookup result.
//! - `---- FunctionIndex ----`: built by `FunctionIndex::build` from `by_last_segment`, `index_die`,
//!   `resolve_name`, `complete_names`, `scoped_name`, `function_code`, `entry_base`, and `after_prologue`.
//! - `---- Name normalization ----`: `normalized_path`, `normalize`, `normalize_type`, `split_top`, `strip_generics`.
//! - `---- impl BinaryImage ----`: `function_name_at`, `function_offsets_at`, `function_offsets`, `linker_names_at`, `closure_shims_at`, `function_index`, `function_addresses`, `function_containing`, `call_targets`.
//! - `---- Tests ----`: tests in `mod tests`.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use gimli::{
    AttributeValue, DebugAddrBase, DebugLocListsBase, DebugRngListsBase, DebugStrOffsetsBase, DwAt, Reader as _, Unit,
    UnitHeader, UnitSectionOffset, UnitType, constants,
};

use super::frames::{checked_die_ranges, safe_attr_address};
use super::full_names::{FullName, complete, lacks_paths};
use super::image::BinaryImage;
use super::lines::{LineIndex, SkippedDebugInfo, warn_skipped};
use super::{OwnedDwarf, OwnedReader, SourceLookupError};
use crate::objfile::LinkerNames;
use crate::types::Address;

// ---- FunctionAddress ----
/// One function matched by [`BinaryImage::function_addresses`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionAddress
{
    /// Demangled name, generic arguments included where the linkage name has them
    /// (`my_crate::generic_identity::<u64>`, `<my_crate::Counter>::bump`).
    pub name: String,
    /// Normalized path the query was matched against, segments joined with `::`
    /// (`my_crate::generic_identity`, `my_crate::Counter::bump`).
    pub path: String,
    /// Runtime address of the function's entry: `DW_AT_low_pc`, else `DW_AT_entry_pc`, else
    /// the start of the first range listed in `DW_AT_ranges`. For a function split into hot
    /// and cold parts this is the entry of the hot part, which need not be its lowest
    /// address.
    pub entry: Address,
    /// Runtime address of the first instruction after the prologue: `entry` when the entry
    /// row itself is flagged `prologue_end` (no prologue); otherwise the first line-table
    /// row after `entry` and before `end` flagged `prologue_end`; otherwise the first row
    /// after `entry` whose line differs from the entry row's line; otherwise `entry`.
    pub after_prologue: Address,
    /// Runtime end (exclusive) of the address range that contains `entry` (for a split
    /// function, the end of the part that holds the entry only).
    pub end: Address,
    /// Whether this is an inlined copy (`DW_TAG_inlined_subroutine`) of a function that no
    /// concrete function of the query matched: `entry` and `after_prologue` are then both
    /// the start of the copy's first range, and a stop there is in an inlined frame.
    pub inlined: bool,
}

// ---- FunctionIndex ----
/// How the scoped name of the function that calls a closure through `FnOnce` starts. The
/// vtable of every `dyn Fn`, `dyn FnMut` and `dyn FnOnce` of a closure holds one.
const CLOSURE_SHIM: &str = "core::ops::function::FnOnce::call_once<";

/// One indexed function (file virtual addresses).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FunctionEntry
{
    name: String,
    path: Vec<String>,
    /// The paths it may have instead, when functions of its name were merged into it
    /// ([`FullName::OneOf`]). Almost always empty.
    merged: Vec<Vec<String>>,
    entry: u64,
    end: u64,
}

impl FunctionEntry
{
    /// Its paths that `wanted` is the end of: at most one, unless it is merged.
    fn paths_ending_with<'a>(&'a self, wanted: &'a [String]) -> impl Iterator<Item = &'a [String]>
    {
        let own = self.merged.is_empty().then_some(&self.path);
        own.into_iter()
            .chain(&self.merged)
            .map(Vec::as_slice)
            .filter(move |path| path.ends_with(wanted))
    }
}

/// The code of one concrete subprogram (file virtual addresses).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FunctionCode
{
    pub(super) entry: u64,
    /// End of the range that holds `entry`.
    end: u64,
    /// Every non-empty range, in listed order.
    ranges: Vec<Range<u64>>,
}

/// The concrete functions of one image, by the last segment of their path.
#[derive(Debug, Default)]
pub(crate) struct FunctionIndex
{
    functions: Vec<FunctionEntry>,
    /// Every concrete function by entry, including those whose name does not normalize to
    /// a path (`path` is then empty): what [`containing`](Self::containing) searches.
    by_address: Vec<FunctionEntry>,
    /// Entry addresses shared by functions with distinct display names, before path deduplication.
    ambiguous_entries: BTreeSet<u64>,
    /// The `.debug_info` offsets of the [`CLOSURE_SHIM`] functions at each entry: more than
    /// one when the linker folded them.
    closure_shims: HashMap<u64, Vec<usize>>,
    /// The entry and `.debug_info` offset of every concrete function, sorted.
    offsets: Vec<(u64, usize)>,
    by_last: HashMap<String, Vec<usize>>,
    /// Inlined copies with a path, by start, and their positions by last segment: searched
    /// only when no concrete function matches a query.
    inlined: Vec<FunctionEntry>,
    inlined_by_last: HashMap<String, Vec<usize>>,
    /// Sorted, distinct entry addresses of every indexed function.
    starts: Vec<u64>,
    /// Every non-empty range of every concrete function, sorted and distinct.
    fragments: Vec<Range<u64>>,
    /// Units (or entries of them) that could not be parsed and were left out.
    skipped: Vec<SkippedDebugInfo>,
}

/// Name attributes of one subprogram DIE.
#[derive(Debug, Default)]
struct DieName
{
    linkage: Option<String>,
    /// Enclosing namespace and type names plus `DW_AT_name`, joined with `::`.
    scoped: Option<String>,
    /// Global `.debug_info` offset of the `DW_AT_specification` / `DW_AT_abstract_origin`.
    reference: Option<usize>,
}

impl FunctionIndex
{
    /// Index the concrete subprograms of every compilation unit that can be parsed,
    /// skipping the others (see the module documentation). `symbols` names the functions
    /// that the debug info names without a path.
    pub(crate) fn build(dwarf: &OwnedDwarf, symbols: Option<&dyn LinkerNames>) -> Self
    {
        let mut names = HashMap::<usize, DieName>::new();
        // (own DIE offset, code) of every concrete subprogram.
        let mut concrete = Vec::<(usize, FunctionCode)>::new();
        // (abstract origin offset, code) of every inlined copy with code.
        let mut inlined_copies = Vec::<(usize, FunctionCode)>::new();
        let mut skipped = Vec::new();
        // `.debug_info` ranges of the units that name functions without their paths.
        let mut pathless = Vec::<Range<usize>>::new();
        let mut units = dwarf.units();
        loop {
            let header = match units.next() {
                Ok(Some(header)) => header,
                Ok(None) => break,
                Err(error) => {
                    // Without a readable header, the next unit's offset is unknown.
                    skipped.push(SkippedDebugInfo::new(None, "unit header", error));
                    break;
                }
            };
            let UnitSectionOffset::DebugInfoOffset(base) = header.offset() else {
                continue;
            };
            let base = base.0;
            let offset = Some(base as u64);
            // Functions never need the line program: loading without it skips parsing its
            // header, and a unit whose line-program header does not parse is still indexed.
            // The root entry's only resolved address (`DW_AT_low_pc`) is overflow-guarded,
            // and its strings are not read, as `safe_unit` requires.
            let unit = match unit_without_lines(dwarf, header) {
                Ok(unit) => unit,
                Err(error) => {
                    skipped.push(SkippedDebugInfo::new(offset, "unit", error));
                    continue;
                }
            };
            if symbols.is_some() && lacks_paths(&unit) {
                pathless.push(base..base + unit.header.length_including_self());
            }
            let mut scopes = Vec::<Option<String>>::new();
            let mut depth = 0_isize;
            let mut entries = unit.entries();
            loop {
                let (delta, entry) = match entries.next_dfs() {
                    Ok(Some(next)) => next,
                    Ok(None) => break,
                    Err(error) => {
                        // The tree cannot be walked past an entry that does not parse.
                        skipped.push(SkippedDebugInfo::new(offset, "DIE tree", error));
                        break;
                    }
                };
                depth += delta;
                scopes.truncate(usize::try_from(depth).unwrap_or(0));
                let die_offset = base + entry.offset().0;
                let scope_name = match index_die(
                    dwarf,
                    &unit,
                    entry,
                    base,
                    &scopes,
                    &mut names,
                    &mut concrete,
                    &mut inlined_copies,
                ) {
                    Ok(scope_name) => scope_name,
                    Err(error) => {
                        // Only this entry is lost; its children still get a scope slot.
                        skipped.push(SkippedDebugInfo::new(
                            offset,
                            &format!("DIE at .debug_info+{die_offset:#x}"),
                            error,
                        ));
                        None
                    }
                };
                scopes.push(scope_name);
            }
        }

        // Fragments of every concrete function, named or not.
        let mut fragments: Vec<Range<u64>> = concrete.iter().flat_map(|(_, code)| code.ranges.iter().cloned()).collect();
        fragments.sort_by_key(|range| (range.start, range.end));
        fragments.dedup();
        let mut offsets: Vec<(u64, usize)> = concrete.iter().map(|(offset, code)| (code.entry, *offset)).collect();
        offsets.sort_unstable();
        let mut closure_shims = HashMap::<u64, Vec<usize>>::new();
        for (offset, code) in &concrete {
            if scoped_name(&names, *offset).is_some_and(|name| name.starts_with(CLOSURE_SHIM)) {
                closure_shims.entry(code.entry).or_default().push(*offset);
            }
        }
        let mut by_address = Vec::<FunctionEntry>::new();
        // (position in `by_address`, DIE offset) of the functions named without a path.
        let mut short = Vec::<(usize, usize)>::new();
        for (offset, code) in concrete {
            let Some((name, linkage)) = resolve_name(&names, offset) else {
                continue;
            };
            if !linkage && unit_with(&pathless, offset).is_some() {
                short.push((by_address.len(), offset));
            }
            by_address.push(FunctionEntry {
                path: normalize(&name).unwrap_or_default(),
                name,
                merged: Vec::new(),
                entry: code.entry,
                end: code.end,
            });
        }
        let full_names = symbols.map_or_else(HashMap::new, |symbols| {
            complete_names(&mut by_address, &short, &names, &pathless, symbols)
        });
        by_address.sort_by(|a, b| (a.entry, &a.path, &a.name).cmp(&(b.entry, &b.path, &b.name)));
        let ambiguous_entries = by_address
            .windows(2)
            .filter(|pair| pair[0].entry == pair[1].entry && pair[0].name != pair[1].name)
            .map(|pair| pair[0].entry)
            .collect();
        by_address.dedup_by(|a, b| a.entry == b.entry && a.path == b.path);
        // `by_address` is already sorted and deduplicated, and filtering keeps both.
        let functions: Vec<FunctionEntry> = by_address
            .iter()
            .filter(|function| !function.path.is_empty())
            .cloned()
            .collect();
        let by_last = by_last_segment(&functions);
        let mut starts: Vec<u64> = functions.iter().map(|function| function.entry).collect();
        starts.dedup();
        // One origin is often inlined many times: demangle and normalize its name once.
        let mut origin_names = HashMap::<usize, Option<(String, Vec<String>)>>::new();
        let mut inlined: Vec<FunctionEntry> = inlined_copies
            .into_iter()
            .filter_map(|(origin, code)| {
                let (name, path) = origin_names
                    .entry(origin)
                    .or_insert_with(|| {
                        let name = match full_names.get(&origin) {
                            Some(name) => name.clone(),
                            None => resolve_name(&names, origin)?.0,
                        };
                        let path = normalize(&name)?;
                        Some((name, path))
                    })
                    .clone()?;
                Some(FunctionEntry {
                    name,
                    path,
                    merged: Vec::new(),
                    entry: code.entry,
                    end: code.end,
                })
            })
            .collect();
        inlined.sort_by(|a, b| (a.entry, &a.path, &a.name).cmp(&(b.entry, &b.path, &b.name)));
        inlined.dedup_by(|a, b| a.entry == b.entry && a.path == b.path);
        let inlined_by_last = by_last_segment(&inlined);
        Self {
            functions,
            by_address,
            ambiguous_entries,
            closure_shims,
            offsets,
            by_last,
            inlined,
            inlined_by_last,
            starts,
            fragments,
            skipped,
        }
    }

    /// Debug info left out of this index because it could not be parsed.
    pub(crate) fn skipped(&self) -> &[SkippedDebugInfo]
    {
        &self.skipped
    }

    /// Display name, normalized path (segments joined with `::`) and entry (file virtual
    /// address) of every concrete function whose name normalizes to a path, by entry.
    pub(crate) fn named(&self) -> impl Iterator<Item = (&str, String, u64)>
    {
        self.functions
            .iter()
            .map(|function| (function.name.as_str(), function.path.join("::"), function.entry))
    }

    /// Sorted, distinct entry addresses (file virtual addresses) of every indexed function.
    pub(crate) fn starts(&self) -> &[u64]
    {
        &self.starts
    }

    /// Every non-empty range (file virtual addresses) of every concrete function, named or
    /// not, sorted and distinct: one per part of a function split into hot and cold parts.
    pub(crate) fn fragments(&self) -> &[Range<u64>]
    {
        &self.fragments
    }

    /// The function whose entry range (the part holding its entry) contains `address` (a
    /// file virtual address), whether or not its name parses as a path; the one with the
    /// latest entry when ranges nest.
    fn containing(&self, address: u64) -> Option<&FunctionEntry>
    {
        let below = self.by_address.partition_point(|function| function.entry <= address);
        self.by_address[..below].iter().rev().find(|function| address < function.end)
    }

    /// The range (file virtual addresses) from the entry of the function that contains
    /// `address` in the same part. `None` in a cold part, which has no entry.
    pub(crate) fn entry_range(&self, address: u64) -> Option<Range<u64>>
    {
        self.containing(address).map(|function| function.entry..function.end)
    }

    fn name_at_entry(&self, address: u64) -> Option<&str>
    {
        if self.ambiguous_entries.contains(&address) {
            return None;
        }
        let start = self.by_address.partition_point(|function| function.entry < address);
        let function = self.by_address.get(start).filter(|function| function.entry == address)?;
        Some(&function.name)
    }

    /// Every function matching `query` (see the module documentation), sorted by entry.
    #[cfg(test)]
    fn lookup(&self, query: &str) -> Result<Vec<&FunctionEntry>, SourceLookupError>
    {
        self.lookup_inlined(query).map(|(matches, _)| matches)
    }

    /// As [`lookup`](Self::lookup), with whether the matches are inlined copies: the
    /// concrete functions when any matches `query`, else the inlined copies.
    fn lookup_inlined(&self, query: &str) -> Result<(Vec<&FunctionEntry>, bool), SourceLookupError>
    {
        match Self::lookup_in(&self.functions, &self.by_last, query) {
            Err(SourceLookupError::UnknownFunction { .. }) if !self.inlined.is_empty() => {
                Self::lookup_in(&self.inlined, &self.inlined_by_last, query).map(|matches| (matches, true))
            }
            found => found.map(|matches| (matches, false)),
        }
    }

    fn lookup_in<'a>(
        functions: &'a [FunctionEntry],
        by_last: &HashMap<String, Vec<usize>>,
        query: &str,
    ) -> Result<Vec<&'a FunctionEntry>, SourceLookupError>
    {
        let invalid = || SourceLookupError::InvalidFunctionName { query: query.to_owned() };
        let wanted = normalize(query).ok_or_else(invalid)?;
        let last = wanted.last().ok_or_else(invalid)?;
        let mut matches: Vec<&FunctionEntry> = by_last
            .get(last)
            .into_iter()
            .flatten()
            .map(|&at| &functions[at])
            .filter(|function| function.paths_ending_with(&wanted).next().is_some())
            .collect();
        if matches.is_empty() {
            return Err(SourceLookupError::UnknownFunction { query: query.to_owned() });
        }
        let paths: BTreeSet<&[String]> = matches
            .iter()
            .flat_map(|function| function.paths_ending_with(&wanted))
            .collect();
        if matches.len() > 1 && paths.len() > 1 {
            if !paths.contains(wanted.as_slice()) {
                return Err(SourceLookupError::AmbiguousFunction {
                    query: query.to_owned(),
                    candidates: paths.iter().map(|path| path.join("::")).collect(),
                });
            }
            matches.retain(|function| function.paths_ending_with(&wanted).any(|path| path == wanted));
        }
        matches.sort_by_key(|function| function.entry);
        Ok(matches)
    }
}

/// Positions in `functions` by the last segment of each path a query can match.
fn by_last_segment(functions: &[FunctionEntry]) -> HashMap<String, Vec<usize>>
{
    let mut by_last = HashMap::<String, Vec<usize>>::new();
    for (at, function) in functions.iter().enumerate() {
        // The last segments of merged functions differ from the one in debug info for
        // closures only.
        for last in function.paths_ending_with(&[]).filter_map(<[String]>::last) {
            let positions = by_last.entry(last.clone()).or_default();
            if positions.last() != Some(&at) {
                positions.push(at);
            }
        }
    }
    by_last
}

/// Load a unit as `gimli::Dwarf::unit` does, but without its line program (and without the
/// unit's `DW_AT_name` and `DW_AT_comp_dir`, which only the line program uses): the root
/// entry's `DW_AT_low_pc` and section bases, which addresses, strings and range lists of
/// its DIEs depend on, are read the same way.
pub(super) fn unit_without_lines(dwarf: &OwnedDwarf, header: UnitHeader<OwnedReader>) -> gimli::Result<Unit<OwnedReader>>
{
    let encoding = header.encoding();
    let mut unit = Unit {
        abbreviations: dwarf.abbreviations(&header)?,
        name: None,
        comp_dir: None,
        low_pc: 0,
        str_offsets_base: DebugStrOffsetsBase::default_for_encoding_and_file(encoding, dwarf.file_type),
        addr_base: DebugAddrBase(0),
        loclists_base: DebugLocListsBase::default_for_encoding_and_file(encoding, dwarf.file_type),
        rnglists_base: DebugRngListsBase::default_for_encoding_and_file(encoding, dwarf.file_type),
        line_program: None,
        dwo_id: match header.type_() {
            UnitType::Skeleton(dwo_id) | UnitType::SplitCompilation(dwo_id) => Some(dwo_id),
            _ => None,
        },
        header,
    };
    let mut low_pc = None;
    {
        let mut cursor = unit.header.entries(&unit.abbreviations);
        cursor.next_dfs()?;
        let root = cursor.current().ok_or(gimli::Error::MissingUnitDie)?;
        let mut attrs = root.attrs();
        while let Some(attr) = attrs.next()? {
            match (attr.name(), attr.value()) {
                (constants::DW_AT_low_pc, value) => low_pc = Some(value),
                (constants::DW_AT_str_offsets_base, AttributeValue::DebugStrOffsetsBase(base)) => {
                    unit.str_offsets_base = base;
                }
                (constants::DW_AT_addr_base | constants::DW_AT_GNU_addr_base, AttributeValue::DebugAddrBase(base)) => {
                    unit.addr_base = base;
                }
                (constants::DW_AT_loclists_base, AttributeValue::DebugLocListsBase(base)) => unit.loclists_base = base,
                (
                    constants::DW_AT_rnglists_base | constants::DW_AT_GNU_ranges_base,
                    AttributeValue::DebugRngListsBase(base),
                ) => unit.rnglists_base = base,
                _ => {}
            }
        }
    }
    if let Some(value) = low_pc
        && let Some(address) = safe_attr_address(dwarf, &unit, value)?
    {
        unit.low_pc = address;
    }
    Ok(unit)
}

/// Record one DIE: a subprogram's names in `names` and, when it has code and is not a
/// declaration, its offset and code in `concrete`; an inlined subroutine with code, its
/// abstract origin and code in `inlined`. Returns the name the DIE gives to the scope of
/// its children (`Some` for a namespace or a named type).
#[expect(clippy::too_many_arguments, reason = "one DIE's inputs and the three tables it adds to")]
fn index_die(
    dwarf: &OwnedDwarf,
    unit: &Unit<OwnedReader>,
    entry: &gimli::DebuggingInformationEntry<'_, '_, OwnedReader>,
    base: usize,
    scopes: &[Option<String>],
    names: &mut HashMap<usize, DieName>,
    concrete: &mut Vec<(usize, FunctionCode)>,
    inlined: &mut Vec<(usize, FunctionCode)>,
) -> gimli::Result<Option<String>>
{
    let tag = entry.tag();
    if tag == constants::DW_TAG_inlined_subroutine {
        if let Some(origin) = reference(entry, constants::DW_AT_abstract_origin, base)?
            && let Some(code) = function_code(dwarf, unit, entry)?
        {
            inlined.push((origin, code));
        }
        return Ok(None);
    }
    let scope_tag = matches!(
        tag,
        constants::DW_TAG_namespace
            | constants::DW_TAG_structure_type
            | constants::DW_TAG_enumeration_type
            | constants::DW_TAG_union_type
            | constants::DW_TAG_class_type
    );
    if !scope_tag && tag != constants::DW_TAG_subprogram {
        // Variables, parameters, members, base types and the like name nothing here.
        return Ok(None);
    }
    let own_name = match entry.attr_value(constants::DW_AT_name)? {
        Some(value) => Some(attr_string(dwarf, unit, value)?),
        None => None,
    };
    if tag == constants::DW_TAG_subprogram {
        let offset = base + entry.offset().0;
        let scope: Vec<&str> = scopes.iter().flatten().map(String::as_str).collect();
        let scoped = own_name.as_ref().map(|name| {
            let mut path = scope.join("::");
            if !path.is_empty() {
                path.push_str("::");
            }
            path.push_str(name);
            path
        });
        let linkage = match entry
            .attr_value(constants::DW_AT_linkage_name)?
            .or(entry.attr_value(constants::DW_AT_MIPS_linkage_name)?)
        {
            Some(value) => Some(attr_string(dwarf, unit, value)?),
            None => None,
        };
        let reference = referred(entry, base)?;
        let declaration = matches!(
            entry.attr_value(constants::DW_AT_declaration)?,
            Some(AttributeValue::Flag(true))
        );
        let code = if declaration {
            None
        } else {
            function_code(dwarf, unit, entry)?
        };
        names.insert(
            offset,
            DieName {
                linkage,
                scoped,
                reference,
            },
        );
        if let Some(code) = code {
            concrete.push((offset, code));
        }
    }
    Ok(scope_tag.then_some(own_name).flatten())
}

/// The name of subprogram `offset`: its own linkage name, demangled, or that of the DIE
/// it refers to; otherwise the first scoped `DW_AT_name` along the same chain. The flag says
/// whether it is the linkage name.
fn resolve_name(names: &HashMap<usize, DieName>, offset: usize) -> Option<(String, bool)>
{
    let mut scoped = None;
    let mut next = Some(offset);
    // A short bound guards against reference cycles in malformed DWARF.
    for _ in 0..8 {
        // The chain ends at a DIE without a reference, or at one that was not indexed (in a
        // skipped unit, for example); a name found on the way is still used.
        let Some(die) = next.and_then(|offset| names.get(&offset)) else {
            break;
        };
        if let Some(linkage) = &die.linkage {
            let name = rustc_demangle::try_demangle(linkage).map_or_else(|_| linkage.clone(), |name| format!("{name:#}"));
            return Some((name, true));
        }
        if scoped.is_none() {
            scoped.clone_from(&die.scoped);
        }
        next = die.reference;
    }
    scoped.map(|name| (name, false))
}

/// Give the functions at the positions of `short` in `functions` their path, from the
/// linker's `symbols`. Returns the names for inlined copies, by the entry that says which
/// function a copy is of: the one a function here refers to, when that is in its own unit
/// (one of `units`).
fn complete_names(
    functions: &mut [FunctionEntry],
    short: &[(usize, usize)],
    names: &HashMap<usize, DieName>,
    units: &[Range<usize>],
    symbols: &dyn LinkerNames,
) -> HashMap<usize, String>
{
    let mut origins = HashMap::<usize, Option<String>>::new();
    for &(at, offset) in short {
        let function = &mut functions[at];
        match complete(&function.name, &symbols.names_at(function.entry)) {
            Some(FullName::Known(name)) => name.display_name().clone_into(&mut function.name),
            Some(FullName::OneOf(paths)) => {
                function.merged = paths;
                continue;
            }
            None => continue,
        }
        function.path = normalize(&function.name).unwrap_or_default();
        let origin = names.get(&offset).and_then(|die| die.reference);
        if let Some(origin) = origin.filter(|origin| unit_with(units, offset).is_some_and(|unit| unit.contains(origin))) {
            origins
                .entry(origin)
                .and_modify(|known| {
                    known.take_if(|known| *known != function.name);
                })
                .or_insert_with(|| Some(function.name.clone()));
        }
    }
    origins
        .into_iter()
        .filter_map(|(origin, name)| Some((origin, name?)))
        .collect()
}

/// The one of `units`, sorted and disjoint, that contains `offset`.
fn unit_with(units: &[Range<usize>], offset: usize) -> Option<&Range<usize>>
{
    let below = units.partition_point(|unit| unit.start <= offset);
    units[..below].last().filter(|unit| unit.contains(&offset))
}

/// The scoped `DW_AT_name` of subprogram `offset`, its own or that of a DIE it refers to.
fn scoped_name(names: &HashMap<usize, DieName>, offset: usize) -> Option<&str>
{
    let mut next = Some(offset);
    // Bounded as `resolve_name` is.
    for _ in 0..8 {
        let die = names.get(&next?)?;
        if die.scoped.is_some() {
            return die.scoped.as_deref();
        }
        next = die.reference;
    }
    None
}

/// The entry that says more of the subprogram `entry`, by global `.debug_info` offset.
pub(super) fn referred(
    entry: &gimli::DebuggingInformationEntry<'_, '_, OwnedReader>,
    base: usize,
) -> gimli::Result<Option<usize>>
{
    Ok(
        reference(entry, constants::DW_AT_specification, base)?.or(reference(
            entry,
            constants::DW_AT_abstract_origin,
            base,
        )?),
    )
}

/// The global `.debug_info` offset an attribute refers to.
pub(super) fn reference(
    entry: &gimli::DebuggingInformationEntry<'_, '_, OwnedReader>,
    name: DwAt,
    base: usize,
) -> gimli::Result<Option<usize>>
{
    Ok(match entry.attr_value(name)? {
        Some(AttributeValue::UnitRef(offset)) => Some(base + offset.0),
        Some(AttributeValue::DebugInfoRef(offset)) => Some(offset.0),
        _ => None,
    })
}

/// The code of a DIE: entry, end and non-empty ranges. The entry is `DW_AT_low_pc`, else `DW_AT_entry_pc`,
/// else the start of the first listed non-empty range (not the lowest: with hot/cold
/// splitting the lowest range can be the cold part). `end` is the end of the non-empty
/// range that contains the entry; an attribute entry outside every such range is ignored.
/// `None` when the DIE has no non-empty range (or only ranges at address 0, left behind by
/// dead-stripped code).
pub(super) fn function_code(
    dwarf: &OwnedDwarf,
    unit: &Unit<OwnedReader>,
    entry: &gimli::DebuggingInformationEntry<'_, '_, OwnedReader>,
) -> gimli::Result<Option<FunctionCode>>
{
    let mut ranges = Vec::new();
    for range in checked_die_ranges(gimli::UnitRef::new(dwarf, unit), entry)? {
        if range.begin != 0 && range.begin < range.end {
            ranges.push(range);
        }
    }
    let Some(&first) = ranges.first() else {
        return Ok(None);
    };
    let code = |entry, end| FunctionCode {
        entry,
        end,
        ranges: ranges.iter().map(|range| range.begin..range.end).collect(),
    };
    let containing = |start: u64| {
        ranges
            .iter()
            .find(|range| range.begin <= start && start < range.end)
            .map(|range| code(start, range.end))
    };
    for name in [constants::DW_AT_low_pc, constants::DW_AT_entry_pc] {
        let Some(value) = entry.attr_value(name)? else {
            continue;
        };
        let start = match (safe_attr_address(dwarf, unit, value.clone())?, value.udata_value()) {
            (Some(address), _) => Some(address),
            // DWARF 5 allows a constant `DW_AT_entry_pc`: an offset from the beginning
            // address of the function.
            (None, Some(offset)) if name == constants::DW_AT_entry_pc => {
                Some(entry_base(dwarf, unit, entry, &ranges)?.wrapping_add(offset))
            }
            (None, _) => None,
        };
        // An attribute entry outside every non-empty range (an address of 0 left by
        // dead-stripped code, for example) is not trusted.
        if let Some(found) = start.and_then(containing) {
            return Ok(Some(found));
        }
    }
    Ok(Some(code(first.begin, first.end)))
}

/// The address a DWARF 5 constant `DW_AT_entry_pc` is relative to: the DIE's
/// `DW_AT_low_pc`, else the lowest start of its non-empty `ranges`.
fn entry_base(
    dwarf: &OwnedDwarf,
    unit: &Unit<OwnedReader>,
    entry: &gimli::DebuggingInformationEntry<'_, '_, OwnedReader>,
    ranges: &[gimli::Range],
) -> gimli::Result<u64>
{
    if let Some(value) = entry.attr_value(constants::DW_AT_low_pc)?
        && let Some(address) = safe_attr_address(dwarf, unit, value)?
    {
        return Ok(address);
    }
    Ok(ranges.iter().map(|range| range.begin).min().unwrap_or(0))
}

/// The first address after the prologue of the function at `[entry, end)` (see
/// [`FunctionAddress::after_prologue`]).
fn after_prologue(lines: &LineIndex, entry: u64, end: u64) -> u64
{
    let Some((sequence, at)) = lines.row_at(entry) else {
        return entry;
    };
    let entry_row = sequence.rows[at];
    // A function without a prologue (optimized leaf code) has `prologue_end` on its entry.
    if entry_row.address == entry && entry_row.prologue_end {
        return entry;
    }
    let entry_line = entry_row.line;
    let body = || {
        sequence.rows[at + 1..]
            .iter()
            .take_while(|row| row.address < end && !row.end_sequence)
            .filter(|row| row.address > entry)
    };
    body()
        .find(|row| row.prologue_end)
        .or_else(|| body().find(|row| row.line != 0 && row.line != entry_line))
        .map_or(entry, |row| row.address)
}

// ---- Name normalization ----
/// `name` normalized as a query is (see the module documentation), segments joined with
/// `::`: the spelling of [`FunctionAddress::path`] that matches the whole of `name`. `None`
/// for an empty or malformed name.
pub(crate) fn normalized_path(name: &str) -> Option<String>
{
    normalize(name).map(|path| path.join("::"))
}

/// Normalize a demangled function name or a query to path segments (see the module
/// documentation). `None` for an empty or malformed name: an empty segment, unbalanced
/// brackets, or nothing left after removing generic arguments.
pub(crate) fn normalize(name: &str) -> Option<Vec<String>>
{
    let mut path = Vec::new();
    for (at, segment) in split_top(name.trim())?.into_iter().enumerate() {
        let segment = segment.trim();
        if segment.is_empty() {
            return None;
        }
        if segment.starts_with('<') {
            if group_end(segment)? != segment.len() - 1 {
                return None;
            }
            if at == 0 {
                // `<Type>` or `<Type as Trait>`: match through the self type.
                let inner = segment.get(1..segment.len() - 1)?;
                let self_type = match find_top(inner, " as ") {
                    Some(split) => inner.get(..split)?,
                    None => inner,
                };
                path.extend(normalize_type(self_type)?);
            }
            // Elsewhere, a `<...>` segment is a turbofish generic argument list: dropped.
            continue;
        }
        let plain = strip_generics(segment)?;
        if plain.is_empty() {
            return None;
        }
        path.push(plain);
    }
    (!path.is_empty()).then_some(path)
}

/// Path segments of a self type: references, pointers and `dyn` dropped; a slice, array
/// or tuple kept as one segment.
fn normalize_type(mut ty: &str) -> Option<Vec<String>>
{
    loop {
        let trimmed = ty.trim_start();
        let stripped = ["&", "mut ", "*const ", "*mut ", "dyn "]
            .iter()
            .find_map(|prefix| trimmed.strip_prefix(prefix));
        match stripped {
            Some(rest) => ty = rest,
            None => {
                ty = trimmed.trim_end();
                break;
            }
        }
    }
    if ty.starts_with('[') || ty.starts_with('(') {
        return (!ty.is_empty()).then(|| vec![ty.to_owned()]);
    }
    normalize(ty)
}

/// Split on `::` outside `<>`, `()` and `[]`. `None` when the brackets do not balance.
pub(super) fn split_top(name: &str) -> Option<Vec<&str>>
{
    let mut parts = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    let bytes = name.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'<' | b'(' | b'[' => depth += 1,
            // `->` in a function type is not a closing bracket.
            b'>' if at > 0 && bytes[at - 1] == b'-' => {}
            b'>' | b')' | b']' => depth = depth.checked_sub(1)?,
            b':' if depth == 0 && bytes.get(at + 1) == Some(&b':') => {
                parts.push(name.get(start..at)?);
                at += 2;
                start = at;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    if depth != 0 {
        return None;
    }
    parts.push(name.get(start..)?);
    Some(parts)
}

/// Byte index of the bracket closing the one that opens `text`.
pub(crate) fn group_end(text: &str) -> Option<usize>
{
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    for (at, &byte) in bytes.iter().enumerate() {
        match byte {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' if at > 0 && bytes[at - 1] == b'-' => {}
            b'>' | b')' | b']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// Byte index of the first `needle` outside brackets.
pub(crate) fn find_top(text: &str, needle: &str) -> Option<usize>
{
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    for (at, &byte) in bytes.iter().enumerate() {
        match byte {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' if at > 0 && bytes[at - 1] == b'-' => {}
            b'>' | b')' | b']' => depth = depth.saturating_sub(1),
            _ if depth == 0 && text.get(at..).is_some_and(|tail| tail.starts_with(needle)) => return Some(at),
            _ => {}
        }
    }
    None
}

/// A segment with every `<...>` group removed (`Vec<T>` -> `Vec`). `None` when unbalanced.
pub(super) fn strip_generics(segment: &str) -> Option<String>
{
    let mut plain = String::new();
    let mut depth = 0_usize;
    let mut previous = '\0';
    for c in segment.chars() {
        match c {
            '<' => depth += 1,
            '>' if previous == '-' => {}
            '>' => depth = depth.checked_sub(1)?,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
        previous = c;
    }
    (depth == 0).then(|| plain.trim().to_owned())
}

fn attr_string(dwarf: &OwnedDwarf, unit: &Unit<OwnedReader>, value: AttributeValue<OwnedReader>) -> gimli::Result<String>
{
    Ok(super::frames::safe_attr_string(dwarf, unit, value)?
        .to_string_lossy()?
        .into_owned())
}

// ---- impl BinaryImage ----
impl BinaryImage
{
    /// Return the function name at an exact entry address when the DWARF names agree.
    pub(crate) fn function_name_at(&self, address: Address) -> Option<&str>
    {
        self.function_index().ok()?.name_at_entry(self.file_address(address)?)
    }

    /// The `.debug_info` offsets of the functions starting at `address`: more than one when the
    /// linker folded them.
    pub(crate) fn function_offsets_at(&self, address: Address) -> impl Iterator<Item = usize>
    {
        let found = self.file_address(address).zip(self.function_index().ok());
        found.into_iter().flat_map(|(entry, index)| {
            let start = index.offsets.partition_point(|&(other, _)| other < entry);
            let at_entry = index.offsets[start..].iter().take_while(move |&&(other, _)| other == entry);
            at_entry.map(|&(_, offset)| offset)
        })
    }

    /// The `.debug_info` offset of every concrete function.
    pub(crate) fn function_offsets(&self) -> impl Iterator<Item = usize>
    {
        let index = self.function_index().ok();
        index
            .into_iter()
            .flat_map(|index| index.offsets.iter().map(|&(_, offset)| offset))
    }

    /// The linker's mangled names of the functions starting at `address`.
    pub(crate) fn linker_names_at(&self, address: Address) -> Vec<String>
    {
        self.file_address(address)
            .zip(self.linker_names())
            .map_or_else(Vec::new, |(entry, names)| names.names_at(entry))
    }

    /// The `.debug_info` offsets of the functions starting at `address` that call a closure
    /// through `FnOnce`. Their type argument `Self` is the closure's.
    pub(crate) fn closure_shims_at(&self, address: Address) -> &[usize]
    {
        self.file_address(address)
            .zip(self.function_index().ok())
            .and_then(|(entry, index)| index.closure_shims.get(&entry))
            .map_or(&[], Vec::as_slice)
    }

    /// The image's function index, built on first use from every compilation unit that can
    /// be parsed. The result is cached, including a failure to load the DWARF sections (see
    /// the module documentation).
    pub(crate) fn function_index(&self) -> Result<&FunctionIndex, SourceLookupError>
    {
        self.function_index_cell()
            .get_or_init(|| {
                let dwarf = self
                    .dwarf()
                    .map_err(|error| SourceLookupError::DebugInfo(error.to_string()))?;
                let index = FunctionIndex::build(dwarf, self.linker_names());
                warn_skipped(self, "function", index.skipped());
                Ok(index)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Every function whose path matches `name`, with its entry and post-prologue
    /// addresses, sorted by entry.
    ///
    /// `name` is a Rust path, matched on `::` segment boundaries against the trailing
    /// segments of each function's normalized path: `my_crate::shapes::area`,
    /// `shapes::area` and `area` all match `fn area` in `mod shapes`, and `Counter::bump`
    /// matches the inherent method `<my_crate::Counter>::bump`. Generic arguments are
    /// ignored, so a generic function returns one entry per instantiation. A trait-impl
    /// method matches through its self type (`Counter::fmt` for
    /// `<my_crate::Counter as core::fmt::Display>::fmt`). When no function with code of its
    /// own matches, the inlined copies of functions that were only ever inlined are
    /// searched instead, one result per copy at its start
    /// ([`FunctionAddress::inlined`]). See the module documentation for the full rules.
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::InvalidFunctionName`] for an empty or malformed `name`,
    /// [`SourceLookupError::UnknownFunction`] when nothing matches,
    /// [`SourceLookupError::AmbiguousFunction`] when the matches have more than one
    /// distinct path and none of them equals the whole of `name`, and
    /// [`SourceLookupError::DebugInfo`] when the DWARF sections cannot be loaded. Units and
    /// entries that cannot be parsed are skipped rather than failing the lookup (see
    /// [`BinaryImage::skipped_debug_info`]).
    pub fn function_addresses(&self, name: &str) -> Result<Vec<FunctionAddress>, SourceLookupError>
    {
        let (matches, inlined) = self.function_index()?.lookup_inlined(name)?;
        let lines = self.line_index()?;
        Ok(matches
            .into_iter()
            .filter_map(|function| {
                if inlined {
                    self.inlined_address(function)
                } else {
                    self.function_address(lines, function)
                }
            })
            .collect())
    }

    /// Where every call of the function whose whole path is `path` gets to it, sorted: after the
    /// prologue of each function with code of its own, and at the start of each inlined copy.
    /// Unlike [`function_addresses`](Self::function_addresses), which leaves the copies out
    /// when there is a function with code.
    pub(crate) fn call_targets(&self, path: &str) -> Result<Vec<Address>, SourceLookupError>
    {
        let index = self.function_index()?;
        let lines = self.line_index()?;
        let wanted: Vec<&str> = path.split("::").collect();
        let last = wanted.last().copied().unwrap_or_default();
        let named = |functions: &[FunctionEntry], by_last: &HashMap<String, Vec<usize>>| -> Vec<(u64, u64)> {
            let positions = by_last.get(last).into_iter().flatten();
            let functions = positions.map(|&at| &functions[at]);
            functions
                .filter(|function| function.paths_ending_with(&[]).any(|path| path == wanted))
                .map(|function| (function.entry, function.end))
                .collect()
        };
        let own = named(&index.functions, &index.by_last);
        let own = own.into_iter().map(|(entry, end)| after_prologue(lines, entry, end));
        let inlined = named(&index.inlined, &index.inlined_by_last);
        let mut targets: Vec<Address> = own
            .chain(inlined.into_iter().map(|(entry, _)| entry))
            .filter_map(|address| self.runtime_address(address))
            .collect();
        targets.sort_unstable();
        targets.dedup();
        Ok(targets)
    }

    /// The function whose code holds `address`, found by address rather than by name, so
    /// trait-impl methods, closures and names shared by several functions are found too.
    ///
    /// Only the part of a function that holds its entry counts (for a function split into
    /// hot and cold parts, an address in the cold part finds nothing). When ranges nest,
    /// the function with the latest entry at or before `address` wins. Functions that were
    /// only ever inlined have no code of their own and are not found.
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::DebugInfo`] when the DWARF sections cannot be loaded.
    pub fn function_containing(&self, address: Address) -> Result<Option<FunctionAddress>, SourceLookupError>
    {
        let Some(file_address) = self.file_address(address) else {
            return Ok(None);
        };
        let lines = self.line_index()?;
        Ok(self
            .function_index()?
            .containing(file_address)
            .and_then(|function| self.function_address(lines, function)))
    }

    fn function_address(&self, lines: &LineIndex, function: &FunctionEntry) -> Option<FunctionAddress>
    {
        Some(FunctionAddress {
            name: function.name.clone(),
            path: function.path.join("::"),
            entry: self.runtime_address(function.entry)?,
            after_prologue: self.runtime_address(after_prologue(lines, function.entry, function.end))?,
            end: self.runtime_address(function.end - 1)? + 1,
            inlined: false,
        })
    }

    /// An inlined copy as a [`FunctionAddress`]: no prologue, so `after_prologue` is its start.
    fn inlined_address(&self, function: &FunctionEntry) -> Option<FunctionAddress>
    {
        let entry = self.runtime_address(function.entry)?;
        Some(FunctionAddress {
            name: function.name.clone(),
            path: function.path.join("::"),
            entry,
            after_prologue: entry,
            end: self.runtime_address(function.end - 1)? + 1,
            inlined: true,
        })
    }
}

// ---- Tests ----
#[cfg(test)]
mod tests
{
    use super::*;

    /// AC1 (issue #88, L4): a unit that does not parse is skipped; functions of the good
    /// unit are still found and the skip is recorded.
    #[test]
    fn a_corrupt_unit_does_not_hide_the_good_one()
    {
        let (dwarf, bad_offset) = super::super::lines::synthetic::corrupt_then_good();
        let index = FunctionIndex::build(&dwarf, None);
        let found = index.lookup("good_fn").expect("good_fn");
        assert_eq!(found.iter().map(|function| function.entry).collect::<Vec<_>>(), vec![0x2000]);
        assert!(matches!(
            index.lookup("bad_fn"),
            Err(SourceLookupError::UnknownFunction { .. })
        ));
        assert_eq!(index.skipped().len(), 1, "{:?}", index.skipped());
        assert_eq!(index.skipped()[0].unit_offset, Some(bad_offset));
    }

    /// AC3 (issue #88, L7): the hot range listed first is the entry even though the cold
    /// range listed after it is lower; `DW_AT_entry_pc` wins over the first range.
    #[test]
    fn split_function_entry_is_the_first_listed_range()
    {
        use super::super::lines::synthetic::{TestUnit, write};

        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.functions = vec![
            ("split", vec![(0x3000, 0x3040), (0x1000, 0x1010)], None),
            ("with_entry_pc", vec![(0x5000, 0x5010), (0x4000, 0x4020)], Some(0x4008)),
            // Dead-stripped ranges (at address 0) are ignored.
            ("stripped", vec![(0, 0x10), (0x6100, 0x6110)], None),
        ];
        let dwarf = write(&[unit]).load();
        let index = FunctionIndex::build(&dwarf, None);
        assert!(index.skipped().is_empty(), "{:?}", index.skipped());
        let found = |name| {
            let found = index.lookup(name).expect(name);
            assert_eq!(found.len(), 1, "{name}");
            (found[0].entry, found[0].end)
        };
        assert_eq!(found("split"), (0x3000, 0x3040));
        assert_eq!(found("with_entry_pc"), (0x4008, 0x4020));
        assert_eq!(found("stripped"), (0x6100, 0x6110));
        assert_eq!(index.starts(), &[0x3000, 0x4008, 0x6100]);
        assert_eq!(
            index.fragments(),
            &[0x1000..0x1010, 0x3000..0x3040, 0x4000..0x4020, 0x5000..0x5010, 0x6100..0x6110]
        );
    }

    /// Issue #93: a unit whose line-program header does not parse and whose `.debug_info`
    /// is sound still has its functions indexed; the line index skips the unit.
    #[test]
    fn a_bad_line_program_header_keeps_the_units_functions()
    {
        use super::super::lines::synthetic::{TestUnit, write};

        let mut bad = TestUnit::new("/w", "src/bad.rs");
        bad.rows = vec![(0x1000, 3), (0x1004, 4)];
        bad.end = 0x1010;
        bad.functions = vec![("in_bad_lines", vec![(0x1000, 0x1010)], None)];
        let mut good = TestUnit::new("/w", "src/good.rs");
        good.rows = vec![(0x2000, 7)];
        good.end = 0x2010;
        good.functions = vec![("in_good_lines", vec![(0x2000, 0x2010)], None)];
        let mut written = write(&[bad, good]);
        written.corrupt_line_header(0);
        let dwarf = written.load();

        let index = FunctionIndex::build(&dwarf, None);
        assert!(index.skipped().is_empty(), "{:?}", index.skipped());
        let found = index.lookup("in_bad_lines").expect("in_bad_lines");
        assert_eq!((found[0].entry, found[0].end), (0x1000, 0x1010));
        assert_eq!(index.lookup("in_good_lines").expect("in_good_lines")[0].entry, 0x2000);

        let lines = LineIndex::build(&dwarf, index.fragments(), &Default::default());
        assert_eq!(lines.skipped().len(), 1, "{:?}", lines.skipped());
        assert_eq!(lines.skipped()[0].unit_offset, Some(0));
        assert!(lines.skipped()[0].reason.starts_with("unit: "), "{:?}", lines.skipped());
    }

    /// One function's code, looked up by name: `(entry, end)`.
    fn code_of(index: &FunctionIndex, name: &str) -> (u64, u64)
    {
        let found = index.lookup(name).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(found.len(), 1, "{name}");
        (found[0].entry, found[0].end)
    }

    /// Issue #93: a DWARF 5 constant `DW_AT_entry_pc` is an offset from `DW_AT_low_pc`, or,
    /// without one, from the lowest start of the DIE's ranges (not the first listed).
    #[test]
    fn a_constant_entry_pc_is_relative_to_the_entry_base()
    {
        use gimli::write::{Address as WriteAddress, AttributeValue as Write};
        use gimli::{DW_AT_entry_pc, DW_AT_low_pc};

        use super::super::lines::synthetic::{TestUnit, write};

        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.functions = vec![
            // Lowest start 0x1000: 0x1000 + 0x2008 is in the hot part. Relative to the
            // first listed range it would be 0x5008, outside every range.
            ("from_ranges", vec![(0x3000, 0x3040), (0x1000, 0x1010)], None),
            // `DW_AT_low_pc` 0x5000 (outside the ranges, so not the entry itself):
            // 0x5000 + 0x2008 is in the hot part. Relative to the lowest start (0x6000) it
            // would be 0x8008, outside every range.
            ("from_low_pc", vec![(0x7000, 0x7020), (0x6000, 0x6010)], None),
        ];
        unit.attributes = vec![
            ("from_ranges", DW_AT_entry_pc, Write::Udata(0x2008)),
            ("from_low_pc", DW_AT_low_pc, Write::Address(WriteAddress::Constant(0x5000))),
            ("from_low_pc", DW_AT_entry_pc, Write::Udata(0x2008)),
        ];
        let dwarf = write(&[unit]).load();
        let index = FunctionIndex::build(&dwarf, None);
        assert!(index.skipped().is_empty(), "{:?}", index.skipped());
        assert_eq!(code_of(&index, "from_ranges"), (0x3008, 0x3040));
        assert_eq!(code_of(&index, "from_low_pc"), (0x7008, 0x7020));
    }

    /// Issue #93: a `DW_AT_low_pc` or `DW_AT_entry_pc` outside every non-empty range is not
    /// the entry: the next attribute is tried, then the first listed range is used.
    #[test]
    fn an_entry_outside_every_range_falls_back_to_the_first_range()
    {
        use gimli::DW_AT_low_pc;
        use gimli::write::{Address as WriteAddress, AttributeValue as Write};

        use super::super::lines::synthetic::{TestUnit, write};

        let address = |address| Write::Address(WriteAddress::Constant(address));
        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.functions = vec![
            ("bad_low_pc", vec![(0x8000, 0x8010), (0x7800, 0x7810)], None),
            ("bad_entry_pc", vec![(0x9000, 0x9010), (0x8800, 0x8810)], Some(0x9999)),
            ("bad_low_good_entry", vec![(0xa000, 0xa010), (0x9800, 0x9810)], Some(0x9808)),
        ];
        unit.attributes = vec![
            ("bad_low_pc", DW_AT_low_pc, address(0x8888)),
            ("bad_low_good_entry", DW_AT_low_pc, address(0x1)),
        ];
        let dwarf = write(&[unit]).load();
        let index = FunctionIndex::build(&dwarf, None);
        assert!(index.skipped().is_empty(), "{:?}", index.skipped());
        assert_eq!(code_of(&index, "bad_low_pc"), (0x8000, 0x8010));
        assert_eq!(code_of(&index, "bad_entry_pc"), (0x9000, 0x9010));
        assert_eq!(code_of(&index, "bad_low_good_entry"), (0x9808, 0x9810));
    }

    /// Issue #93: a DIE whose attributes cannot be read is skipped alone; the functions
    /// around it are indexed.
    #[test]
    fn an_unreadable_die_is_skipped_alone()
    {
        use gimli::write::AttributeValue as Write;
        use gimli::{DW_AT_name, DebugStrOffset};

        use super::super::lines::synthetic::{TestUnit, write};

        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.functions = vec![
            ("before", vec![(0x1000, 0x1010)], None),
            ("unreadable", vec![(0x2000, 0x2010)], None),
            ("after", vec![(0x3000, 0x3010)], None),
        ];
        // A string in a supplementary object file that is not there.
        unit.attributes = vec![("unreadable", DW_AT_name, Write::DebugStrRefSup(DebugStrOffset(0)))];
        let written = write(&[unit]);
        let dwarf = written.load();
        let index = FunctionIndex::build(&dwarf, None);
        assert_eq!(code_of(&index, "before"), (0x1000, 0x1010));
        assert_eq!(code_of(&index, "after"), (0x3000, 0x3010));
        assert!(matches!(
            index.lookup("unreadable"),
            Err(SourceLookupError::UnknownFunction { .. })
        ));
        assert_eq!(index.skipped().len(), 1, "{:?}", index.skipped());
        assert_eq!(index.skipped()[0].unit_offset, Some(0));
        // The reported DIE lies between its readable neighbours.
        let reason = &index.skipped()[0].reason;
        let die = reason
            .strip_prefix("DIE at .debug_info+0x")
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(hex, _)| usize::from_str_radix(hex, 16).ok())
            .unwrap_or_else(|| panic!("{reason:?}"));
        assert!(
            written.subprogram_offset("before") < die && die < written.subprogram_offset("after"),
            "{reason:?}"
        );
    }

    /// Issue #93: when the DIE tree cannot be walked past an entry, the functions before it
    /// are kept, the rest of the unit is skipped, and later units are indexed.
    #[test]
    fn an_unwalkable_die_tree_skips_the_rest_of_the_unit()
    {
        use super::super::lines::synthetic::{TestUnit, write};

        let mut first = TestUnit::new("/w", "src/lib.rs");
        first.functions = vec![
            ("before", vec![(0x1000, 0x1010)], None),
            ("broken", vec![(0x2000, 0x2010)], None),
            ("after", vec![(0x3000, 0x3010)], None),
        ];
        let mut second = TestUnit::new("/w", "src/other.rs");
        second.functions = vec![("next_unit", vec![(0x4000, 0x4010)], None)];
        let mut written = write(&[first, second]);
        let broken = written.subprogram_offset("broken");
        // An abbreviation code that is not in the table.
        written.corrupt_info(broken, 0x7f);
        let dwarf = written.load();
        let index = FunctionIndex::build(&dwarf, None);
        assert_eq!(code_of(&index, "before"), (0x1000, 0x1010));
        assert_eq!(code_of(&index, "next_unit"), (0x4000, 0x4010));
        for lost in ["broken", "after"] {
            assert!(
                matches!(index.lookup(lost), Err(SourceLookupError::UnknownFunction { .. })),
                "{lost}"
            );
        }
        assert_eq!(index.skipped().len(), 1, "{:?}", index.skipped());
        assert_eq!(index.skipped()[0].unit_offset, Some(0));
        assert!(index.skipped()[0].reason.starts_with("DIE tree: "), "{:?}", index.skipped());
    }

    /// Issue #93: a unit header that does not parse stops indexing, with a skip that has no
    /// unit offset, in both indexes; units before it are kept.
    #[test]
    fn an_unreadable_unit_header_stops_indexing()
    {
        use super::super::lines::synthetic::{TestUnit, write};

        let mut first = TestUnit::new("/w", "src/first.rs");
        first.rows = vec![(0x1000, 3)];
        first.end = 0x1010;
        first.functions = vec![("in_first", vec![(0x1000, 0x1010)], None)];
        let mut second = TestUnit::new("/w", "src/second.rs");
        second.rows = vec![(0x2000, 5)];
        second.end = 0x2010;
        second.functions = vec![("in_second", vec![(0x2000, 0x2010)], None)];
        let mut written = write(&[first, second]);
        written.corrupt_unit_header(1);
        let dwarf = written.load();

        let index = FunctionIndex::build(&dwarf, None);
        assert_eq!(code_of(&index, "in_first"), (0x1000, 0x1010));
        assert!(matches!(
            index.lookup("in_second"),
            Err(SourceLookupError::UnknownFunction { .. })
        ));
        let lines = LineIndex::build(&dwarf, index.fragments(), &Default::default());
        for skipped in [index.skipped(), lines.skipped()] {
            assert_eq!(skipped.len(), 1, "{skipped:?}");
            assert_eq!(skipped[0].unit_offset, None);
            assert!(skipped[0].reason.starts_with("unit header: "), "{skipped:?}");
        }
        // The same skip from both indexes is reported once.
        assert_eq!(
            super::super::lines::merge_skipped(lines.skipped(), index.skipped()),
            index.skipped()
        );
    }

    /// A function with no linkage name is named by its scoped `DW_AT_name`, also when the
    /// DIE it refers to was not indexed (it is in a skipped unit).
    #[test]
    fn a_name_without_linkage_survives_a_missing_reference()
    {
        let die = |scoped: Option<&str>, reference| DieName {
            linkage: None,
            scoped: scoped.map(str::to_owned),
            reference,
        };
        let names = HashMap::from([
            (0x10, die(Some("ns::plain"), None)),
            (0x20, die(Some("ns::dangling"), Some(0x999))),
            (0x30, die(None, Some(0x10))),
            (0x40, die(None, None)),
        ]);
        assert_eq!(resolve_name(&names, 0x10), Some(("ns::plain".to_owned(), false)));
        assert_eq!(resolve_name(&names, 0x20), Some(("ns::dangling".to_owned(), false)));
        assert_eq!(resolve_name(&names, 0x30), Some(("ns::plain".to_owned(), false)));
        assert_eq!(resolve_name(&names, 0x40), None);
        assert_eq!(resolve_name(&names, 0x50), None);
    }

    fn path(name: &str) -> Option<String>
    {
        normalize(name).map(|segments| segments.join("::"))
    }

    #[test]
    fn names_normalize_to_matchable_paths()
    {
        assert_eq!(
            path("krate::generic_identity::<u64>").as_deref(),
            Some("krate::generic_identity")
        );
        assert_eq!(path("<krate::Counter>::bump").as_deref(), Some("krate::Counter::bump"));
        assert_eq!(
            path("<krate::Counter as core::fmt::Display>::fmt").as_deref(),
            Some("krate::Counter::fmt")
        );
        assert_eq!(path("<alloc::vec::Vec<u8>>::push").as_deref(), Some("alloc::vec::Vec::push"));
        assert_eq!(
            path("<&mut krate::Counter as core::fmt::Debug>::fmt").as_deref(),
            Some("krate::Counter::fmt")
        );
        assert_eq!(path("<[u8] as core::fmt::Debug>::fmt").as_deref(), Some("[u8]::fmt"));
        assert_eq!(
            path("krate::apply::<fn() -> u8, u8>::{closure#0}").as_deref(),
            Some("krate::apply::{closure#0}")
        );
        assert_eq!(path("ns::Type<T>::method").as_deref(), Some("ns::Type::method"));
        assert_eq!(path("main").as_deref(), Some("main"));
        for bad in ["", "  ", "::area", "area::", "a::::b", "<a", "a<b", "a>b", "<a>x::b"] {
            assert_eq!(path(bad), None, "{bad:?}");
        }
    }

    /// Issue #120 (3): a function is found by address whatever its name looks like, and
    /// only through the part of its code that holds its entry.
    #[test]
    fn a_function_is_found_by_an_address_in_its_entry_part()
    {
        use super::super::lines::synthetic::{TestUnit, write};

        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.functions = vec![
            ("<my_crate::Counter as my_crate::Bump>::bump", vec![(0x1000, 0x1020)], None),
            ("my_crate::main::{{closure}}", vec![(0x1020, 0x1040)], None),
            ("split", vec![(0x3000, 0x3040), (0x2000, 0x2010)], None),
            ("<my_crate::Gate<'<'> as my_crate::Bump>::bump", vec![(0x4000, 0x4010)], None),
            (
                "<my_crate::Counter<u8> as my_crate::Bump>::bump",
                vec![(0x5000, 0x5010)],
                None,
            ),
            (
                "<my_crate::Counter<i8> as my_crate::Bump>::bump",
                vec![(0x5000, 0x5010)],
                None,
            ),
        ];
        let dwarf = write(&[unit]).load();
        let index = FunctionIndex::build(&dwarf, None);
        assert!(
            index.lookup("Gate::bump").is_err(),
            "a bracket in a const argument does not parse as a path"
        );
        let name = |address| index.containing(address).map(|function| function.name.as_str());
        assert_eq!(name(0x1000), Some("<my_crate::Counter as my_crate::Bump>::bump"));
        assert_eq!(name(0x101c), Some("<my_crate::Counter as my_crate::Bump>::bump"));
        assert_eq!(name(0x1020), Some("my_crate::main::{{closure}}"));
        assert_eq!(name(0x3010), Some("split"));
        assert_eq!(name(0x2004), None, "a cold part is not the entry part");
        assert_eq!(name(0x4008), Some("<my_crate::Gate<'<'> as my_crate::Bump>::bump"));
        assert_eq!(name(0x0fff), None);
        assert_eq!(name(0x1040), None);
        assert_eq!(index.name_at_entry(0x1000), name(0x1000));
        assert_eq!(index.name_at_entry(0x101c), None);
        assert_eq!(
            index.name_at_entry(0x5000),
            None,
            "folded methods have an ambiguous self type"
        );
    }

    #[test]
    fn lookup_matches_trailing_segments_and_prefers_an_exact_path()
    {
        let entry = |name: &str, entry| FunctionEntry {
            name: name.to_owned(),
            path: normalize(name).expect("valid"),
            merged: Vec::new(),
            entry,
            end: entry + 4,
        };
        let functions = vec![
            entry("main", 0x10),
            entry("krate::main", 0x20),
            entry("krate::id::<u64>", 0x40),
            entry("krate::id::<u32>", 0x30),
            entry("other::id", 0x50),
        ];
        let mut by_last = HashMap::<String, Vec<usize>>::new();
        for (at, function) in functions.iter().enumerate() {
            by_last
                .entry(function.path.last().expect("path").clone())
                .or_default()
                .push(at);
        }
        let index = FunctionIndex {
            functions,
            by_address: Vec::new(),
            ambiguous_entries: BTreeSet::new(),
            closure_shims: HashMap::new(),
            offsets: Vec::new(),
            by_last,
            inlined: Vec::new(),
            inlined_by_last: HashMap::new(),
            starts: Vec::new(),
            fragments: Vec::new(),
            skipped: Vec::new(),
        };
        let entries = |query| {
            index
                .lookup(query)
                .map(|found| found.iter().map(|function| function.entry).collect::<Vec<_>>())
        };
        assert_eq!(entries("main"), Ok(vec![0x10]));
        assert_eq!(entries("krate::main"), Ok(vec![0x20]));
        assert_eq!(entries("krate::id"), Ok(vec![0x30, 0x40]));
        assert_eq!(
            entries("id"),
            Err(SourceLookupError::AmbiguousFunction {
                query: "id".into(),
                candidates: vec!["krate::id".into(), "other::id".into()],
            })
        );
        assert_eq!(
            entries("rate::id"),
            Err(SourceLookupError::UnknownFunction {
                query: "rate::id".into()
            })
        );
        assert_eq!(
            entries(""),
            Err(SourceLookupError::InvalidFunctionName { query: String::new() })
        );
    }
}
