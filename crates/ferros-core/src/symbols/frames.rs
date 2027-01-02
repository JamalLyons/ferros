//! Resolve the compilation unit and its logical frames together. Function and inline
//! indexes are built only for units and subprograms reached by a lookup.
//!
//! # Map of this file
//!
//! - `---- AddressIndex ----`: nested ranges by address.
//! - `---- FrameIndex ----`: `MissingLines`, `FrameUnit`, `lookup`, `read_function`, and names:
//!   `symbol`, `full_name`, `inlined_full_name`, `function_name`, `linkage_name`.
//! - `---- Reading entries ----`: `read_aranges`, `unit_ranges`, `safe_unit`, `checked_die_ranges`,
//!   `die_ranges`, `walk_dies`, `find_variables`, `die_error`.
//! - `---- DwarfFrames ----`: `Functions`, `FunctionFrame`, `FunctionFrames`, `DwarfFrames`: one
//!   function's frames.
//! - `---- FrameUnit ----`: `CallSite`, `FrameLines`, `UnitLabel`, and one unit's functions, lines and
//!   label.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gimli::{AttributeValue, DebugInfoOffset, DwTag, Range, Reader as _, UnitOffset, UnitType};
use once_cell::sync::OnceCell;

use super::cache::SymbolFrame;
use super::demangle::make_symbol_name;
use super::full_names::{FullName, complete, lacks_paths};
use super::functions::{function_code, reference, referred, unit_without_lines};
use super::lines::{LineSequence, read_sequences, render_file};
use super::{OwnedDwarf, OwnedReader};
use crate::objfile::LinkerNames;
use crate::types::{FrameKind, FrameOrigin, SourceLocation, SymbolName, SymbolSource};

type Unit<'a> = gimli::UnitRef<'a, OwnedReader>;
type Die<'a, 'b> = gimli::DebuggingInformationEntry<'a, 'b, OwnedReader>;

// ---- AddressIndex ----
/// Store nested and overlapping ranges, ordered by end address. The suffix
/// minimum lets a lookup stop as soon as no later range can contain the PC.
struct AddressIndex<T>(Vec<(Range, T, u64)>);

impl<T> AddressIndex<T>
{
    fn new(entries: impl IntoIterator<Item = (Range, T)>) -> Self
    {
        let mut entries: Vec<_> = entries
            .into_iter()
            .filter(|(range, _)| range.begin < range.end)
            .map(|(range, value)| (range, value, 0))
            .collect();
        entries.sort_by_key(|(range, _, _)| range.end);
        let mut min_begin = u64::MAX;
        for (range, _, suffix_min) in entries.iter_mut().rev() {
            min_begin = min_begin.min(range.begin);
            *suffix_min = min_begin;
        }
        Self(entries)
    }

    fn covering(&self, pc: u64) -> impl Iterator<Item = &T>
    {
        let first = self.0.partition_point(|(range, _, _)| range.end <= pc);
        self.0[first..]
            .iter()
            .take_while(move |(_, _, suffix_min)| *suffix_min <= pc)
            .filter_map(move |(range, value, _)| (range.begin <= pc).then_some(value))
    }
}

// ---- FrameIndex ----
pub(crate) struct FrameIndex
{
    units: Vec<FrameUnit>,
    primary: AddressIndex<usize>,
    bounds: AddressIndex<usize>,
    /// Whether a unit was left out because it could not be read.
    skipped: bool,
}

/// Which units of an image have no line information, where the units themselves show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MissingLines
{
    /// Some were compiled by Cranelift, and lost their file or line table when linked: its
    /// object files do not relocate debug information the way the tool that links it expects
    /// (issue #1507).
    Cranelift,
    /// All the program's own: only crates that came compiled with the Rust toolchain have a
    /// unit.
    Program,
}

struct FrameUnit
{
    offset: DebugInfoOffset<usize>,
    unit: gimli::Unit<OwnedReader>,
    functions: OnceCell<Result<Functions, String>>,
    lines: OnceCell<FrameLines>,
    /// Whether an entry shows that the unit was built with variable information.
    variables: OnceCell<bool>,
    /// Whether the unit names functions without their paths.
    lacks_paths: OnceCell<bool>,
    /// The functions with code, by the `.debug_info` offset of the entry they refer to.
    copies: OnceCell<HashMap<usize, Vec<UnitOffset<usize>>>>,
}

impl FrameIndex
{
    pub(crate) fn build(dwarf: &OwnedDwarf) -> gimli::Result<Self>
    {
        let mut aranges = read_aranges(dwarf);
        let mut units = Vec::new();
        let mut primary = Vec::new();
        let mut fallback = Vec::new();
        let mut skipped = false;
        let mut headers = dwarf.units();
        while let Some(header) = headers.next()? {
            let Some(offset) = header.offset().as_debug_info_offset() else {
                continue;
            };
            let has_code = match header.type_() {
                UnitType::Type { .. } | UnitType::SplitType { .. } => continue,
                UnitType::Partial => false,
                _ => true,
            };
            let unit = match safe_unit(dwarf, header.clone()).or_else(|_| unit_without_lines(dwarf, header)) {
                Ok(unit) => unit,
                Err(error) => {
                    tracing::debug!(unit = offset.0, %error, "skipping unreadable frame unit");
                    skipped = true;
                    continue;
                }
            };
            let index = units.len();
            let record = FrameUnit {
                offset,
                unit,
                functions: OnceCell::new(),
                lines: OnceCell::new(),
                variables: OnceCell::new(),
                lacks_paths: OnceCell::new(),
                copies: OnceCell::new(),
            };
            if has_code {
                let (ranges, bounds) = unit_ranges(Unit::new(dwarf, &record.unit)).unwrap_or_else(|error| {
                    tracing::debug!(unit = offset.0, %error, "ignoring unreadable unit ranges");
                    (Vec::new(), None)
                });
                if !ranges.is_empty() {
                    primary.extend(ranges.into_iter().map(|range| (range, index)));
                } else if let Some(ranges) = aranges.remove(&offset) {
                    primary.extend(ranges.into_iter().map(|range| (range, index)));
                    // A producer may list only some of the CU's functions in aranges.
                    fallback.extend(bounds.map(|range| (range, index)));
                } else if let Some(range) = bounds {
                    primary.push((range, index));
                } else {
                    primary.extend(record.lines(dwarf).sequences.0.iter().map(|(range, _, _)| (*range, index)));
                }
            }
            units.push(record);
        }
        Ok(Self {
            units,
            primary: AddressIndex::new(primary),
            bounds: AddressIndex::new(fallback),
            skipped,
        })
    }

    /// Why a file or function of the program may have no line information here, as far as the
    /// units tell.
    pub(crate) fn missing_lines(&self, dwarf: &OwnedDwarf) -> Option<MissingLines>
    {
        let unusable = |record: &FrameUnit| {
            record.is_cranelift(dwarf) && (record.unit.name.is_none() || record.lines(dwarf).sequences.0.is_empty())
        };
        if self.units.iter().any(unusable) {
            return Some(MissingLines::Cranelift);
        }
        let toolchain_only = !self.skipped && !self.units.is_empty() && self.units.iter().all(FrameUnit::is_toolchain_crate);
        toolchain_only.then_some(MissingLines::Program)
    }

    /// Whether a Rust crate of the program itself says that it is optimized. `None` when none
    /// does and one does not say, could not be read, or there is none.
    pub(crate) fn says_own_code_optimized(&self, dwarf: &OwnedDwarf) -> Option<bool>
    {
        let own = self.units.iter().filter(|record| record.is_own_crate());
        let says: Vec<_> = own.map(|record| record.says_optimized(dwarf)).collect();
        if says.contains(&Some(true)) {
            return Some(true);
        }
        let all_say_no = !self.skipped && !says.is_empty() && !says.contains(&None);
        all_say_no.then_some(false)
    }

    /// Whether a Rust crate of the program itself has a unit, or may have one that is not
    /// recognized: Cranelift's units lose their names when linked.
    pub(crate) fn may_have_own_code(&self, dwarf: &OwnedDwarf) -> bool
    {
        let is_own = |record: &FrameUnit| record.is_own_crate() || record.is_cranelift(dwarf);
        self.skipped || self.units.iter().any(is_own)
    }

    /// The frames of the function whose code holds `pc`. `symbols` names the functions that
    /// the debug info names without a path (see `full_names`).
    pub(crate) fn lookup<'a>(
        &'a self,
        dwarf: &'a OwnedDwarf,
        symbols: Option<&dyn LinkerNames>,
        pc: u64,
    ) -> Result<Option<DwarfFrames<'a>>, String>
    {
        let mut first_error = None;
        for &index in self.primary.covering(pc).chain(self.bounds.covering(pc)) {
            let record = &self.units[index];
            let unit = Unit::new(dwarf, &record.unit);
            let functions = match record.functions(dwarf) {
                Ok(functions) => functions,
                Err(error) => {
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            let Some(&function) = functions.addresses.covering(pc).next() else {
                continue;
            };
            let (owner, frames) = &functions.entries[function];
            match frames.get_or_init(|| self.read_function(unit, *owner, symbols)) {
                Ok(frames) => {
                    return Ok(Some(DwarfFrames {
                        unit,
                        owner: *owner,
                        frames: frames.covering(pc),
                        record,
                        index: self,
                    }));
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(None), |error| Err(error.clone()))
    }

    fn read_function(
        &self,
        unit: Unit<'_>,
        owner: UnitOffset<usize>,
        symbols: Option<&dyn LinkerNames>,
    ) -> Result<FunctionFrames, String>
    {
        let mut frames = Vec::new();
        let mut children: Vec<Vec<_>> = Vec::new();
        let mut parents = Vec::<(isize, usize)>::new();
        let mut nested_function = None;
        walk_dies(unit, Some(owner), |offset, depth, tag| {
            let at_die = |error| die_error(unit, offset, error);
            while parents.last().is_some_and(|&(parent_depth, _)| depth <= parent_depth) {
                parents.pop();
            }
            if let Some(nested_depth) = nested_function {
                if depth > nested_depth {
                    return Ok(());
                }
                nested_function = None;
            }
            if tag == gimli::DW_TAG_subprogram && offset != owner {
                nested_function = Some(depth);
                return Ok(());
            }
            if offset == owner || tag == gimli::DW_TAG_inlined_subroutine {
                let die = unit.entry(offset).map_err(at_die)?;
                let index = frames.len();
                let call_site = if let Some(&(_, parent)) = parents.last() {
                    children[parent].extend(preferred_ranges(unit, &die).map_err(at_die)?.map(|range| (range, index)));
                    CallSite::read(unit, &die).map_err(at_die)?
                } else {
                    None
                };
                frames.push(FunctionFrame {
                    offset,
                    symbol: self.symbol(unit, &die, symbols)?,
                    call_site,
                });
                children.push(Vec::new());
                parents.push((depth, index));
            }
            Ok(())
        })?;
        Ok(FunctionFrames {
            frames,
            children: children.into_iter().map(AddressIndex::new).collect(),
        })
    }

    /// The name of the function or inlined call `die`.
    fn symbol(
        &self,
        unit: Unit<'_>,
        die: &Die<'_, '_>,
        symbols: Option<&dyn LinkerNames>,
    ) -> Result<Option<SymbolName>, String>
    {
        let (name, linkage) = self.function_name(unit, die)?;
        let full = match symbols {
            Some(symbols) if !linkage && die.tag() == gimli::DW_TAG_inlined_subroutine => {
                self.inlined_full_name(unit, die, symbols)
            }
            Some(symbols) if !linkage => self.full_name(unit, die, symbols),
            _ => None,
        };
        Ok(full.or_else(|| name.map(|name| make_symbol_name(name, SymbolSource::DebugInfo))))
    }

    /// The name with its path of the function `die`, which has code, when the debug info has it
    /// without and the symbol at its entry is certain.
    fn full_name(&self, unit: Unit<'_>, die: &Die<'_, '_>, symbols: &dyn LinkerNames) -> Option<SymbolName>
    {
        if !self.unit_at(unit.header.offset().as_debug_info_offset()?)?.lacks_paths() {
            return None;
        }
        let (Some(short), false) = self.function_name(unit, die).ok()? else {
            return None;
        };
        let entry = function_code(unit.dwarf, unit.unit, die).ok()??.entry;
        match complete(&short, &symbols.names_at(entry))? {
            FullName::Known(name) => Some(name),
            FullName::OneOf(_) => None,
        }
    }

    /// [`Self::full_name`] of the function that the inlined call `die` is a copy of: what the
    /// functions with code of the same origin, in the origin's unit, agree on.
    fn inlined_full_name(&self, unit: Unit<'_>, die: &Die<'_, '_>, symbols: &dyn LinkerNames) -> Option<SymbolName>
    {
        let base = unit.header.offset().as_debug_info_offset()?.0;
        let origin = reference(die, gimli::DW_AT_abstract_origin, base).ok()??;
        let record = self.unit_at(DebugInfoOffset(origin))?;
        if !record.lacks_paths() {
            return None;
        }
        let unit = Unit::new(unit.dwarf, &record.unit);
        let mut names = record
            .copies(unit.dwarf)
            .get(&origin)?
            .iter()
            .filter_map(|&offset| self.full_name(unit, &unit.entry(offset).ok()?, symbols));
        let name = names.next()?;
        names.all(|other| other.display_name() == name.display_name()).then_some(name)
    }

    /// The function's name, and whether it is the linkage name.
    fn function_name(&self, unit: Unit<'_>, entry: &Die<'_, '_>) -> Result<(Option<String>, bool), String>
    {
        let mut source_name = None;
        match self.linkage_name(unit, entry, &mut source_name, 16) {
            Ok(Some(linkage)) => Ok((Some(linkage), true)),
            // A readable source name is still usable if inheritance is corrupt.
            Ok(None) => Ok((source_name, false)),
            Err(_) if source_name.is_some() => Ok((source_name, false)),
            Err(error) => Err(error),
        }
    }

    fn linkage_name(
        &self,
        unit: Unit<'_>,
        entry: &Die<'_, '_>,
        source_name: &mut Option<String>,
        remaining: usize,
    ) -> Result<Option<String>, String>
    {
        if remaining == 0 {
            return Ok(None);
        }
        let at_die = |error| die_error(unit, entry.offset(), error);
        let read_name = |name| -> Result<Option<String>, String> {
            let Some(raw) = entry
                .attr_value(name)
                .map_err(at_die)?
                .and_then(|attr| safe_attr_string(unit.dwarf, unit.unit, attr).ok())
            else {
                return Ok(None);
            };
            Ok(Some(raw.to_string_lossy().map_err(at_die)?.into_owned()))
        };
        for name in [gimli::DW_AT_linkage_name, gimli::DW_AT_MIPS_linkage_name] {
            if let Some(linkage) = read_name(name)? {
                return Ok(Some(linkage));
            }
        }
        if source_name.is_none() {
            *source_name = read_name(gimli::DW_AT_name)?;
        }

        let mut first_error = None;
        for attribute in [gimli::DW_AT_abstract_origin, gimli::DW_AT_specification] {
            let reference = entry.attr_value(attribute).map_err(at_die)?;
            let Some((target, offset)) = reference.and_then(|reference| self.referenced_die(unit, reference)) else {
                continue;
            };
            let linkage = target
                .entry(offset)
                .map_err(|error| die_error(target, offset, error))
                .and_then(|origin| self.linkage_name(target, &origin, source_name, remaining - 1));
            match linkage {
                Ok(Some(linkage)) => return Ok(Some(linkage)),
                Ok(None) => (),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(None), Err)
    }

    /// The unit that holds the entry at `offset`.
    fn unit_at(&self, offset: DebugInfoOffset<usize>) -> Option<&FrameUnit>
    {
        let end = self.units.partition_point(|record| record.offset <= offset);
        self.units.get(end.checked_sub(1)?)
    }

    /// Whether the build that made `record` recorded variables. rustc splits a crate into
    /// several units, and one whose functions have no variables looks the same with and
    /// without variable information, so any unit of the crate can show it. Only a crate in
    /// which no function has a parameter, a local or a result is taken for one built without.
    fn records_variables(&self, dwarf: &OwnedDwarf, record: &FrameUnit) -> bool
    {
        record.shows_variables(dwarf)
            || record.rust_crate().is_some_and(|(root, _)| {
                self.units.iter().any(|other| {
                    other.rust_crate().is_some_and(|(other_root, _)| other_root == root)
                        && other.unit.comp_dir == record.unit.comp_dir
                        && other.shows_variables(dwarf)
                })
            })
    }

    fn referenced_die<'a>(
        &'a self,
        unit: Unit<'a>,
        reference: AttributeValue<OwnedReader>,
    ) -> Option<(Unit<'a>, UnitOffset<usize>)>
    {
        match reference {
            AttributeValue::UnitRef(offset) => Some((unit, offset)),
            AttributeValue::DebugInfoRef(offset) => {
                let record = self.unit_at(offset)?;
                let offset = offset.to_unit_offset(&record.unit.header)?;
                Some((Unit::new(unit.dwarf, &record.unit), offset))
            }
            _ => None,
        }
    }
}

// ---- Reading entries ----
fn read_aranges(dwarf: &OwnedDwarf) -> HashMap<DebugInfoOffset<usize>, Vec<Range>>
{
    let mut by_unit = HashMap::<_, Vec<_>>::new();
    let mut headers = dwarf.debug_aranges.headers();
    while let Ok(Some(header)) = headers.next() {
        let mut entries = header.entries();
        while let Some(entry) = entries.next().transpose() {
            if let Ok(entry) = entry
                && entry.length() != 0
            {
                by_unit.entry(header.debug_info_offset()).or_default().push(entry.range());
            }
        }
    }
    by_unit
}

fn unit_ranges(unit: Unit<'_>) -> gimli::Result<(Vec<Range>, Option<Range>)>
{
    let mut entries = unit.entries();
    let (_, root) = entries.next_dfs()?.ok_or(gimli::Error::MissingUnitDie)?;
    die_ranges(unit, root)
}

fn preferred_ranges(unit: Unit<'_>, die: &Die<'_, '_>) -> gimli::Result<impl Iterator<Item = Range> + use<>>
{
    let (ranges, bounds) = die_ranges(unit, die)?;
    Ok(ranges.into_iter().chain(bounds))
}

/// The first answer `find` gives for the `DW_AT_producer` text of a unit, in unit order.
/// Reads only each unit's root entry; a unit that cannot be read is skipped.
pub(crate) fn find_producer<T>(dwarf: &OwnedDwarf, mut find: impl FnMut(&str) -> Option<T>) -> Option<T>
{
    let mut headers = dwarf.units();
    while let Ok(Some(header)) = headers.next() {
        let found = root_producer(dwarf, header).ok().flatten();
        if let Some(found) = found.and_then(|producer| find(&producer.to_string_lossy().ok()?)) {
            return Some(found);
        }
    }
    None
}

fn root_producer(dwarf: &OwnedDwarf, header: gimli::UnitHeader<OwnedReader>) -> gimli::Result<Option<OwnedReader>>
{
    let abbrevs = dwarf.abbreviations(&header)?;
    let mut entries = header.entries(&abbrevs);
    let Some((_, root)) = entries.next_dfs()? else {
        return Ok(None);
    };
    match root.attr_value(gimli::DW_AT_producer)? {
        None => Ok(None),
        // These need nothing of the unit, whose line program header is then not parsed.
        Some(AttributeValue::String(text)) => Ok(Some(text)),
        Some(AttributeValue::DebugStrRef(offset)) => dwarf.debug_str.get_str(offset).map(Some),
        Some(value) => {
            let unit = safe_unit(dwarf, header.clone())?;
            safe_attr_string(dwarf, &unit, value).map(Some)
        }
    }
}

/// Guard against `gimli::Unit::new` overflowing `index * address_size` inside
/// `DebugAddr::get_address` when a compilation unit root DIE carries a `DW_FORM_addrx*`
/// attribute with an overflowing index.
pub(crate) fn safe_unit(
    dwarf: &OwnedDwarf,
    header: gimli::UnitHeader<OwnedReader>,
) -> gimli::Result<gimli::Unit<OwnedReader>>
{
    // Parse the abbreviation table once and hand it to the unit, rather than letting
    // `Dwarf::unit` look it up again (a reparse whenever the cache does not hold it).
    let abbrevs = dwarf.abbreviations(&header)?;
    let mut cursor = header.entries(&abbrevs);
    if cursor.next_dfs()?.is_some()
        && let Some(root) = cursor.current()
    {
        let addr_size = usize::from(header.address_size());
        let word_size = usize::from(header.format().word_size());
        let mut attrs = root.attrs();
        while let Some(attr) = attrs.next()? {
            match attr.value() {
                AttributeValue::DebugAddrIndex(index) if addr_size == 0 || index.0.checked_mul(addr_size).is_none() => {
                    return Err(gimli::Error::UnsupportedOffset);
                }
                AttributeValue::DebugStrOffsetsIndex(index) if index.0.checked_mul(word_size).is_none() => {
                    return Err(gimli::Error::UnsupportedOffset);
                }
                _ => {}
            }
        }
    }
    gimli::Unit::new_with_abbreviations(dwarf, header, abbrevs)
}

/// Guard against `gimli::DebugStrOffsets::get_str_offset` overflowing `index * word_size`
/// on `DW_FORM_strx*` attributes in malformed DWARF.
pub(crate) fn safe_attr_string(
    dwarf: &OwnedDwarf,
    unit: &gimli::Unit<OwnedReader>,
    attr: AttributeValue<OwnedReader>,
) -> gimli::Result<OwnedReader>
{
    if let AttributeValue::DebugStrOffsetsIndex(index) = attr
        && index.0.checked_mul(usize::from(unit.encoding().format.word_size())).is_none()
    {
        return Err(gimli::Error::UnsupportedOffset);
    }
    dwarf.attr_string(unit, attr)
}

/// Guard against `gimli::DebugAddr::get_address` overflowing `index * address_size` on
/// malformed DWARF.
pub(crate) fn safe_address(
    dwarf: &OwnedDwarf,
    unit: &gimli::Unit<OwnedReader>,
    index: gimli::DebugAddrIndex<usize>,
) -> gimli::Result<u64>
{
    let addr_size = usize::from(unit.encoding().address_size);
    if addr_size == 0 || index.0.checked_mul(addr_size).is_none() {
        return Err(gimli::Error::UnsupportedOffset);
    }
    dwarf.address(unit, index)
}

/// Guard against `gimli::Dwarf::attr_address` overflowing `index * address_size` on
/// `DW_FORM_addrx*` attributes in malformed DWARF.
pub(crate) fn safe_attr_address(
    dwarf: &OwnedDwarf,
    unit: &gimli::Unit<OwnedReader>,
    attr: AttributeValue<OwnedReader>,
) -> gimli::Result<Option<u64>>
{
    if let AttributeValue::DebugAddrIndex(index) = attr {
        return safe_address(dwarf, unit, index).map(Some);
    }
    dwarf.attr_address(unit, attr)
}

/// Like `gimli::Dwarf::die_ranges`, but uses `checked_add` for `DW_AT_low_pc + DW_AT_high_pc`
/// and guards against overflowing `DW_FORM_addrx` / `DW_FORM_rnglistx` indices.
pub(crate) fn checked_die_ranges(unit: Unit<'_>, die: &Die<'_, '_>) -> gimli::Result<Vec<Range>>
{
    let mut low_pc = None;
    let mut high_pc = None;
    let mut size = None;
    let mut attrs = die.attrs();
    while let Some(attr) = attrs.next()? {
        match attr.name() {
            gimli::DW_AT_low_pc => {
                low_pc = Some(
                    safe_attr_address(unit.dwarf, unit.unit, attr.value())?.ok_or(gimli::Error::UnsupportedAttributeForm)?,
                );
            }
            gimli::DW_AT_high_pc => match attr.value() {
                AttributeValue::Udata(val) => size = Some(val),
                value => {
                    high_pc = Some(
                        safe_attr_address(unit.dwarf, unit.unit, value)?.ok_or(gimli::Error::UnsupportedAttributeForm)?,
                    );
                }
            },
            gimli::DW_AT_ranges => {
                if let AttributeValue::DebugRngListsIndex(index) = attr.value()
                    && index.0.checked_mul(usize::from(unit.encoding().format.word_size())).is_none()
                {
                    return Err(gimli::Error::UnsupportedOffset);
                }
                if let Some(mut iter) = unit.attr_ranges(attr.value())? {
                    let mut ranges = Vec::new();
                    while let Some(range) = iter.next()? {
                        ranges.push(range);
                    }
                    return Ok(ranges);
                }
            }
            _ => {}
        }
    }
    let range = low_pc.and_then(|begin| {
        let end = match size {
            Some(size) => begin.checked_add(size),
            None => high_pc,
        };
        end.map(|end| Range { begin, end })
    });
    Ok(range.into_iter().collect())
}

/// Read a range list or bounds. A low PC may just supply the range-list base.
/// Checked addition skips tombstones with an overflowing size.
fn die_ranges(unit: Unit<'_>, die: &Die<'_, '_>) -> gimli::Result<(Vec<Range>, Option<Range>)>
{
    if let Some(attr) = die.attr_value(gimli::DW_AT_ranges)? {
        if let AttributeValue::DebugRngListsIndex(index) = attr
            && index.0.checked_mul(usize::from(unit.encoding().format.word_size())).is_none()
        {
            return Err(gimli::Error::UnsupportedOffset);
        }
        if let Some(mut iter) = unit.attr_ranges(attr)? {
            let mut ranges = Vec::new();
            while let Some(range) = iter.next()? {
                if range.begin < range.end {
                    ranges.push(range);
                }
            }
            return Ok((ranges, None));
        }
    }
    let bounds = match (die.attr_value(gimli::DW_AT_low_pc)?, die.attr_value(gimli::DW_AT_high_pc)?) {
        (Some(low), Some(high)) => {
            if let Some(begin) = safe_attr_address(unit.dwarf, unit.unit, low)? {
                let end = match high {
                    AttributeValue::Udata(size) => begin.checked_add(size),
                    address => safe_attr_address(unit.dwarf, unit.unit, address)?,
                };
                end.filter(|&end| begin < end).map(|end| Range { begin, end })
            } else {
                None
            }
        }
        _ => None,
    };
    Ok((Vec::new(), bounds))
}

fn walk_dies(
    unit: Unit<'_>,
    start: Option<UnitOffset<usize>>,
    mut visit: impl FnMut(UnitOffset<usize>, isize, DwTag) -> Result<(), String>,
) -> Result<(), String>
{
    let mut entries = unit.entries_raw(start).map_err(|error| match start {
        Some(offset) => die_error(unit, offset, error),
        None => error.to_string(),
    })?;
    let root_depth = entries.next_depth();
    while !entries.is_empty() {
        let offset = entries.next_offset();
        let depth = entries.next_depth();
        if start.is_some() && start != Some(offset) && depth <= root_depth {
            break;
        }
        let at_die = |error| die_error(unit, offset, error);
        if let Some(abbrev) = entries.read_abbreviation().map_err(at_die)? {
            visit(offset, depth, abbrev.tag())?;
            entries.skip_attributes(abbrev.attributes()).map_err(at_die)?;
        }
    }
    Ok(())
}

/// Whether a function of `unit` has a variable, a parameter or one of `attributes`
/// ([`FrameUnit::shows_variables`]).
fn find_variables(unit: Unit<'_>, attributes: &[gimli::DwAt]) -> gimli::Result<bool>
{
    let mut entries = unit.entries_raw(None)?;
    // The depth of the function, and of the subtree in it that is not evidence.
    let mut function = None;
    let mut skipped = None;
    while !entries.is_empty() {
        let depth = entries.next_depth();
        let Some(abbrev) = entries.read_abbreviation()? else {
            continue;
        };
        function = function.filter(|&outer| depth > outer);
        skipped = skipped.filter(|&outer| depth > outer);
        match abbrev.tag() {
            _ if skipped.is_some() => {}
            gimli::DW_TAG_subprogram => {
                if abbrev
                    .attributes()
                    .iter()
                    .any(|attribute| attributes.contains(&attribute.name()))
                {
                    return Ok(true);
                }
                function = function.or(Some(depth));
            }
            gimli::DW_TAG_inlined_subroutine | gimli::DW_TAG_subroutine_type => skipped = Some(depth),
            gimli::DW_TAG_variable | gimli::DW_TAG_formal_parameter | gimli::DW_TAG_template_type_parameter
                if function.is_some() =>
            {
                return Ok(true);
            }
            _ => {}
        }
        entries.skip_attributes(abbrev.attributes())?;
    }
    Ok(false)
}

pub(crate) fn die_error(unit: Unit<'_>, offset: UnitOffset<usize>, error: impl std::fmt::Display) -> String
{
    let base = unit.header.offset().as_debug_info_offset().map_or(0, |offset| offset.0);
    format!("unit at .debug_info+{base:#x}, DIE at unit offset {:#x}: {error}", offset.0)
}

// ---- DwarfFrames ----
type FunctionEntry = (UnitOffset<usize>, OnceCell<Result<FunctionFrames, String>>);

struct Functions
{
    entries: Vec<FunctionEntry>,
    addresses: AddressIndex<usize>,
}

impl Functions
{
    fn read(unit: Unit<'_>) -> Result<Self, String>
    {
        let mut entries = Vec::new();
        let mut addresses = Vec::new();
        walk_dies(unit, None, |offset, _, tag| {
            if tag == gimli::DW_TAG_subprogram {
                let at_die = |error| die_error(unit, offset, error);
                let entry = unit.entry(offset).map_err(at_die)?;
                let mut ranges = preferred_ranges(unit, &entry).map_err(at_die)?.peekable();
                if ranges.peek().is_some() {
                    let index = entries.len();
                    entries.push((offset, OnceCell::new()));
                    addresses.extend(ranges.map(|range| (range, index)));
                }
            }
            Ok(())
        })?;
        Ok(Self {
            entries,
            addresses: AddressIndex::new(addresses),
        })
    }
}

struct FunctionFrame
{
    offset: UnitOffset<usize>,
    /// Demangled once when the subprogram's frames are indexed, not on every lookup.
    symbol: Option<SymbolName>,
    call_site: Option<CallSite>,
}

struct FunctionFrames
{
    frames: Vec<FunctionFrame>,
    children: Vec<AddressIndex<usize>>,
}

impl FunctionFrames
{
    fn covering(&self, pc: u64) -> Vec<&FunctionFrame>
    {
        let mut index = 0;
        let mut frames = vec![&self.frames[index]];
        while let Some(&child) = self.children[index].covering(pc).next() {
            index = child;
            frames.push(&self.frames[index]);
        }
        frames
    }
}

/// The physical owner and the outermost-to-innermost DIEs selected from that unit.
pub(crate) struct DwarfFrames<'a>
{
    pub(crate) unit: Unit<'a>,
    pub(crate) owner: UnitOffset<usize>,
    frames: Vec<&'a FunctionFrame>,
    record: &'a FrameUnit,
    index: &'a FrameIndex,
}

impl DwarfFrames<'_>
{
    pub(crate) fn scope(&self, kind: FrameKind) -> Option<UnitOffset<usize>>
    {
        let named = self.frames.iter().filter(|frame| frame.symbol.is_some());
        match kind {
            // The outermost named entry appears as physical, even if its DIE is inline.
            FrameKind::Physical => Some(named.map(|frame| frame.offset).next().unwrap_or(self.owner)),
            FrameKind::Inlined { depth, .. } => named.rev().nth(usize::from(depth)).map(|frame| frame.offset),
        }
    }

    /// Section-relative `.debug_info` offset of the scope DIE for `kind`, if present.
    pub(crate) fn scope_debug_info_offset(&self, kind: FrameKind) -> Option<u64>
    {
        let offset = self.scope(kind)?;
        offset.to_debug_info_offset(&self.unit.header).map(|offset| offset.0 as u64)
    }

    /// Whether the unit says that it is optimized. `None` for one that does not say either way:
    /// Cranelift never does.
    pub(crate) fn says_optimized(&self) -> Option<bool>
    {
        self.record.says_optimized(self.unit.dwarf)
    }

    /// Whether the scope DIE at the `.debug_info` offset `scope` is one of the frames.
    pub(crate) fn has_scope(&self, scope: u64) -> bool
    {
        self.frames.iter().any(|frame| {
            let offset = frame.offset.to_debug_info_offset(&self.unit.header);
            offset.is_some_and(|offset| offset.0 as u64 == scope)
        })
    }

    /// The unit that declares the function of `kind`, when it was built without variable
    /// information. An inlined function is declared by its own unit, which after link-time
    /// optimization need not be the one of the code it is inlined into.
    pub(crate) fn without_variables(&self, kind: FrameKind) -> Option<UnitLabel>
    {
        let scope = self.scope(kind)?;
        let origin = self
            .unit
            .entry(scope)
            .and_then(|entry| entry.attr_value(gimli::DW_AT_abstract_origin));
        let record = match origin {
            Ok(Some(AttributeValue::DebugInfoRef(offset))) => self.index.unit_at(offset)?,
            Ok(_) => self.record,
            Err(_) => return None,
        };
        (!self.index.records_variables(self.unit.dwarf, record)).then(|| record.label())
    }

    pub(super) fn symbols(&self, pc: u64) -> Vec<SymbolFrame>
    {
        let lines = self.record.lines(self.unit.dwarf);
        let mut location = lines.at(pc);
        self.frames
            .iter()
            .rev()
            .filter_map(|frame| {
                let current = location.take();
                location = frame.call_site.as_ref().and_then(|call| lines.location(call));
                Some(SymbolFrame {
                    symbol: frame.symbol.clone()?,
                    location: current,
                    parameters: Vec::new(),
                })
            })
            .collect()
    }
}

// ---- FrameUnit ----
struct CallSite
{
    file: u64,
    line: Option<u32>,
    column: Option<u32>,
}

impl CallSite
{
    fn read(unit: Unit<'_>, entry: &Die<'_, '_>) -> gimli::Result<Option<Self>>
    {
        let Some(AttributeValue::FileIndex(file)) = entry.attr_value(gimli::DW_AT_call_file)? else {
            return Ok(None);
        };
        if file == 0 && unit.header.version() < 5 {
            return Ok(None);
        }
        let number = |attribute| -> gimli::Result<Option<u32>> {
            Ok(entry
                .attr(attribute)?
                .and_then(|attr| attr.udata_value())
                .and_then(|value| u32::try_from(value).ok())
                .filter(|&value| value != 0))
        };
        Ok(Some(Self {
            file,
            line: number(gimli::DW_AT_call_line)?,
            column: number(gimli::DW_AT_call_column)?,
        }))
    }
}

struct FrameLines
{
    files: Vec<Option<String>>,
    sequences: AddressIndex<LineSequence>,
}

/// What to call a unit built without variable information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnitLabel
{
    /// A crate built with the program.
    Crate
    {
        /// Its name, when the unit's name has it.
        name: Option<String>,
        /// Its root source file, with the directory it was compiled in when relative.
        root: PathBuf,
    },
    /// A crate that came compiled with the Rust toolchain, by name (else its root file).
    ToolchainCrate(String),
    /// A source file of another language.
    File(String),
}

impl FrameUnit
{
    fn functions(&self, dwarf: &OwnedDwarf) -> &Result<Functions, String>
    {
        self.functions.get_or_init(|| Functions::read(Unit::new(dwarf, &self.unit)))
    }

    fn lacks_paths(&self) -> bool
    {
        *self.lacks_paths.get_or_init(|| lacks_paths(&self.unit))
    }

    fn copies(&self, dwarf: &OwnedDwarf) -> &HashMap<usize, Vec<UnitOffset<usize>>>
    {
        self.copies.get_or_init(|| {
            let mut copies = HashMap::<_, Vec<_>>::new();
            for &(offset, _) in self.functions(dwarf).iter().flat_map(|functions| &functions.entries) {
                let origin = self.unit.entry(offset).and_then(|entry| referred(&entry, self.offset.0));
                if let Ok(Some(origin)) = origin {
                    copies.entry(origin).or_default().push(offset);
                }
            }
            copies
        })
    }

    /// The root source file of the crate a rustc unit is part of, and the crate's name when
    /// the unit's name has it. rustc names a unit `<root file>/@/<crate>.<hash>-cgu.<n>`, and
    /// `<root file>/@/<hash>` in an incremental build, Cargo's default for the crates of a
    /// workspace. That hash differs between the units of one crate, so it names nothing.
    fn rust_crate(&self) -> Option<(String, Option<String>)>
    {
        let name = self.unit.name.as_ref()?.to_string_lossy().ok()?;
        let (root, unit) = name.split_once("/@/")?;
        let crate_name = unit
            .split_once('.')
            .filter(|(_, rest)| rest.contains("-cgu."))
            .map(|(name, _)| name.to_owned());
        Some((root.to_owned(), crate_name))
    }

    /// Whether the unit is of a crate that came compiled with the Rust toolchain: its
    /// directory is the one the toolchain's own build is remapped to.
    fn is_toolchain_crate(&self) -> bool
    {
        let directory = self.unit.comp_dir.as_ref().and_then(|dir| dir.to_string_lossy().ok());
        self.rust_crate().is_some() && directory.is_some_and(|directory| directory.starts_with("/rustc/"))
    }

    /// Whether rustc's Cranelift backend compiled the unit: its producer reads
    /// `rustc version 1.103.0 (...) with cranelift 0.138.0`.
    fn is_cranelift(&self, dwarf: &OwnedDwarf) -> bool
    {
        let producer = || {
            let mut entries = self.unit.entries();
            let (_, root) = entries.next_dfs().ok()??;
            let producer = root.attr_value(gimli::DW_AT_producer).ok()??;
            let producer = safe_attr_string(dwarf, &self.unit, producer).ok()?;
            Some(producer.to_string_lossy().ok()?.contains(" with cranelift "))
        };
        producer().unwrap_or(false)
    }

    /// Whether the unit is of a Rust crate of the program itself: neither the toolchain's nor one
    /// that Cargo fetched.
    fn is_own_crate(&self) -> bool
    {
        let Some((root, _)) = self.rust_crate() else { return false };
        let directory = self.unit.comp_dir.as_ref().and_then(|dir| dir.to_string_lossy().ok());
        let root = match directory {
            Some(directory) if !root.starts_with('/') => format!("{directory}/{root}"),
            _ => root,
        };
        !self.is_toolchain_crate() && FrameOrigin::classify(None, Some(&root)) == FrameOrigin::User
    }

    /// See [`DwarfFrames::says_optimized`].
    fn says_optimized(&self, dwarf: &OwnedDwarf) -> Option<bool>
    {
        let mut entries = self.unit.entries();
        let (_, root) = entries.next_dfs().ok()??;
        let says = root.attr_value(gimli::DW_AT_APPLE_optimized).ok()?;
        match says {
            Some(AttributeValue::Flag(optimized)) => Some(optimized),
            Some(_) => None,
            None => (!self.is_cranelift(dwarf)).then_some(false),
        }
    }

    fn label(&self) -> UnitLabel
    {
        let text = |reader: &Option<OwnedReader>| {
            let text = reader.as_ref().and_then(|reader| reader.to_string_lossy().ok());
            text.map_or_else(String::new, |text| text.into_owned())
        };
        let directory = text(&self.unit.comp_dir);
        match self.rust_crate() {
            Some((root, name)) if self.is_toolchain_crate() => UnitLabel::ToolchainCrate(name.unwrap_or(root)),
            Some((root, name)) => UnitLabel::Crate {
                name,
                root: Path::new(&directory).join(root),
            },
            None => UnitLabel::File(text(&self.unit.name)),
        }
    }

    /// Whether some function of the unit shows that variables were recorded: it has a
    /// variable, a parameter, or a type, which such a build leaves out too. A compiler
    /// other than rustc also leaves out where a function is declared.
    ///
    /// Not evidence: what an inlined call holds (it is from the inlined function's unit),
    /// and statics and types outside functions, which a build may record without locals. A
    /// unit that cannot be read counts as one with variables.
    fn shows_variables(&self, dwarf: &OwnedDwarf) -> bool
    {
        *self.variables.get_or_init(|| {
            let evidence: &[_] = if self.rust_crate().is_some() {
                &[gimli::DW_AT_type]
            } else {
                &[gimli::DW_AT_type, gimli::DW_AT_decl_line]
            };
            find_variables(Unit::new(dwarf, &self.unit), evidence).unwrap_or(true)
        })
    }

    fn lines(&self, dwarf: &OwnedDwarf) -> &FrameLines
    {
        self.lines.get_or_init(|| {
            let mut sequences = Vec::new();
            let (header, result) =
                read_sequences(&self.unit, &mut sequences, |_, file| Ok(file.try_into().unwrap_or(u32::MAX)));
            if let Err(error) = result {
                tracing::debug!(unit = self.offset.0, %error, "unreadable frame line program");
            }
            let files = header.map_or_else(Vec::new, |header| {
                let count = header.file_names().len() + usize::from(header.version() < 5);
                (0..count.max(1) as u64)
                    .map(|index| match header.file(index) {
                        Some(file) => render_file(dwarf, &self.unit, file, &header).ok(),
                        None if index == 0 => Some(String::new()),
                        None => None,
                    })
                    .collect()
            });
            FrameLines {
                files,
                sequences: AddressIndex::new(sequences.into_iter().map(|sequence| {
                    (
                        Range {
                            begin: sequence.start,
                            end: sequence.end,
                        },
                        sequence,
                    )
                })),
            }
        })
    }
}

impl FrameLines
{
    fn at(&self, pc: u64) -> Option<SourceLocation>
    {
        let sequence = self.sequences.covering(pc).next()?;
        let end = sequence.rows.partition_point(|row| row.address <= pc);
        let row = sequence.rows.get(end.checked_sub(1)?)?;
        self.location(&CallSite {
            file: u64::from(row.file),
            line: (row.line != 0).then_some(row.line),
            column: (row.line != 0).then_some(row.column),
        })
    }

    fn location(&self, position: &CallSite) -> Option<SourceLocation>
    {
        let index = usize::try_from(position.file).ok()?;
        let file = self.files.get(index)?.as_ref()?.clone();
        Some(SourceLocation {
            file,
            line: position.line,
            column: position.column,
        })
    }
}
