//! Source line tables: `file:line` to addresses, and address to line and ranges.
//!
//! The index is built once per [`BinaryImage`], on the first lookup, from the line program
//! of every compilation unit.
//!
//! # File paths
//!
//! A line-table file is rendered from its compilation directory, include directory, and file
//! name. An absolute component replaces the preceding path. For line lookups, the path is
//! then normalized: empty and `.` components are dropped and the
//! remaining components are joined with `/` (a leading `/` is kept for an absolute path).
//! Files are keyed by that normalized path, so units that spell one file differently
//! (`/w/./src/lib.rs` and `/w/src/lib.rs`) share one entry, and [`LineAddresses::file`] /
//! [`AddressLine::file`] report the normalized spelling. For the usual paths, which have no
//! empty or `.` components, that is exactly the path [`BinaryImage::symbolicate`] reports;
//! otherwise it can differ from it in those components only.
//!
//! A path whose prefix the image's source map replaces is the local file's, and `..` components
//! are resolved by the file system, both by `crate::symbols::source_map`. A path through a
//! directory that is not on this machine keeps its `..`: resolving it as text is unsound when a
//! directory is a symbolic link. The spelling with `..` still finds a file whose path lost it.
//!
//! # Finding a file
//!
//! A breakpoint never binds silently in another file than the one it names. A path with the same
//! text is the file, as the build named it; so is every path that named, when ferros first asked,
//! the file that the query names now. All that match must be known to be one file, in one image
//! and across images, or the lookup is ambiguous ([`only_one_file`]). So a file recorded under
//! two names gets the addresses of both, and a link repointed during the session leads to its new
//! file, or to an ambiguity when the old name is also a recorded one.
//!
//! # Unreadable debug info
//!
//! A compilation unit whose header, root entry or line-program header cannot be parsed is
//! skipped whole (reported as `unit: ...`). When the rows of its line program stop parsing,
//! the rest of that program is skipped (reported as `line program: ...`) and the sequences
//! completed before the error are kept. The index is built from every other unit. If the list of unit headers itself cannot be read
//! past some point, later units cannot be located and indexing stops there. Each skip is
//! recorded as a [`SkippedDebugInfo`], logged as a `tracing` warning, and reported by
//! [`BinaryImage::skipped_debug_info`], so a caller that gets
//! [`SourceLookupError::UnknownFile`] can tell missing debug info from a file that has no
//! line information.
//!
//! The built index is cached on the image, and so is a failure to build it at all (the
//! image's DWARF sections cannot be loaded): such a failure comes from the image's bytes,
//! which do not change, so repeating the attempt on every lookup could only fail again.
//!
//! All public lookups take and return runtime [`Address`]es; the index itself stores file
//! virtual addresses and translates through the image mapping.
//!
//! # Map of this file
//!
//! - `---- Errors and skips ----`: `SkippedDebugInfo` (`SourceLookupError` is defined in
//!   `crate::error` and re-exported by `symbols`).
//! - `---- Results ----`: `LineAddresses`, `AddressLine`.
//! - `---- LineIndex ----`: `LineIndex` (`LineRow`, `LineSequence`), built by `LineIndex::build` (`FileTable`); `row_at`;
//!   `matches`; `SourceQuery`, `SourceMatch`, `Closeness`, `only_one_file`.
//! - `---- Path rendering and normalization ----`: `render_file`, `unit_file_path` (path normalization and the
//!   dependency-source test are in `crate::types::origin`).
//! - `---- impl BinaryImage ----`: `line_index`, `skipped_debug_info`, `line_addresses`,
//!   `source_matches`, `addresses_in`, `line_at_address`, `statement_at_address`; then the skip helpers `merge_skipped`,
//!   `warn_skipped`.
//! - `---- Synthetic DWARF and tests ----`: synthetic DWARF writer for tests, then `mod tests`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use gimli::{AttributeValue, ColumnType, FileEntry, LineProgramHeader, Reader as _, Unit, UnitHeader};

use super::image::BinaryImage;
use super::source_map::{SourcePaths, resolve_parents};
use super::{OwnedDwarf, OwnedReader};
use crate::error::source_lookup::SourceLookupError;
use crate::types::Address;
use crate::types::origin::{components, is_dependency_source, normalize_path};

// ---- Errors and skips ----
/// Debug info that was skipped, because it could not be parsed, while building an image's
/// line or function index, as returned by [`BinaryImage::skipped_debug_info`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct SkippedDebugInfo
{
    /// `.debug_info` offset of the compilation unit that was skipped (or that contains the
    /// skipped entry), or `None` when the list of unit headers could not be read past this
    /// point, so no later unit was indexed.
    pub unit_offset: Option<u64>,
    /// What was skipped and the parse error, for example `line program: ...` or
    /// `DIE at .debug_info+0x1f4: ...`.
    pub reason: String,
}

impl SkippedDebugInfo
{
    pub(crate) fn new(unit_offset: Option<u64>, context: &str, error: gimli::Error) -> Self
    {
        Self {
            unit_offset,
            reason: format!("{context}: {error}"),
        }
    }
}

/// `.debug_info` offset of a unit, `None` for a `.debug_types` unit.
pub(crate) fn unit_offset(header: &UnitHeader<OwnedReader>) -> Option<u64>
{
    header.offset().as_debug_info_offset().map(|offset| offset.0 as u64)
}

// ---- Results ----
/// The statement addresses of one source line, as returned by [`BinaryImage::line_addresses`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineAddresses
{
    /// Full path of the matched source file, normalized (see the module documentation). One of
    /// them when the debug info records the file under several names.
    pub file: String,
    /// The line the addresses belong to: the requested line, or the next line with code in
    /// a function containing it.
    pub line: u32,
    /// One runtime address per function fragment, inlined instance and lexical block with
    /// `is_stmt` rows for `line` (its lowest, as lldb picks), sorted and de-duplicated: one
    /// per inlined copy or generic instantiation, typically, and one per block an `async
    /// fn`'s `.await` line spans. Later rows of the line in the same block (a method
    /// chain's second column, a loop's back edge) add no address.
    pub addresses: Vec<Address>,
}

/// The source line containing an address, as returned by [`BinaryImage::line_at_address`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressLine
{
    /// Full path of the source file, normalized (see the module documentation).
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column, or `None` when the row has no column (the left edge).
    pub column: Option<u32>,
    /// Every runtime `[start, end)` range in the address's line-table sequence whose rows
    /// map to the same file and line, adjacent ranges merged, sorted by start.
    pub ranges: Vec<Range<Address>>,
}

// ---- LineIndex ----
/// One line-table row (file virtual address).
///
/// Rows that share an address are collapsed into the last one, preserving any
/// `prologue_end` flag from the collapsed rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineRow
{
    pub(crate) address: u64,
    /// Index into [`LineIndex::files`].
    pub(crate) file: u32,
    /// 0 for compiler-generated code with no source line.
    pub(crate) line: u32,
    /// 0 for the left edge.
    pub(crate) column: u32,
    pub(crate) is_stmt: bool,
    pub(crate) prologue_end: bool,
    pub(crate) end_sequence: bool,
}

/// One line-table sequence: contiguous rows ending with an `end_sequence` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LineSequence
{
    /// File virtual address range `[start, end)`.
    pub(crate) start: u64,
    pub(crate) end: u64,
    /// Rows sorted by address; the last one is the `end_sequence` row at `end`.
    pub(crate) rows: Vec<LineRow>,
}

/// Line tables of one image, indexed both ways.
#[derive(Debug, Default)]
pub(crate) struct LineIndex
{
    /// Distinct normalized file paths (see the module documentation) of the line-table
    /// file entries that rows refer to.
    pub(crate) files: Vec<String>,
    /// Every non-empty sequence, sorted by start address.
    pub(crate) sequences: Vec<LineSequence>,
    /// Per sequence (same index as `sequences`): the greatest `end` of it and every
    /// sequence before it. Non-decreasing, so [`row_at`](Self::row_at) binary-searches it
    /// even when sequences overlap.
    max_ends: Vec<u64>,
    /// Per file (same index as `files`): line -> canonical statement file addresses.
    lines: Vec<BTreeMap<u32, Vec<u64>>>,
    /// Per `(file, canonical address)`: the first line of that file in the code instance
    /// holding the address (see [`visit_instances`]), so a lookup that slides past a line
    /// with no code keeps only instances that begin at or before the requested line. An
    /// address with no entry has an unknown first line.
    first_lines: HashMap<(u32, u64), u32>,
    /// Sorted, distinct starts and ends of every non-empty range of every concrete function
    /// (its fragments: both parts of a function split into hot and cold parts). One
    /// line-table sequence can hold several functions back to back, so runs and line ranges
    /// stop at these.
    boundaries: Vec<u64>,
    /// The recorded spelling, normalized, of each path that lost its `..` components, and its
    /// index into `files`. Several spellings can be one file.
    parent_spellings: BTreeMap<String, u32>,
    /// Units (or parts of them) that could not be parsed and were left out.
    skipped: Vec<SkippedDebugInfo>,
}

/// The files of an index while it is built.
#[derive(Debug, Default)]
struct FileTable
{
    /// [`LineIndex::files`], by path.
    paths: HashMap<String, u32>,
    /// [`LineIndex::parent_spellings`].
    parent_spellings: BTreeMap<String, u32>,
}

impl LineIndex
{
    /// Index every compilation unit's line program that can be parsed, skipping the others
    /// (see the module documentation). `fragments` are the non-empty ranges of the image's
    /// concrete functions. The files are named as `sources` finds them.
    pub(crate) fn build(dwarf: &OwnedDwarf, fragments: &[Range<u64>], sources: &SourcePaths) -> Self
    {
        let mut index = Self::with_fragments(fragments);
        let mut files = FileTable::default();
        let mut inlined_calls = Vec::new();
        let mut inlined_scopes = Vec::new();
        let mut block_scopes = Vec::new();
        let mut units = dwarf.units();
        loop {
            let header = match units.next() {
                Ok(Some(header)) => header,
                Ok(None) => break,
                Err(error) => {
                    // Without a readable header, the next unit's offset is unknown.
                    index.skipped.push(SkippedDebugInfo::new(None, "unit header", error));
                    break;
                }
            };
            let offset = unit_offset(&header);
            let unit = match super::frames::safe_unit(dwarf, header) {
                Ok(unit) => unit,
                Err(error) => {
                    index.skipped.push(SkippedDebugInfo::new(offset, "unit", error));
                    continue;
                }
            };
            index.add_unit(
                dwarf,
                sources,
                &unit,
                offset,
                &mut files,
                &mut inlined_calls,
                &mut inlined_scopes,
                &mut block_scopes,
            );
        }

        index.files = vec![String::new(); files.paths.len()];
        for (path, file) in files.paths {
            index.files[file as usize] = path;
        }
        index.parent_spellings = files.parent_spellings;
        index.sequences.sort_by_key(|sequence| (sequence.start, sequence.end));
        index.max_ends = index
            .sequences
            .iter()
            .scan(0, |max_end, sequence| {
                *max_end = sequence.end.max(*max_end);
                Some(*max_end)
            })
            .collect();
        index.lines = vec![BTreeMap::new(); index.files.len()];
        // Outer ranges before the ranges nested in them, for the sweep in `index_statements`.
        inlined_scopes.sort_unstable_by_key(|(range, scope)| (range.start, std::cmp::Reverse(range.end), *scope));
        // Lexical blocks and inlined copies together, for choosing one statement per block
        // (issue #1243). A parent DIE's offset is below its children's, so of two equal
        // ranges the parent sorts first.
        block_scopes.extend(inlined_scopes.iter().cloned());
        block_scopes.sort_unstable_by_key(|(range, scope)| (range.start, std::cmp::Reverse(range.end), *scope));
        let mut instances = HashMap::new();
        for sequence in &index.sequences {
            instance_lines(&mut instances, sequence, &index.boundaries, &inlined_scopes);
        }
        for sequence in &index.sequences {
            index_statements(
                &mut index.lines,
                &mut index.first_lines,
                &instances,
                sequence,
                &index.boundaries,
                &inlined_scopes,
                &block_scopes,
            );
        }
        index.index_inlined_calls(inlined_calls, &instances);
        index
    }

    /// Add the sequences, inlined call sites and lexical block ranges of one unit. On a
    /// parse error, the sequences and call sites completed before it are kept and the error
    /// is recorded in `self.skipped`.
    #[expect(clippy::too_many_arguments, reason = "one accumulator per kind of scope the build collects")]
    fn add_unit(
        &mut self,
        dwarf: &OwnedDwarf,
        sources: &SourcePaths,
        unit: &Unit<OwnedReader>,
        offset: Option<u64>,
        files: &mut FileTable,
        inlined_calls: &mut Vec<InlinedCall>,
        inlined_scopes: &mut Vec<(Range<u64>, u64)>,
        block_scopes: &mut Vec<(Range<u64>, u64)>,
    )
    {
        // DWARF file index -> index into files, for this unit.
        let mut unit_files = HashMap::<u64, u32>::new();
        let (header, result) = read_sequences(unit, &mut self.sequences, |header, file_index| {
            resolve_unit_file(dwarf, sources, unit, header, file_index, &mut unit_files, files)
        });
        if let Err(error) = result {
            self.skipped.push(SkippedDebugInfo::new(offset, "line program", error));
        }
        if let Some(header) = header
            && let Err(error) = read_inlined_calls(
                dwarf,
                sources,
                unit,
                &header,
                &mut unit_files,
                files,
                inlined_calls,
                inlined_scopes,
                block_scopes,
            )
        {
            self.skipped.push(SkippedDebugInfo::new(offset, "inlined call sites", error));
        }
    }

    /// Record inlined call-site start addresses for `(file, line)` pairs that have no
    /// line-table statement in the same function fragment. Adjacent or overlapping call
    /// sites on the same line within one fragment (such as chained inlined calls on one
    /// statement) merge into a single run; non-adjacent copies stay distinct. A recorded
    /// call site takes the first line of the caller's instance in the call's file
    /// (`instances`, see [`instance_lines`]), when the caller has rows of that file.
    fn index_inlined_calls(&mut self, mut calls: Vec<InlinedCall>, instances: &HashMap<InstanceKey, u32>)
    {
        calls.sort_unstable_by_key(|call| (call.file, call.line, call.range.start, call.range.end));
        let mut merged: Vec<InlinedCall> = Vec::new();
        for call in calls {
            let bounds = self.function_bounds(call.range.start);
            match merged.last_mut() {
                Some(prev)
                    if prev.file == call.file
                        && prev.line == call.line
                        && prev.range.end >= call.range.start
                        && self.function_bounds(prev.range.start) == bounds =>
                {
                    prev.range.end = prev.range.end.max(call.range.end);
                }
                _ => merged.push(call),
            }
        }
        let mut to_insert: Vec<(u32, u32, u64, Option<u64>)> = Vec::new();
        for call in merged {
            let bounds = self.function_bounds(call.range.start);
            let has_line_table_stmt = self.lines[call.file as usize]
                .get(&call.line)
                .is_some_and(|addresses| addresses.iter().any(|&addr| bounds.contains(&addr)));
            if !has_line_table_stmt {
                to_insert.push((call.file, call.line, call.range.start, call.parent));
            }
        }
        for (file, line, address, parent) in to_insert {
            let key = (file, fragment_of(&self.boundaries, address), parent);
            if let Some(&first) = instances.get(&key) {
                self.first_lines.insert((file, address), first);
            }
            let addresses = self.lines[file as usize].entry(line).or_default();
            if let Err(at) = addresses.binary_search(&address) {
                addresses.insert(at, address);
            }
        }
    }

    /// Debug info left out of this index because it could not be parsed.
    pub(crate) fn skipped(&self) -> &[SkippedDebugInfo]
    {
        &self.skipped
    }

    /// The files that have at least one statement line, in `files` order.
    pub(crate) fn files_with_lines(&self) -> impl Iterator<Item = &str>
    {
        self.files
            .iter()
            .zip(&self.lines)
            .filter(|(_, lines)| !lines.is_empty())
            .map(|(file, _)| file.as_str())
    }

    /// An empty index that splits sequences at the starts and ends of `fragments`.
    fn with_fragments(fragments: &[Range<u64>]) -> Self
    {
        let mut boundaries: Vec<u64> = fragments.iter().flat_map(|range| [range.start, range.end]).collect();
        boundaries.sort_unstable();
        boundaries.dedup();
        Self {
            boundaries,
            ..Self::default()
        }
    }

    /// `[start, end)` of the function fragment containing `address`: from the closest
    /// fragment boundary (start or end) at or below it to the next boundary (unbounded when
    /// there is none). For an address in a cold part, that is the cold part's range.
    fn function_bounds(&self, address: u64) -> Range<u64>
    {
        let next = self.boundaries.partition_point(|&boundary| boundary <= address);
        let start = next.checked_sub(1).map_or(0, |at| self.boundaries[at]);
        let end = self.boundaries.get(next).copied().unwrap_or(u64::MAX);
        start..end
    }

    /// Whether the code instance holding canonical address `address` of `file` begins at
    /// or before `line`: its first row of that file is on `line` or an earlier line. An
    /// address whose instance has an unknown first line counts as beginning there.
    fn begins_by(&self, file: u32, address: u64, line: u32) -> bool
    {
        self.first_lines.get(&(file, address)).is_none_or(|&first| first <= line)
    }

    /// The files with statement lines, and their indices.
    fn files_with_indices(&self) -> impl Iterator<Item = (u32, &str)>
    {
        // File indices are `u32`: a file past `u32::MAX` has no index to return.
        (0_u32..)
            .zip(self.files.iter().zip(&self.lines))
            .filter(|(_, (_, lines))| !lines.is_empty())
            .map(|(index, (path, _))| (index, path.as_str()))
    }

    /// The recorded spellings of `parent_spellings` whose file has statement lines.
    fn spellings_with_indices(&self) -> impl Iterator<Item = (u32, &str)>
    {
        self.parent_spellings
            .iter()
            .filter(|&(_, &file)| !self.lines[file as usize].is_empty())
            .map(|(path, &file)| (file, path.as_str()))
    }

    /// The files with statement lines that `query` matches most closely, in index order, and
    /// their other names. They can be different files: [`only_one_file`] says. `sources` are the
    /// image's.
    fn matches(&self, query: &SourceQuery, sources: &SourcePaths) -> Vec<SourceMatch>
    {
        let texts: Vec<Vec<&str>> = query.texts.iter().map(|text| components(text)).collect();
        let mut found = BTreeMap::<u32, Closeness>::new();
        for (index, path) in self.files_with_indices().chain(self.spellings_with_indices()) {
            let closeness = texts.iter().filter_map(|text| closeness(text, query.absolute, path)).max();
            if let Some(closeness) = closeness {
                let kept = found.entry(index).or_insert(closeness);
                *kept = closeness.max(*kept);
            }
        }
        if let Some(file) = &query.file {
            let name = file.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or_default();
            for (index, path) in self.files_with_indices() {
                if file_name(path).eq_ignore_ascii_case(name) && sources.identity(path).as_ref() == Some(file) {
                    found.insert(index, Closeness::File);
                }
            }
        }
        let Some(closest) = found.values().max().copied() else {
            return Vec::new();
        };
        found.retain(|_, closeness| *closeness == closest);
        let mut found: BTreeSet<u32> = found.into_keys().collect();
        self.add_other_names(&mut found, sources);
        found
            .into_iter()
            .map(|index| {
                let path = &self.files[index as usize];
                SourceMatch {
                    index,
                    closeness: closest,
                    identity: sources.identity(path),
                    path: path.clone(),
                }
            })
            .collect()
    }

    /// Add to `found` the other entries that are one of its files under another name, so that a
    /// breakpoint gets the addresses of all of them. Only entries with the same file name are
    /// asked about.
    fn add_other_names(&self, found: &mut BTreeSet<u32>, sources: &SourcePaths)
    {
        let mut names: Vec<&str> = found.iter().map(|&index| file_name(&self.files[index as usize])).collect();
        names.sort_unstable();
        names.dedup();
        let others: Vec<(u32, &str)> = self
            .files_with_indices()
            .filter(|(index, path)| {
                !found.contains(index) && names.iter().any(|name| name.eq_ignore_ascii_case(file_name(path)))
            })
            .collect();
        if others.is_empty() {
            return;
        }
        let files: HashSet<PathBuf> = found
            .iter()
            .filter_map(|&index| sources.identity(&self.files[index as usize]))
            .collect();
        let same = |path: &str| sources.identity(path).is_some_and(|file| files.contains(&file));
        found.extend(others.into_iter().filter(|(_, path)| same(path)).map(|(index, _)| index));
    }

    /// A program's own file with the name of `query` whose path kept its `..`, because a
    /// directory in it is unknown here: `query` may be that file.
    fn unresolved_like(&self, query: &str) -> Option<&str>
    {
        let name = file_name(query);
        self.files_with_indices()
            .map(|(_, path)| path)
            .find(|path| file_name(path) == name && components(path).contains(&"..") && !is_dependency_source(path))
    }

    /// The statement of row `at` of `sequence` as a line step sees it: its `(file, line)`
    /// and column, from the closest `is_stmt` row at or before it in the same function
    /// fragment, or the row's own when there is none. `None` for line 0. No statement
    /// carries across a fragment boundary.
    fn statement_at(&self, sequence: &LineSequence, at: usize) -> Option<((u32, u32), u32)>
    {
        let rows = &sequence.rows[..=at];
        let bounds = self.function_bounds(rows[at].address);
        let from = rows.partition_point(|row| row.address < bounds.start);
        let row = rows[from..].iter().rev().find(|row| row.is_stmt).unwrap_or(&rows[at]);
        (row.line != 0).then_some(((row.file, row.line), row.column))
    }

    /// The ranges of statement `key` (see [`statement_at`](Self::statement_at)) within the
    /// function fragment of `address`.
    fn statement_ranges(&self, sequence: &LineSequence, key: (u32, u32), address: u64) -> Vec<Range<u64>>
    {
        // Every row in the fragment shares it, so the running statement starts empty there.
        let mut current = None;
        line_ranges(sequence, self.function_bounds(address), |row| {
            if row.is_stmt {
                current = Some((row.file, row.line));
            }
            current.unwrap_or((row.file, row.line)) == key
        })
    }

    /// The sequence and row index whose `[row, next row)` range contains `address`. Of
    /// overlapping sequences, the first by `(start, end)` wins.
    pub(crate) fn row_at(&self, address: u64) -> Option<(&LineSequence, usize)>
    {
        // The first sequence ending above `address` is the first one containing it, if it
        // also starts at or below it.
        let at = self.max_ends.partition_point(|&end| end <= address);
        let sequence = self.sequences.get(at).filter(|sequence| sequence.start <= address)?;
        let row = sequence.rows.partition_point(|row| row.address <= address).checked_sub(1)?;
        Some((sequence, row))
    }
}

/// The last component of a normalized path.
fn file_name(path: &str) -> &str
{
    path.rsplit(['/', '\\']).next().unwrap_or_default()
}

/// A source file as a user names it, and what that means on this machine at the time of one
/// lookup. Made for every lookup and never kept: a symbolic link in it can lead elsewhere the
/// next time (see `crate::symbols::source_map`).
#[derive(Debug)]
pub(crate) struct SourceQuery
{
    /// The path as given.
    given: String,
    absolute: bool,
    /// The path as given, and without its `..` components when that is another text.
    texts: Vec<String>,
    /// The file an absolute path leads to, if it exists.
    file: Option<PathBuf>,
}

impl SourceQuery
{
    pub(crate) fn new(given: &str) -> Self
    {
        let absolute = given.starts_with('/');
        let mut texts = vec![given.to_owned()];
        let mut file = None;
        if absolute {
            texts.push(resolve_parents(given.to_owned()));
            texts.dedup();
            file = std::fs::canonicalize(given).ok();
        }
        Self {
            given: given.to_owned(),
            absolute,
            texts,
            file,
        }
    }
}

/// An entry of [`LineIndex::files`] that a [`SourceQuery`] matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceMatch
{
    index: u32,
    closeness: Closeness,
    path: String,
    /// [`SourcePaths::identity`] of `path`.
    identity: Option<PathBuf>,
}

impl SourceMatch
{
    /// Whether both are known to be one file: one path, or two names that led to one file.
    fn is_same_file(&self, other: &Self) -> bool
    {
        self.path == other.path || (self.identity.is_some() && self.identity == other.identity)
    }
}

/// How closely a debug-info path matches a query. Greater is closer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Closeness
{
    /// The path is relative, and the absolute query ends in its components, of which there are
    /// this many.
    Relative(usize),
    /// The path names the file the query names: they are equal or name one file, or the path
    /// ends in the relative query.
    File,
}

/// How closely the debug-info path `path` matches the text of a query, given by its components,
/// `None` when it does not (issue #1451). A build with remapped paths, such as Cargo's
/// `trim-paths`, records `src/main.rs` where an editor asks for `/w/src/main.rs`.
///
/// For one absolute text, two different normalized paths never match equally closely. A query
/// has two texts when it contains `..`, and each can match a relative path as closely as the
/// other: those are two files, and [`only_one_file`] says so.
fn closeness(wanted: &[&str], absolute: bool, path: &str) -> Option<Closeness>
{
    let have = components(path);
    let matches = if !absolute {
        !wanted.is_empty() && have.ends_with(wanted)
    } else if path.starts_with('/') {
        have == wanted
    } else {
        return (!have.is_empty() && wanted.ends_with(&have)).then_some(Closeness::Relative(have.len()));
    };
    matches.then_some(Closeness::File)
}

/// Keep, in every image of `images`, the closest matches of `query` over them all, which must be
/// one file. For a relative query, of the program's own files and dependency sources only the
/// program's own count (issue #772): a short suffix (`src/lib.rs`) also matches every
/// dependency's file. A full path names one file, so there a dependency source is never dropped
/// in favor of another file.
///
/// # Errors
///
/// [`SourceLookupError::UnknownFile`] without a match, [`SourceLookupError::AmbiguousFile`] when
/// two matches are not known to be one file.
pub(crate) fn only_one_file<'a>(
    query: &SourceQuery,
    images: impl IntoIterator<Item = &'a mut Vec<SourceMatch>>,
) -> Result<(), SourceLookupError>
{
    let mut images: Vec<_> = images.into_iter().collect();
    let closest = images
        .iter()
        .flat_map(|image| image.iter())
        .map(|found| found.closeness)
        .max();
    for image in &mut images {
        image.retain(|found| Some(found.closeness) == closest);
    }
    let is_one_file = |images: &[&mut Vec<SourceMatch>]| {
        let mut found = images.iter().flat_map(|image| image.iter());
        found.next().is_none_or(|first| found.all(|other| first.is_same_file(other)))
    };
    let own = |found: &SourceMatch| !is_dependency_source(&found.path);
    if !query.absolute && !is_one_file(&images) && images.iter().any(|image| image.iter().any(own)) {
        for image in &mut images {
            image.retain(own);
        }
    }
    if closest.is_none() {
        return Err(SourceLookupError::UnknownFile {
            query: query.given.clone(),
        });
    }
    if is_one_file(&images) {
        return Ok(());
    }
    let paths: BTreeSet<&String> = images
        .iter()
        .flat_map(|image| image.iter())
        .map(|found| &found.path)
        .collect();
    Err(SourceLookupError::AmbiguousFile {
        query: query.given.clone(),
        candidates: paths.into_iter().cloned().collect(),
    })
}

/// Resolve a unit's DWARF file index to an index in `files`, caching per unit.
fn resolve_unit_file(
    dwarf: &OwnedDwarf,
    sources: &SourcePaths,
    unit: &Unit<OwnedReader>,
    header: &LineProgramHeader<OwnedReader>,
    file_index: u64,
    unit_files: &mut HashMap<u64, u32>,
    files: &mut FileTable,
) -> gimli::Result<u32>
{
    if let Some(&file) = unit_files.get(&file_index) {
        return Ok(file);
    }
    let path = header
        .file(file_index)
        .map(|entry| render_file(dwarf, unit, entry, header))
        .transpose()?
        .map(|path| sources.mapped(normalize_path(&path)))
        .unwrap_or_default();
    let resolved = sources.resolved(path.clone());
    let recorded = (resolved != path).then_some(path);
    let next = u32::try_from(files.paths.len()).unwrap_or(u32::MAX);
    let file = *files.paths.entry(resolved).or_insert(next);
    if let Some(recorded) = recorded {
        files.parent_spellings.insert(recorded, file);
    }
    unit_files.insert(file_index, file);
    Ok(file)
}

/// One inlined call site, as read by [`read_inlined_calls`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct InlinedCall
{
    /// Index into [`LineIndex::files`] of `DW_AT_call_file`.
    file: u32,
    /// `DW_AT_call_line`.
    line: u32,
    /// The range holding the call's entry, from the entry on.
    range: Range<u64>,
    /// Scope of the closest enclosing `DW_TAG_inlined_subroutine` (the caller's inlined
    /// copy), `None` when the caller is the concrete function itself.
    parent: Option<u64>,
}

/// One code instance of one file (see [`index_statements`]): the file, the function
/// fragment's index among the fragment boundaries, and the innermost inlined scope.
type InstanceKey = (u32, u64, Option<u64>);

/// The index of the fragment holding `address` among sorted `boundaries`.
fn fragment_of(boundaries: &[u64], address: u64) -> u64
{
    boundaries.partition_point(|&boundary| boundary <= address) as u64
}

/// Collect an [`InlinedCall`] for every `DW_TAG_inlined_subroutine` DIE in `unit` with a
/// call site, `(range, scope)` for every range of every such DIE in `scopes`, and the same
/// for every range of every `DW_TAG_lexical_block` DIE in `blocks` (`scope` names the DIE:
/// its `.debug_info` offset, or its unit offset for a `.debug_types` unit).
#[expect(clippy::too_many_arguments, reason = "one accumulator per kind of scope the build collects")]
fn read_inlined_calls(
    dwarf: &OwnedDwarf,
    sources: &SourcePaths,
    unit: &Unit<OwnedReader>,
    header: &LineProgramHeader<OwnedReader>,
    unit_files: &mut HashMap<u64, u32>,
    files: &mut FileTable,
    out: &mut Vec<InlinedCall>,
    scopes: &mut Vec<(Range<u64>, u64)>,
    blocks: &mut Vec<(Range<u64>, u64)>,
) -> gimli::Result<()>
{
    let unit_ref = gimli::UnitRef::new(dwarf, unit);
    let mut entries = unit.entries_raw(None)?;
    // (depth, scope) of the inlined subroutines enclosing the next entry, outermost first.
    let mut enclosing: Vec<(isize, u64)> = Vec::new();
    while !entries.is_empty() {
        let offset = entries.next_offset();
        let depth = entries.next_depth();
        let Some(abbrev) = entries.read_abbreviation()? else {
            continue;
        };
        while enclosing.last().is_some_and(|&(at, _)| at >= depth) {
            enclosing.pop();
        }
        if abbrev.tag() == gimli::DW_TAG_lexical_block {
            let die = unit.entry(offset)?;
            let scope = offset
                .to_debug_info_offset(&unit.header)
                .map_or(offset.0 as u64, |offset| offset.0 as u64);
            blocks.extend(
                super::frames::checked_die_ranges(unit_ref, &die)?
                    .into_iter()
                    .filter(|range| range.begin < range.end)
                    .map(|range| (range.begin..range.end, scope)),
            );
        } else if abbrev.tag() == gimli::DW_TAG_inlined_subroutine {
            let die = unit.entry(offset)?;
            let scope = offset
                .to_debug_info_offset(&unit.header)
                .map_or(offset.0 as u64, |offset| offset.0 as u64);
            let parent = enclosing.last().map(|&(_, scope)| scope);
            if abbrev.has_children() {
                enclosing.push((depth, scope));
            }
            let mut ranges: Vec<Range<u64>> = super::frames::checked_die_ranges(unit_ref, &die)?
                .into_iter()
                .filter(|range| range.begin < range.end)
                .map(|range| range.begin..range.end)
                .collect();
            scopes.extend(ranges.iter().map(|range| (range.clone(), scope)));
            if let Some(AttributeValue::FileIndex(file_index)) = die.attr_value(gimli::DW_AT_call_file)?
                && (file_index != 0 || unit.header.version() >= 5)
                && let Some(call_line) = die
                    .attr(gimli::DW_AT_call_line)?
                    .and_then(|attr| attr.udata_value())
                    .and_then(|value| u32::try_from(value).ok())
                    .filter(|&value| value != 0)
                && !ranges.is_empty()
            {
                ranges.sort_unstable_by_key(|range| (range.start, range.end));
                let entry_pc = die
                    .attr_value(gimli::DW_AT_entry_pc)?
                    .and_then(|attr| super::frames::safe_attr_address(dwarf, unit, attr).ok().flatten());
                let primary = match entry_pc {
                    Some(pc) => ranges
                        .iter()
                        .find(|range| range.contains(&pc))
                        .map(|range| pc..range.end)
                        .unwrap_or_else(|| ranges[0].clone()),
                    None => ranges[0].clone(),
                };
                let file = resolve_unit_file(dwarf, sources, unit, header, file_index, unit_files, files)?;
                out.push(InlinedCall {
                    file,
                    line: call_line,
                    range: primary,
                    parent,
                });
            }
        }
        entries.skip_attributes(abbrev.attributes())?;
    }
    Ok(())
}

/// Read and collapse rows for one unit. Return the header with any dynamically defined
/// files, and keep completed sequences even if a later row fails to parse.
pub(super) fn read_sequences(
    unit: &Unit<OwnedReader>,
    sequences: &mut Vec<LineSequence>,
    mut file_index: impl FnMut(&LineProgramHeader<OwnedReader>, u64) -> gimli::Result<u32>,
) -> (Option<LineProgramHeader<OwnedReader>>, gimli::Result<()>)
{
    let Some(program) = unit.line_program.clone() else {
        return (None, Ok(()));
    };
    let mut rows = program.rows();
    let result = (|| {
        let mut current = Vec::<LineRow>::new();
        while let Some((header, row)) = rows.next_row()? {
            let file = file_index(header, row.file_index())?;
            let line = LineRow {
                address: row.address(),
                file,
                line: row.line().map_or(0, |line| u32::try_from(line.get()).unwrap_or(u32::MAX)),
                column: match row.column() {
                    ColumnType::LeftEdge => 0,
                    ColumnType::Column(column) => u32::try_from(column.get()).unwrap_or(u32::MAX),
                },
                is_stmt: row.is_stmt(),
                prologue_end: row.prologue_end(),
                end_sequence: row.end_sequence(),
            };
            match current.last_mut() {
                Some(last) if last.address == line.address && !last.end_sequence => {
                    let prologue_end = last.prologue_end;
                    *last = line;
                    last.prologue_end |= prologue_end;
                }
                _ => current.push(line),
            }
            if line.end_sequence {
                let rows = std::mem::take(&mut current);
                if rows.len() > 1 {
                    sequences.push(LineSequence {
                        start: rows[0].address,
                        end: line.address,
                        rows,
                    });
                }
            }
        }
        Ok(())
    })();
    (Some(rows.header().clone()), result)
}

/// Call `visit` with each row of `sequence` (the `end_sequence` row excepted) and the
/// code instance it belongs to: its function fragment (between two `boundaries`, sorted)
/// narrowed to the innermost inlined subroutine around the row (`inlined_scopes`:
/// `(range, scope)` sorted by start, then by end descending). The rows of an inlined copy
/// are their own instance; the caller's rows after it are back in the caller's.
fn visit_instances(
    sequence: &LineSequence,
    boundaries: &[u64],
    inlined_scopes: &[(Range<u64>, u64)],
    mut visit: impl FnMut(&LineRow, u64, Option<u64>),
)
{
    visit_scopes(sequence, inlined_scopes, |row, scope| {
        visit(row, fragment_of(boundaries, row.address), scope);
    });
}

/// Call `visit` with each row of `sequence` (the `end_sequence` row excepted) and the
/// innermost of `scopes` (`(range, scope)` sorted by start, then by end descending) whose
/// range holds it.
fn visit_scopes(sequence: &LineSequence, scopes: &[(Range<u64>, u64)], mut visit: impl FnMut(&LineRow, Option<u64>))
{
    // Ranges containing the current row, outermost first.
    let mut active: Vec<&(Range<u64>, u64)> = Vec::new();
    // A scope's range lies inside one function, and a function inside one sequence, so no
    // range starting before the sequence reaches into it.
    let mut next_scope = scopes.partition_point(|(range, _)| range.start < sequence.start);
    for row in sequence.rows.iter().filter(|row| !row.end_sequence) {
        while let Some(scope) = scopes.get(next_scope)
            && scope.0.start <= row.address
        {
            active.push(scope);
            next_scope += 1;
        }
        active.retain(|(range, _)| range.end > row.address);
        visit(row, active.last().map(|(_, scope)| *scope));
    }
}

/// Lower `instances` to the first line of each file in each code instance of `sequence`
/// (see [`visit_instances`]), over every row with a line.
fn instance_lines(
    instances: &mut HashMap<InstanceKey, u32>,
    sequence: &LineSequence,
    boundaries: &[u64],
    inlined_scopes: &[(Range<u64>, u64)],
)
{
    visit_instances(sequence, boundaries, inlined_scopes, |row, fragment, scope| {
        if row.line == 0 {
            return;
        }
        let first = instances.entry((row.file, fragment, scope)).or_insert(row.line);
        *first = (*first).min(row.line);
    });
}

/// Record the canonical statement addresses of each line in each code instance of
/// `sequence` (see [`visit_instances`]), and in `first_lines` that instance's first line
/// from `instances`.
///
/// A line's canonical address in a block is its first `is_stmt` row there, where a block
/// is the innermost lexical block or inlined copy (`block_scopes`, sorted like
/// `inlined_scopes`) within the function fragment; later `is_stmt` rows of the line in the
/// same block (a second column of one statement, issue #766) add none, as in lldb, which
/// keeps the first location of a line in each block. Functions or fragments laid out back
/// to back in one sequence (two instantiations of a one-line generic, two cold parts),
/// separate inlined copies and separate lexical blocks each get their own address: an
/// `async fn`'s `.await` line has one block for the first poll and another for the resume
/// after a suspension (issue #1243).
fn index_statements(
    lines: &mut [BTreeMap<u32, Vec<u64>>],
    first_lines: &mut HashMap<(u32, u64), u32>,
    instances: &HashMap<InstanceKey, u32>,
    sequence: &LineSequence,
    boundaries: &[u64],
    inlined_scopes: &[(Range<u64>, u64)],
    block_scopes: &[(Range<u64>, u64)],
)
{
    let mut blocks = Vec::with_capacity(sequence.rows.len());
    visit_scopes(sequence, block_scopes, |_, block| blocks.push(block));
    let mut blocks = blocks.into_iter();
    let mut seen = HashSet::<(u32, u32, u64, Option<u64>)>::new();
    visit_instances(sequence, boundaries, inlined_scopes, |row, fragment, scope| {
        let block = blocks.next().flatten();
        if row.line == 0 || !row.is_stmt || !seen.insert((row.file, row.line, fragment, block)) {
            return;
        }
        if let Some(&first) = instances.get(&(row.file, fragment, scope)) {
            first_lines.insert((row.file, row.address), first);
        }
        let addresses = lines[row.file as usize].entry(row.line).or_default();
        if let Err(at) = addresses.binary_search(&row.address) {
            addresses.insert(at, row.address);
        }
    });
}

// ---- Path rendering and normalization ----
/// Render a line-program file entry for both frame and source lookups.
pub(super) fn render_file(
    dwarf: &OwnedDwarf,
    unit: &Unit<OwnedReader>,
    file: &FileEntry<OwnedReader>,
    header: &LineProgramHeader<OwnedReader>,
) -> gimli::Result<String>
{
    let mut path = match &unit.comp_dir {
        Some(dir) => dir.to_string_lossy()?.into_owned(),
        None => String::new(),
    };
    // Directory index 0 is the compilation directory itself.
    if file.directory_index() != 0
        && let Some(directory) = file.directory(header)
    {
        push_path(&mut path, &attr_string(dwarf, unit, directory)?);
    }
    push_path(&mut path, &attr_string(dwarf, unit, file.path_name())?);
    Ok(path)
}

/// The normalized path of file `file_index` in `unit`'s line program, as a
/// `DW_AT_decl_file` names it, keyed the way the line index keys files. `None` when the
/// unit has no line program or no such file, and for index 0 before DWARF 5, which means
/// "no file".
pub(crate) fn unit_file_path(dwarf: &OwnedDwarf, unit: &Unit<OwnedReader>, file_index: u64)
-> gimli::Result<Option<String>>
{
    if file_index == 0 && unit.header.version() < 5 {
        return Ok(None);
    }
    let Some(program) = unit.line_program.as_ref() else {
        return Ok(None);
    };
    let header = program.header();
    let Some(file) = header.file(file_index) else {
        return Ok(None);
    };
    Ok(Some(normalize_path(&render_file(dwarf, unit, file, header)?)))
}

fn attr_string(dwarf: &OwnedDwarf, unit: &Unit<OwnedReader>, value: AttributeValue<OwnedReader>) -> gimli::Result<String>
{
    Ok(super::frames::safe_attr_string(dwarf, unit, value)?
        .to_string_lossy()?
        .into_owned())
}

fn push_path(path: &mut String, part: &str)
{
    if part.starts_with('/') || has_drive(part, '/') || has_backslash_root(part) || path.is_empty() {
        part.clone_into(path);
    } else {
        let separator = if has_backslash_root(path) { '\\' } else { '/' };
        if !path.ends_with(separator) {
            path.push(separator);
        }
        path.push_str(part);
    }
}

fn has_backslash_root(path: &str) -> bool
{
    path.starts_with('\\') || has_drive(path, '\\')
}

/// Whether `path` starts with a drive letter, a colon and `separator`, as in `C:/` or `C:\`.
fn has_drive(path: &str, separator: char) -> bool
{
    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == separator as u8
}

// ---- impl BinaryImage ----
impl BinaryImage
{
    /// The image's line index, built on first use from every compilation unit that can be
    /// parsed. The result is cached, including a failure to load the DWARF sections (see the
    /// module documentation).
    pub(crate) fn line_index(&self) -> Result<&LineIndex, SourceLookupError>
    {
        self.line_index_cell()
            .get_or_init(|| {
                let dwarf = self
                    .dwarf()
                    .map_err(|error| SourceLookupError::DebugInfo(error.to_string()))?;
                let index = LineIndex::build(dwarf, self.function_index()?.fragments(), self.sources());
                warn_skipped(self, "line", index.skipped());
                Ok(index)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Debug info that could not be parsed and was left out of this image's line and
    /// function indexes, sorted and distinct; empty when everything was read. Builds both
    /// indexes if needed.
    ///
    /// A lookup that fails with [`SourceLookupError::UnknownFile`] or
    /// [`SourceLookupError::UnknownFunction`] while this is not empty may have missed a file
    /// or function in the skipped debug info.
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::DebugInfo`] when the image's DWARF sections cannot be loaded.
    pub fn skipped_debug_info(&self) -> Result<Vec<SkippedDebugInfo>, SourceLookupError>
    {
        Ok(merge_skipped(self.line_index()?.skipped(), self.function_index()?.skipped()))
    }

    /// Every statement address of `file:line`, across all compilation units.
    ///
    /// `file` matches a DWARF source path on path-component boundaries: `symbols.rs`,
    /// `fixtures/symbols.rs` and `src/main.rs` match any path ending in those components,
    /// and `os.rs` does not match `macos.rs`. An absolute `file` matches the equal path and
    /// every other name of the same file on this machine (through a symbolic link, or in another
    /// letter case where the file system ignores it), else the longest relative path it ends
    /// in (`/w/src/main.rs` matches `src/main.rs`, as a build with remapped paths records it).
    /// It never matches the absolute path of another file. A file that the image's source map
    /// leads to is absolute here, so a file of the same name in another project does not match
    /// it. `..` components are resolved by the file system, in `file` and in the debug info
    /// (`/w/src/../x.rs` is `/w/x.rs` unless `src` is a symbolic link); the recorded spelling
    /// matches too. What `file` means is asked anew on each call. A file that the debug info
    /// records under several names has the addresses of them all.
    /// When a suffix matches both the program's own files and dependency sources (Cargo
    /// registry and git checkouts, the standard library), only the program's own count. If
    /// paths are left that are not known to be one file, the lookup fails with
    /// [`SourceLookupError::AmbiguousFile`].
    ///
    /// When `line` has no code, the nearest following line of the same file that has code
    /// in a function containing `line` is used; [`LineAddresses::line`] reports the line
    /// actually used. A function contains `line` when its code for the file starts on
    /// `line` or earlier (an inlined copy counts on its own), so the slide never leaves
    /// the function (issue #785): a line between functions, such as a doc comment or an
    /// attribute above a `fn`, has no code. A function whose start is unknown is taken to
    /// contain `line`. Each function
    /// fragment, inlined instance and innermost lexical block with statement rows for that
    /// line (an inlined copy, a generic instantiation, an `async fn`'s poll and resume
    /// paths) contributes its first statement address; a line re-entered later in the same
    /// block adds none.
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::InvalidLine`] for line 0, [`SourceLookupError::UnknownFile`]
    /// or [`SourceLookupError::AmbiguousFile`] when `file` matches no or several paths,
    /// [`SourceLookupError::NoCodeAtOrAfterLine`] when `line` is past the file's last line
    /// with code, [`SourceLookupError::NoCodeInEnclosingFunction`] when `line` has no code
    /// and no function containing it has code after it, and [`SourceLookupError::DebugInfo`] when the DWARF sections cannot be
    /// loaded. Units that cannot be parsed are skipped rather than failing the lookup (see
    /// [`BinaryImage::skipped_debug_info`]).
    pub fn line_addresses(&self, file: &str, line: u32) -> Result<LineAddresses, SourceLookupError>
    {
        if line == 0 {
            return Err(SourceLookupError::InvalidLine { line });
        }
        let query = SourceQuery::new(file);
        let mut matches = self.source_matches(&query)?;
        only_one_file(&query, [&mut matches])?;
        let mut names = self.addresses_in(&matches, line)?.into_iter();
        let mut found = names.next().ok_or(SourceLookupError::UnknownFile { query: query.given })?;
        for other in names {
            found.addresses.extend(other.addresses);
        }
        found.addresses.sort_unstable();
        found.addresses.dedup();
        Ok(found)
    }

    /// The entries of this image's line index that `query` matches, for [`only_one_file`] and
    /// [`addresses_in`](Self::addresses_in).
    pub(crate) fn source_matches(&self, query: &SourceQuery) -> Result<Vec<SourceMatch>, SourceLookupError>
    {
        Ok(self.line_index()?.matches(query, self.sources()))
    }

    /// The addresses of `line` in the one file `matches` are, as
    /// [`line_addresses`](Self::line_addresses) finds them, for each name of the file that has
    /// some. A line without code slides to the same line under every name.
    pub(crate) fn addresses_in(&self, matches: &[SourceMatch], line: u32) -> Result<Vec<LineAddresses>, SourceLookupError>
    {
        let index = self.line_index()?;
        let mut found: Vec<LineAddresses> = matches
            .iter()
            .filter_map(|file| {
                let (line, addresses) = self.first_line_with_code(index, file.index, line)?;
                Some(LineAddresses {
                    file: file.path.clone(),
                    line,
                    addresses,
                })
            })
            .collect();
        if let Some(used) = found.iter().map(|found| found.line).min() {
            found.retain(|found| found.line == used);
            return Ok(found);
        }
        let last_lines = matches
            .iter()
            .filter_map(|file| index.lines[file.index as usize].keys().next_back());
        let last_line = last_lines.max().copied().unwrap_or(0);
        let file = matches.first().map(|file| file.path.clone()).unwrap_or_default();
        Err(if line <= last_line {
            SourceLookupError::NoCodeInEnclosingFunction { file, line }
        } else {
            SourceLookupError::NoCodeAtOrAfterLine { file, line, last_line }
        })
    }

    /// The first line of file `id` at or after `line` with an address mapped in this image (a
    /// line whose rows all lie outside the image's segments has no code here), keeping on a
    /// later line only the addresses of functions that contain `line`.
    fn first_line_with_code(&self, index: &LineIndex, id: u32, line: u32) -> Option<(u32, Vec<Address>)>
    {
        index.lines[id as usize].range(line..).find_map(|(&used, addresses)| {
            let mut addresses: Vec<Address> = addresses
                .iter()
                .filter(|&&address| used == line || index.begins_by(id, address, line))
                .filter_map(|&address| self.runtime_address(address))
                .collect();
            addresses.sort_unstable();
            addresses.dedup();
            (!addresses.is_empty()).then_some((used, addresses))
        })
    }

    /// The path of a file that `file`, which matches none, may name: one of the program's own,
    /// with the same file name, recorded through `..` in a directory that is unknown here.
    pub(crate) fn unresolved_source_like(&self, file: &str) -> Option<&str>
    {
        self.line_index().ok()?.unresolved_like(file)
    }

    /// The source line containing `address`, from the line-table row that covers it, and
    /// every address range of that line in the same line-table sequence and the same
    /// function fragment (one sequence can hold several functions, such as two
    /// instantiations of a generic function, or the cold parts of several split functions,
    /// that share line numbers; a split function's hot and cold parts are separate
    /// fragments).
    ///
    /// Returns `Ok(None)` when the address is outside the image, outside every line-table
    /// sequence, or in a row with no source line (line 0, compiler-generated code).
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::DebugInfo`] when the DWARF sections cannot be loaded.
    pub fn line_at_address(&self, address: Address) -> Result<Option<AddressLine>, SourceLookupError>
    {
        let Some(file_address) = self.file_address(address) else {
            return Ok(None);
        };
        let index = self.line_index()?;
        let Some((sequence, at)) = index.row_at(file_address) else {
            return Ok(None);
        };
        let row = sequence.rows[at];
        if row.line == 0 {
            return Ok(None);
        }
        let key = (row.file, row.line);
        let ranges = self.runtime_ranges(line_ranges(sequence, index.function_bounds(file_address), |row| {
            (row.file, row.line) == key
        }));
        Ok(Some(AddressLine {
            file: index.files[row.file as usize].clone(),
            line: row.line,
            column: (row.column != 0).then_some(row.column),
            ranges,
        }))
    }

    /// The statement containing `address`, for choosing where a source-line step stops.
    ///
    /// Like [`line_at_address`](Self::line_at_address), except that only `is_stmt` rows
    /// start a line: a row without `is_stmt` (optimised code interleaving the
    /// instructions of several lines) belongs to the line of the closest `is_stmt` row
    /// before it in its sequence, so a step does not stop there. A sequence that starts
    /// with rows that are not statements keeps their own lines until its first statement.
    /// The reported `line` and `ranges` are that statement's; `column` is the statement
    /// row's.
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::DebugInfo`] when the DWARF sections cannot be loaded.
    pub fn statement_at_address(&self, address: Address) -> Result<Option<AddressLine>, SourceLookupError>
    {
        let Some(file_address) = self.file_address(address) else {
            return Ok(None);
        };
        let index = self.line_index()?;
        let Some((sequence, at)) = index.row_at(file_address) else {
            return Ok(None);
        };
        let Some((key, column)) = index.statement_at(sequence, at) else {
            return Ok(None);
        };
        let ranges = self.runtime_ranges(index.statement_ranges(sequence, key, file_address));
        Ok(Some(AddressLine {
            file: index.files[key.0 as usize].clone(),
            line: key.1,
            column: (column != 0).then_some(column),
            ranges,
        }))
    }

    /// File virtual ranges as runtime ranges; a range outside the image is dropped.
    fn runtime_ranges(&self, ranges: Vec<Range<u64>>) -> Vec<Range<Address>>
    {
        ranges
            .into_iter()
            .filter_map(|range| Some(self.runtime_address(range.start)?..self.runtime_address(range.end - 1)? + 1))
            .collect()
    }
}

/// Every `[start, end)` of `sequence` whose row starts within `function` and is matched
/// by `matches`, adjacent ranges merged, sorted by start. `matches` sees each such row
/// with a following row, in address order.
fn line_ranges(sequence: &LineSequence, function: Range<u64>, mut matches: impl FnMut(&LineRow) -> bool) -> Vec<Range<u64>>
{
    let rows = &sequence.rows;
    let from = rows.partition_point(|row| row.address < function.start);
    let to = rows.partition_point(|row| row.address < function.end);
    let mut ranges: Vec<Range<u64>> = Vec::new();
    for pair in rows[from..(to + 1).min(rows.len())].windows(2) {
        let (start, next) = (pair[0], pair[1]);
        if !matches(&start) || start.address >= next.address {
            continue;
        }
        let end = next.address.min(function.end);
        match ranges.last_mut() {
            Some(last) if last.end == start.address => last.end = end,
            _ => ranges.push(start.address..end),
        }
    }
    ranges
}

/// The skips of the line and function indexes together, sorted and distinct: a unit that
/// neither index could load is reported once.
pub(crate) fn merge_skipped(lines: &[SkippedDebugInfo], functions: &[SkippedDebugInfo]) -> Vec<SkippedDebugInfo>
{
    let mut skipped: Vec<SkippedDebugInfo> = lines.iter().chain(functions).cloned().collect();
    skipped.sort();
    skipped.dedup();
    skipped
}

/// Log every skipped part of the debug info of `image`'s `kind` index.
pub(crate) fn warn_skipped(image: &BinaryImage, kind: &str, skipped: &[SkippedDebugInfo])
{
    for skip in skipped {
        tracing::warn!(
            image = %image.path().display(),
            unit_offset = ?skip.unit_offset,
            reason = %skip.reason,
            "skipped unreadable debug info while building the {kind} index"
        );
    }
}

// ---- Synthetic DWARF and tests ----
/// Synthetic DWARF for index tests, written with `gimli::write`.
#[cfg(test)]
pub(crate) mod synthetic
{
    use std::collections::HashMap;
    use std::sync::Arc;

    use gimli::write::{
        Address, AttributeValue, DwarfUnit, EndianVec, LineProgram, LineString, Range, RangeList, Sections, UnitEntryId,
    };
    use gimli::{
        DW_AT_comp_dir, DW_AT_entry_pc, DW_AT_language, DW_AT_linkage_name, DW_AT_name, DW_AT_ranges, DW_LANG_Rust,
        DW_TAG_namespace, DW_TAG_subprogram, DwAt, Encoding, EndianArcSlice, Format, LineEncoding, LittleEndian,
        RunTimeEndian, SectionId,
    };

    use super::OwnedDwarf;

    /// DWARF 4, 64-bit addresses: what rustc emits on macOS.
    pub(crate) const ENCODING: Encoding = Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    };

    /// How the subprograms of a unit are named, besides `DW_AT_name`.
    pub(crate) enum Naming
    {
        /// By a `DW_AT_linkage_name`, the same as `DW_AT_name`.
        Linkage,
        /// By this namespace around them, in a Rust unit, as full debug info names a
        /// `#[no_mangle]` function.
        Namespace(&'static str),
        /// By nothing else, in a Rust unit: line tables only.
        Bare,
    }

    /// One compilation unit to write.
    pub(crate) struct TestUnit
    {
        /// `DW_AT_comp_dir`, also the line program's directory 0.
        pub(crate) comp_dir: &'static str,
        /// Line-table rows `(address, line)` of one sequence in file `file` (relative to
        /// `comp_dir`), ending at `end`.
        pub(crate) file: &'static str,
        pub(crate) rows: Vec<(u64, u64)>,
        pub(crate) end: u64,
        /// More sequences `(rows, end)` in the same file, written after the first.
        pub(crate) more_sequences: Vec<(Vec<(u64, u64)>, u64)>,
        /// Row addresses (of any sequence) written without `is_stmt`.
        pub(crate) non_statements: Vec<u64>,
        /// Subprograms of the unit.
        pub(crate) functions: Vec<TestFunction>,
        pub(crate) naming: Naming,
        /// Extra attributes `(function name, attribute, value)` set on a subprogram after
        /// its usual ones (replacing an attribute it already has).
        pub(crate) attributes: Vec<(&'static str, DwAt, AttributeValue)>,
    }

    /// One subprogram: `(name, [start, end) ranges in listed order, DW_AT_entry_pc)`. The
    /// name is written as `DW_AT_name`, and more as [`TestUnit::naming`] says.
    pub(crate) type TestFunction = (&'static str, Vec<(u64, u64)>, Option<u64>);

    impl TestUnit
    {
        pub(crate) fn new(comp_dir: &'static str, file: &'static str) -> Self
        {
            Self {
                comp_dir,
                file,
                rows: Vec::new(),
                end: 0,
                more_sequences: Vec::new(),
                non_statements: Vec::new(),
                functions: Vec::new(),
                naming: Naming::Linkage,
                attributes: Vec::new(),
            }
        }
    }

    /// Written section bytes, by section.
    pub(crate) struct TestDwarf
    {
        pub(crate) sections: HashMap<SectionId, Vec<u8>>,
    }

    /// Write `units` (in order) to DWARF sections.
    pub(crate) fn write(units: &[TestUnit]) -> TestDwarf
    {
        let mut dwarf = gimli::write::Dwarf::new();
        for spec in units {
            let mut line_program = LineProgram::new(
                ENCODING,
                LineEncoding::default(),
                LineString::String(spec.comp_dir.into()),
                None,
                LineString::String(spec.file.into()),
                None,
            );
            let directory = line_program.default_directory();
            let file = line_program.add_file(LineString::String(spec.file.into()), directory, None);
            let first = (spec.rows.clone(), spec.end);
            for (rows, end) in std::iter::once(&first).chain(&spec.more_sequences) {
                let Some(&(base, _)) = rows.first() else {
                    continue;
                };
                line_program.begin_sequence(Some(Address::Constant(base)));
                for &(address, line) in rows {
                    let row = line_program.row();
                    row.address_offset = address - base;
                    row.file = file;
                    row.line = line;
                    row.is_statement = !spec.non_statements.contains(&address);
                    line_program.generate_row();
                }
                line_program.end_sequence(end - base);
            }
            let mut unit = DwarfUnit::new(ENCODING);
            unit.unit.line_program = line_program;
            let root = unit.unit.root();
            let entry = unit.unit.get_mut(root);
            entry.set(DW_AT_name, AttributeValue::String(spec.file.into()));
            entry.set(DW_AT_comp_dir, AttributeValue::String(spec.comp_dir.into()));
            if !matches!(spec.naming, Naming::Linkage) {
                entry.set(DW_AT_language, AttributeValue::Language(DW_LANG_Rust));
            }
            let parent = if let Naming::Namespace(name) = spec.naming {
                let namespace = unit.unit.add(root, DW_TAG_namespace);
                let entry = unit.unit.get_mut(namespace);
                entry.set(DW_AT_name, AttributeValue::String(name.into()));
                namespace
            } else {
                root
            };
            for (name, ranges, entry_pc) in &spec.functions {
                let list = RangeList(
                    ranges
                        .iter()
                        .map(|&(begin, end)| Range::StartEnd {
                            begin: Address::Constant(begin),
                            end: Address::Constant(end),
                        })
                        .collect(),
                );
                let list = unit.unit.ranges.add(list);
                let id: UnitEntryId = unit.unit.add(parent, DW_TAG_subprogram);
                let die = unit.unit.get_mut(id);
                die.set(DW_AT_name, AttributeValue::String((*name).into()));
                if matches!(spec.naming, Naming::Linkage) {
                    die.set(DW_AT_linkage_name, AttributeValue::String((*name).into()));
                }
                die.set(DW_AT_ranges, AttributeValue::RangeListRef(list));
                if let Some(entry_pc) = entry_pc {
                    die.set(DW_AT_entry_pc, AttributeValue::Address(Address::Constant(*entry_pc)));
                }
                for (_, attribute, value) in spec.attributes.iter().filter(|(function, ..)| function == name) {
                    die.set(*attribute, value.clone());
                }
            }
            dwarf.units.add(unit.unit);
        }
        let mut sections = Sections::new(EndianVec::new(LittleEndian));
        dwarf.write(&mut sections).expect("write DWARF");
        let mut bytes = HashMap::new();
        sections
            .for_each(|id, section| {
                bytes.insert(id, section.slice().to_vec());
                Ok::<_, gimli::Error>(())
            })
            .expect("collect sections");
        TestDwarf { sections: bytes }
    }

    /// Two units, `src/bad.rs` (function `bad_fn`, lines 3-4) and `src/good.rs` (function
    /// `good_fn` at `0x2000`, lines 7-8), where the first unit's header parses but its root
    /// entry does not. Returns the DWARF and the bad unit's `.debug_info` offset.
    pub(crate) fn corrupt_then_good() -> (OwnedDwarf, u64)
    {
        let mut bad = TestUnit::new("/w", "src/bad.rs");
        bad.rows = vec![(0x1000, 3), (0x1004, 4)];
        bad.end = 0x1008;
        bad.functions = vec![("bad_fn", vec![(0x1000, 0x1008)], None)];
        let mut good = TestUnit::new("/w", "src/good.rs");
        good.rows = vec![(0x2000, 7), (0x2008, 8)];
        good.end = 0x2010;
        good.functions = vec![("good_fn", vec![(0x2000, 0x2010)], None)];
        let mut written = write(&[bad, good]);
        // DWARF 4 unit header: 4-byte length, 2-byte version, 4-byte abbreviation offset,
        // 1-byte address size. The root entry's abbreviation code follows; 0x7f is not in
        // the table, so the header parses and the unit does not.
        written.corrupt_info(11, 0x7f);
        let dwarf = written.load();
        let mut units = dwarf.units();
        let header = units.next().expect("first header").expect("first unit");
        assert_eq!(header.offset().as_debug_info_offset().map(|offset| offset.0), Some(0));
        assert!(dwarf.unit(header).is_err(), "the first unit must fail to parse");
        assert!(
            units.next().expect("second header").is_some(),
            "the second unit must be found"
        );
        (dwarf, 0)
    }

    impl TestDwarf
    {
        /// Load the sections the way `BinaryImage` does.
        pub(crate) fn load(&self) -> OwnedDwarf
        {
            gimli::Dwarf::load(|id: SectionId| {
                let data = self.sections.get(&id).map_or(&[][..], Vec::as_slice);
                Ok::<_, gimli::Error>(EndianArcSlice::new(Arc::from(data), RunTimeEndian::Little))
            })
            .expect("load DWARF")
        }

        /// Overwrite one byte of `.debug_info`.
        pub(crate) fn corrupt_info(&mut self, offset: usize, byte: u8)
        {
            self.corrupt(SectionId::DebugInfo, offset, byte);
        }

        /// Overwrite one byte of section `id`.
        pub(crate) fn corrupt(&mut self, id: SectionId, offset: usize, byte: u8)
        {
            self.sections.get_mut(&id).expect("written section")[offset] = byte;
        }

        /// Offsets of the units of section `id` (`.debug_info` or `.debug_line`, both
        /// starting each unit with a 32-bit length), in order.
        pub(crate) fn unit_starts(&self, id: SectionId) -> Vec<usize>
        {
            let bytes = self.sections.get(&id).map_or(&[][..], Vec::as_slice);
            let mut starts = Vec::new();
            let mut next = 0;
            while next + 4 <= bytes.len() {
                starts.push(next);
                let length = u32::from_le_bytes(bytes[next..next + 4].try_into().expect("4 bytes"));
                next += 4 + length as usize;
            }
            starts
        }

        /// Make the line-program header of unit `unit` unparseable (an unknown version),
        /// leaving its `.debug_info` intact.
        pub(crate) fn corrupt_line_header(&mut self, unit: usize)
        {
            let start = self.unit_starts(SectionId::DebugLine)[unit];
            // The 2-byte version follows the 4-byte length.
            self.corrupt(SectionId::DebugLine, start + 4, 0x99);
            self.corrupt(SectionId::DebugLine, start + 5, 0);
        }

        /// Make the `.debug_info` unit header of unit `unit` unparseable (an unknown
        /// version), so neither it nor any later unit can be located.
        pub(crate) fn corrupt_unit_header(&mut self, unit: usize)
        {
            let start = self.unit_starts(SectionId::DebugInfo)[unit];
            self.corrupt(SectionId::DebugInfo, start + 4, 0x99);
            self.corrupt(SectionId::DebugInfo, start + 5, 0);
        }

        /// `.debug_info` offset of the subprogram DIE named `name`.
        pub(crate) fn subprogram_offset(&self, name: &str) -> usize
        {
            let dwarf = self.load();
            let mut units = dwarf.units();
            while let Some(header) = units.next().expect("unit header") {
                let base = header.offset().as_debug_info_offset().expect("info unit").0;
                let unit = dwarf.unit(header).expect("unit");
                let mut entries = unit.entries();
                while let Some((_, entry)) = entries.next_dfs().expect("entry") {
                    if entry.tag() != DW_TAG_subprogram {
                        continue;
                    }
                    let Some(value) = entry.attr_value(DW_AT_name).expect("name") else {
                        continue;
                    };
                    if dwarf.attr_string(&unit, value).ok().as_deref() == Some(name.as_bytes()) {
                        return base + entry.offset().0;
                    }
                }
            }
            panic!("no subprogram {name}");
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::super::source_map::tests::Scratch;
    use super::synthetic::{TestUnit, write};
    use super::*;

    /// The entries of `index` that a breakpoint in `query` gets.
    fn resolve_files(index: &LineIndex, query: &str, sources: &SourcePaths) -> Result<Vec<u32>, SourceLookupError>
    {
        let query = SourceQuery::new(query);
        let mut matches = index.matches(&query, sources);
        only_one_file(&query, [&mut matches])?;
        Ok(matches.iter().map(|found| found.index).collect())
    }

    /// The only entry of `index` that a breakpoint in `query` gets.
    fn resolve_file(index: &LineIndex, query: &str, sources: &SourcePaths) -> Result<u32, SourceLookupError>
    {
        let files = resolve_files(index, query, sources)?;
        assert_eq!(files.len(), 1, "{query}: {files:?}");
        Ok(files[0])
    }

    #[test]
    fn push_path_keeps_rooted_parts_and_joins_relative_ones()
    {
        let joined = |base: &str, part: &str| {
            let mut path = base.to_owned();
            push_path(&mut path, part);
            path
        };
        assert_eq!(joined("/build", "C:/src/main.rs"), "C:/src/main.rs");
        assert_eq!(joined("/build", "C:\\src\\main.rs"), "C:\\src\\main.rs");
        assert_eq!(joined("/build", "\\\\host\\share\\a.rs"), "\\\\host\\share\\a.rs");
        assert_eq!(joined("/build", "1:/src/main.rs"), "/build/1:/src/main.rs", "not a drive");
        assert_eq!(joined("C:\\build", "src\\a.rs"), "C:\\build\\src\\a.rs");
    }

    /// AC1 (issue #88, L4): a unit whose body does not parse is skipped; the good unit is
    /// still indexed and the skip is recorded.
    #[test]
    fn a_corrupt_unit_does_not_hide_the_good_one()
    {
        let (dwarf, bad_offset) = super::synthetic::corrupt_then_good();
        let lines = LineIndex::build(&dwarf, &[], &SourcePaths::default());
        let file = resolve_file(&lines, "good.rs", &SourcePaths::default()).expect("good.rs");
        assert_eq!(lines.files[file as usize], "/w/src/good.rs");
        assert_eq!(lines.lines[file as usize].get(&8), Some(&vec![0x2008]));
        assert!(matches!(
            resolve_file(&lines, "bad.rs", &SourcePaths::default()),
            Err(SourceLookupError::UnknownFile { .. })
        ));
        assert_eq!(lines.skipped().len(), 1, "{:?}", lines.skipped());
        assert_eq!(lines.skipped()[0].unit_offset, Some(bad_offset));
    }

    /// Issue #93: when the rows of a line program stop parsing part-way, the sequences
    /// completed before the error are kept and a `line program` skip is recorded.
    #[test]
    fn a_line_program_cut_short_keeps_its_completed_sequences()
    {
        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.rows = vec![(0x1000, 3), (0x1008, 4)];
        unit.end = 0x1010;
        unit.more_sequences = vec![(vec![(0x2000, 7), (0x2008, 8)], 0x2010)];
        let mut written = write(&[unit]);
        // Shorten the program by one byte: the final `DW_LNE_end_sequence` (opcode 0,
        // length 1, then the sub-opcode) loses its sub-opcode and no longer parses.
        let start = written.unit_starts(gimli::SectionId::DebugLine)[0];
        let line = written.sections.get_mut(&gimli::SectionId::DebugLine).expect(".debug_line");
        assert_eq!(&line[line.len() - 3..], &[0, 1, 1], "the program ends with end_sequence");
        let length = u32::from_le_bytes(line[start..start + 4].try_into().expect("4 bytes")) - 1;
        line[start..start + 4].copy_from_slice(&length.to_le_bytes());
        let dwarf = written.load();
        let lines = LineIndex::build(&dwarf, &[], &SourcePaths::default());
        assert_eq!(
            lines
                .sequences
                .iter()
                .map(|sequence| sequence.start..sequence.end)
                .collect::<Vec<_>>(),
            vec![0x1000..0x1010]
        );
        let file = resolve_file(&lines, "lib.rs", &SourcePaths::default()).expect("lib.rs");
        assert_eq!(lines.lines[file as usize].get(&4), Some(&vec![0x1008]));
        assert_eq!(lines.lines[file as usize].get(&8), None);
        assert_eq!(lines.skipped().len(), 1, "{:?}", lines.skipped());
        assert_eq!(lines.skipped()[0].unit_offset, Some(0));
        assert!(
            lines.skipped()[0].reason.starts_with("line program: "),
            "{:?}",
            lines.skipped()
        );
    }

    /// Issue #93: the skips of both indexes are merged sorted, and a skip both report is
    /// kept once.
    #[test]
    fn skips_of_both_indexes_are_merged_and_deduplicated()
    {
        let skip = |unit_offset, reason: &str| SkippedDebugInfo {
            unit_offset,
            reason: reason.to_owned(),
        };
        let lines = [skip(Some(0x40), "unit: bad"), skip(Some(0x10), "line program: eof")];
        let functions = [
            skip(Some(0x40), "unit: bad"),
            skip(None, "unit header: bad"),
            skip(Some(0x10), "DIE tree: eof"),
        ];
        assert_eq!(
            merge_skipped(&lines, &functions),
            vec![
                skip(None, "unit header: bad"),
                skip(Some(0x10), "DIE tree: eof"),
                skip(Some(0x10), "line program: eof"),
                skip(Some(0x40), "unit: bad"),
            ]
        );
    }

    /// AC2 (issue #88, L5): two spellings of one path are one file, found by an absolute
    /// and by a suffix query, with the addresses of both units.
    #[test]
    fn two_spellings_of_one_file_are_one_file()
    {
        let mut first = TestUnit::new("/w/.", "src/lib.rs");
        first.rows = vec![(0x1000, 5)];
        first.end = 0x1004;
        let mut second = TestUnit::new("/w", "src//lib.rs");
        second.rows = vec![(0x2000, 5)];
        second.end = 0x2004;
        let dwarf = write(&[first, second]).load();
        let lines = LineIndex::build(&dwarf, &[], &SourcePaths::default());
        for query in ["/w/src/lib.rs", "/w/./src/lib.rs", "src/lib.rs", "lib.rs"] {
            let file =
                resolve_file(&lines, query, &SourcePaths::default()).unwrap_or_else(|error| panic!("{query}: {error}"));
            assert_eq!(lines.files[file as usize], "/w/src/lib.rs", "{query}");
            assert_eq!(lines.lines[file as usize].get(&5), Some(&vec![0x1000, 0x2000]), "{query}");
        }
    }

    fn index(paths: &[&str]) -> LineIndex
    {
        LineIndex {
            files: paths.iter().map(|path| (*path).to_owned()).collect(),
            sequences: Vec::new(),
            max_ends: Vec::new(),
            lines: paths.iter().map(|_| BTreeMap::from([(1, vec![0x1000])])).collect(),
            first_lines: HashMap::new(),
            boundaries: Vec::new(),
            parent_spellings: BTreeMap::new(),
            skipped: Vec::new(),
        }
    }

    #[test]
    fn suffix_matching_respects_component_boundaries()
    {
        let index = index(&["/w/src/macos.rs", "/w/src/os.rs", "/w/a/src/main.rs", "/w/b/src/main.rs"]);
        assert_eq!(resolve_file(&index, "os.rs", &SourcePaths::default()), Ok(1));
        assert_eq!(resolve_file(&index, "macos.rs", &SourcePaths::default()), Ok(0));
        assert_eq!(resolve_file(&index, "src/os.rs", &SourcePaths::default()), Ok(1));
        assert_eq!(resolve_file(&index, "a/src/main.rs", &SourcePaths::default()), Ok(2));
        assert_eq!(resolve_file(&index, "/w/b/src/main.rs", &SourcePaths::default()), Ok(3));
        assert_eq!(
            resolve_file(&index, "s.rs", &SourcePaths::default()),
            Err(SourceLookupError::UnknownFile { query: "s.rs".into() })
        );
        assert_eq!(
            resolve_file(&index, "/src/os.rs", &SourcePaths::default()),
            Err(SourceLookupError::UnknownFile {
                query: "/src/os.rs".into()
            })
        );
        assert_eq!(
            resolve_file(&index, "src/main.rs", &SourcePaths::default()),
            Err(SourceLookupError::AmbiguousFile {
                query: "src/main.rs".into(),
                candidates: vec!["/w/a/src/main.rs".into(), "/w/b/src/main.rs".into()],
            })
        );
    }

    /// Issue #1545: a file recorded through `..` is found by its plain path, and by the recorded
    /// spelling, whole or its end. Two spellings are one file, and another file of the same
    /// name is not mixed up with it. A path through a directory that is not here stays as
    /// recorded, and only its spelling finds it.
    #[test]
    fn a_path_recorded_through_a_parent_directory_is_the_file_it_leads_to()
    {
        let here = env!("CARGO_MANIFEST_DIR");
        let units = [
            ("src/symbols/../lib.rs", 0x1000),
            ("src/session/../lib.rs", 0x2000),
            ("src/symbols/lib.rs", 0x3000),
        ];
        let mut units: Vec<TestUnit> = units
            .into_iter()
            .map(|(file, address)| {
                let mut unit = TestUnit::new(here, file);
                unit.rows = vec![(address, 5)];
                unit.end = address + 4;
                unit
            })
            .collect();
        let mut gone = TestUnit::new("/no/such/directory", "src/../gone.rs");
        gone.rows = vec![(0x4000, 5)];
        gone.end = 0x4004;
        units.push(gone);
        let sources = SourcePaths::default();
        let lines = LineIndex::build(&write(&units).load(), &[], &sources);
        let find = |query: &str| {
            let file = resolve_file(&lines, query, &sources)? as usize;
            Ok((lines.files[file].clone(), lines.lines[file][&5].clone()))
        };
        let plain = format!("{here}/src/lib.rs");
        for query in [
            &plain,
            &format!("{here}/src/symbols/../lib.rs"),
            &format!("{here}/src/values/../lib.rs"),
            "ferros-core/src/lib.rs",
            "src/lib.rs",
            "symbols/../lib.rs",
            "../lib.rs",
        ] {
            assert_eq!(find(query), Ok((plain.clone(), vec![0x1000, 0x2000])), "{query}");
        }
        let nested = format!("{here}/src/symbols/lib.rs");
        assert_eq!(find(&nested), Ok((nested.clone(), vec![0x3000])));
        assert!(
            matches!(find("lib.rs"), Err(SourceLookupError::AmbiguousFile { candidates, .. })
            if candidates == [plain, nested])
        );

        let recorded = "/no/such/directory/src/../gone.rs";
        for query in [recorded, "gone.rs", "src/../gone.rs"] {
            assert_eq!(find(query), Ok((recorded.to_owned(), vec![0x4000])), "{query}");
        }
        let plain = "/no/such/directory/gone.rs";
        assert_eq!(
            find(plain),
            Err(SourceLookupError::UnknownFile { query: plain.into() }),
            "nobody can tell without the directories"
        );
        assert_eq!(lines.unresolved_like(plain), Some(recorded));
        assert_eq!(lines.unresolved_like("/no/such/directory/lib.rs"), None);
    }

    /// Issue #1545: an absolute path finds a file recorded under another name of it, before a
    /// shorter relative path that also fits. A file recorded under two names is found whole by
    /// each, by a third, and by a suffix. Another file with the same name is not it.
    #[test]
    fn a_file_is_found_under_every_name()
    {
        let scratch = Scratch::new("same-file");
        scratch.file("real", "x.rs");
        scratch.file("other", "x.rs");
        for link in ["one", "two"] {
            scratch.link("real", link);
        }
        let (real, one, two) = (scratch.path("real/x.rs"), scratch.path("one/x.rs"), scratch.path("two/x.rs"));
        let sources = SourcePaths::default();
        let files = index(&["real/x.rs", &scratch.path("other/x.rs"), &one]);
        assert_eq!(resolve_file(&files, &real, &sources), Ok(2));
        assert_eq!(resolve_file(&files, &two, &sources), Ok(2));
        assert_eq!(resolve_file(&files, &scratch.path("gone/real/x.rs"), &sources), Ok(0));

        let files = index(&[&one, &scratch.path("other/x.rs"), &two]);
        for query in [&real, &one, &two, "one/x.rs", "two/x.rs", "real/x.rs"] {
            let expected = if query == "real/x.rs" {
                Err(SourceLookupError::UnknownFile { query: query.into() })
            } else {
                Ok(vec![0, 2])
            };
            assert_eq!(resolve_files(&files, query, &sources), expected, "{query}");
        }
        assert_eq!(
            resolve_files(&files, "x.rs", &sources),
            Err(SourceLookupError::AmbiguousFile {
                query: "x.rs".into(),
                candidates: vec![one, scratch.path("other/x.rs"), two],
            })
        );
    }

    /// Issue #1545: in a workspace reached through a link, one unit names a file directly and
    /// another through `..` after a second link. The first path keeps the workspace's link and
    /// the other loses it, and both are found by either name.
    #[test]
    fn a_link_to_the_workspace_and_one_inside_it_leave_one_file()
    {
        let scratch = Scratch::new("workspace");
        scratch.file("real/deep/dir", "y.rs");
        scratch.file("real/deep", "x.rs");
        scratch.file("real/app", "y.rs");
        scratch.link("real", "workspace");
        scratch.link("real/deep/dir", "real/app/link");
        let directory: &'static str = Box::leak(scratch.path("workspace").into_boxed_str());
        let units = [("deep/x.rs", 0x1000), ("app/link/../x.rs", 0x2000)].map(|(file, address)| {
            let mut unit = TestUnit::new(directory, file);
            unit.rows = vec![(address, 5)];
            unit.end = address + 4;
            unit
        });
        let sources = SourcePaths::default();
        let lines = LineIndex::build(&write(&units).load(), &[], &sources);
        assert_eq!(lines.files.len(), 2, "{:?}", lines.files);
        for query in [
            &scratch.path("workspace/deep/x.rs"),
            &scratch.path("real/deep/x.rs"),
            &scratch.path("workspace/app/link/../x.rs"),
            "deep/x.rs",
            "x.rs",
        ] {
            assert_eq!(
                resolve_files(&lines, query, &sources).map(|files| files.len()),
                Ok(2),
                "{query}"
            );
        }
    }

    /// Issue #1545: what a typed path means is asked each time, and what a recorded one meant is
    /// kept. After a link is repointed, its name finds the new file, or is ambiguous when it is
    /// itself the recorded name of the old one. After it is removed it finds nothing, unless it
    /// is a recorded name.
    #[test]
    fn a_repointed_link_never_leads_to_the_old_file()
    {
        let scratch = Scratch::new("repointed");
        for version in ["v1", "v2"] {
            scratch.file(version, "x.rs");
            scratch.file(&format!("{version}/sub"), "y.rs");
        }
        scratch.link("v1", "cur");
        scratch.link("v1/sub", "sub");
        let (first, second) = (scratch.path("v1/x.rs"), scratch.path("v2/x.rs"));
        let (cur, parent) = (scratch.path("cur/x.rs"), scratch.path("sub/../x.rs"));
        let sources = SourcePaths::default();
        let files = index(&[&first, &second]);
        // A program built through the link, whose other name ferros asked for before the change.
        let built = SourcePaths::default();
        let through_link = index(&[&cur, &second]);
        for query in [&cur, &parent] {
            assert_eq!(resolve_file(&files, query, &sources), Ok(0), "{query}");
            assert_eq!(resolve_file(&through_link, query, &built), Ok(0), "{query}");
        }

        scratch.link("v2", "cur");
        scratch.link("v2/sub", "sub");
        for query in [&cur, &parent] {
            assert_eq!(resolve_file(&files, query, &sources), Ok(1), "{query}");
        }
        assert_eq!(resolve_file(&through_link, &first, &built), Ok(0));
        assert_eq!(resolve_file(&through_link, &second, &built), Ok(1));
        assert_eq!(resolve_file(&through_link, &parent, &built), Ok(1));
        assert_eq!(
            resolve_file(&through_link, &cur, &built),
            Err(SourceLookupError::AmbiguousFile {
                query: cur.clone(),
                candidates: vec![cur.clone(), second],
            })
        );

        std::fs::remove_file(scratch.path("cur")).expect("remove a link");
        std::fs::remove_file(scratch.path("sub")).expect("remove a link");
        for query in [&cur, &parent] {
            let unknown = Err(SourceLookupError::UnknownFile { query: query.clone() });
            assert_eq!(resolve_file(&files, query, &sources), unknown, "{query}");
        }
        assert_eq!(resolve_file(&through_link, &cur, &built), Ok(0));
    }

    /// Issue #1545: a full path is not a short suffix, so the program's own files do not win over
    /// a dependency's there (issue #772). After a recorded dependency source is replaced by a link
    /// to one of the program's files, its path means both.
    #[test]
    fn a_full_path_of_a_dependency_source_is_not_taken_by_the_programs_own_file()
    {
        let scratch = Scratch::new("own");
        let directory = ".cargo/registry/src/index.crates.io-1/a-1.0.0/src";
        scratch.file(directory, "x.rs");
        scratch.file("own", "x.rs");
        let (dependency, own) = (scratch.path(&format!("{directory}/x.rs")), scratch.path("own/x.rs"));
        let sources = SourcePaths::default();
        let files = index(&[&dependency, &own]);
        assert_eq!(resolve_file(&files, &dependency, &sources), Ok(0));
        scratch.link("own/x.rs", &format!("{directory}/x.rs"));
        assert_eq!(
            resolve_file(&files, &dependency, &sources),
            Err(SourceLookupError::AmbiguousFile {
                query: dependency.clone(),
                candidates: vec![dependency, own.clone()],
            })
        );
        assert_eq!(resolve_file(&files, &own, &sources), Ok(1));
        assert_eq!(resolve_file(&files, "x.rs", &sources), Ok(1));
    }

    /// Issue #1545: a query with `..` has two texts, and two relative paths can match them
    /// equally closely. They are two files, whichever comes first.
    #[test]
    fn relative_paths_that_match_equally_are_ambiguous()
    {
        let scratch = Scratch::new("ties");
        scratch.file("a/b/c", "y.rs");
        let query = scratch.path("a/b/c/../x.rs");
        let sources = SourcePaths::default();
        for paths in [["c/../x.rs", "a/b/x.rs"], ["a/b/x.rs", "c/../x.rs"]] {
            assert_eq!(
                resolve_file(&index(&paths), &query, &sources),
                Err(SourceLookupError::AmbiguousFile {
                    query: query.clone(),
                    candidates: vec!["a/b/x.rs".into(), "c/../x.rs".into()],
                })
            );
        }
        assert_eq!(resolve_file(&index(&["b/c/../x.rs", "a/b/x.rs"]), &query, &sources), Ok(0));
    }

    /// Issue #1451: an absolute path matches the relative path a remapped build records.
    /// An equal path wins, then the longest relative one, also over the #772 rule.
    #[test]
    fn an_absolute_path_matches_the_longest_relative_path()
    {
        let relative = index(&["src/main.rs", "b/src/main.rs", "/other/w/src/main.rs", ""]);
        assert_eq!(resolve_file(&relative, "/w/src/main.rs", &SourcePaths::default()), Ok(0));
        assert_eq!(resolve_file(&relative, "/w/./b//src/main.rs", &SourcePaths::default()), Ok(1));
        assert_eq!(
            resolve_file(&relative, "/other/w/src/main.rs", &SourcePaths::default()),
            Ok(2)
        );
        // Whole components only, and the relative path must fit whole.
        for query in ["/w/b/xsrc/main.rs", "/main.rs", "/w/src/lib.rs", "/"] {
            assert_eq!(
                resolve_file(&relative, query, &SourcePaths::default()),
                Err(SourceLookupError::UnknownFile { query: query.into() })
            );
        }
        // A relative query still matches by its own components.
        assert!(matches!(
            resolve_file(&relative, "src/main.rs", &SourcePaths::default()),
            Err(SourceLookupError::AmbiguousFile { .. })
        ));

        let dependency = "/Users/me/.cargo/registry/src/index.crates.io-1/a-1.0.0/src/lib.rs";
        assert_eq!(
            resolve_file(&index(&["src/lib.rs", dependency]), dependency, &SourcePaths::default()),
            Ok(1)
        );
    }

    /// Issue #772: a suffix matching the program's own file and dependency sources picks
    /// the program's own; among dependency sources alone it stays ambiguous.
    #[test]
    fn a_short_suffix_prefers_the_programs_own_file_over_dependency_sources()
    {
        let index = index(&[
            "/Users/me/.cargo/registry/src/index.crates.io-1/hashbrown-0.17.1/src/lib.rs",
            "/cargo/deps/compact_str-0.10.0/src/lib.rs",
            "/rustc/abc/library/core/src/lib.rs",
            "/Users/me/app/src/lib.rs",
            "/Users/me/.cargo/registry/src/index.crates.io-1/a-1.0.0/src/mod.rs",
            "/Users/me/.cargo/git/checkouts/b-123/src/mod.rs",
        ]);
        assert_eq!(resolve_file(&index, "src/lib.rs", &SourcePaths::default()), Ok(3));
        assert_eq!(resolve_file(&index, "lib.rs", &SourcePaths::default()), Ok(3));
        assert_eq!(
            resolve_file(&index, "hashbrown-0.17.1/src/lib.rs", &SourcePaths::default()),
            Ok(0)
        );
        assert!(
            matches!(resolve_file(&index, "mod.rs", &SourcePaths::default()), Err(SourceLookupError::AmbiguousFile { ref candidates, .. }) if candidates.len() == 2)
        );
    }

    /// Issue #766: a line's canonical address is its first `is_stmt` row in each function
    /// fragment and inlined instance; a later `is_stmt` row of the line in the same one (a
    /// second column of one statement) adds none.
    #[test]
    fn canonical_address_is_the_first_statement_row_of_each_instance()
    {
        let row = |address, line, is_stmt| LineRow {
            address,
            file: 0,
            line,
            column: 1,
            is_stmt,
            prologue_end: false,
            end_sequence: false,
        };
        let mut end = row(0x40, 0, false);
        end.end_sequence = true;
        let sequence = LineSequence {
            start: 0x0,
            end: 0x40,
            rows: vec![
                row(0x0, 5, false),
                row(0x4, 5, true),
                row(0x8, 5, true),
                row(0x10, 6, true),
                row(0x20, 0, true),
                row(0x30, 5, true),
                end,
            ],
        };
        let mut lines = vec![BTreeMap::new()];
        index_statements(&mut lines, &mut HashMap::new(), &HashMap::new(), &sequence, &[], &[], &[]);
        assert_eq!(lines[0].get(&5), Some(&vec![0x4]));
        assert_eq!(lines[0].get(&6), Some(&vec![0x10]));
        assert_eq!(lines[0].get(&0), None);

        // A fragment boundary (two copies of a one-line function laid out back to back in
        // one sequence) starts a new instance.
        let mut lines = vec![BTreeMap::new()];
        index_statements(
            &mut lines,
            &mut HashMap::new(),
            &HashMap::new(),
            &sequence,
            &[0x0, 0x8],
            &[],
            &[],
        );
        assert_eq!(lines[0].get(&5), Some(&vec![0x4, 0x8]));

        // So does an inlined copy, and the rows after it are back in the outer instance.
        let scopes = [(0x8..0x10, 1), (0x30..0x34, 2)];
        let mut lines = vec![BTreeMap::new()];
        index_statements(
            &mut lines,
            &mut HashMap::new(),
            &HashMap::new(),
            &sequence,
            &[],
            &scopes,
            &scopes,
        );
        assert_eq!(lines[0].get(&5), Some(&vec![0x4, 0x8, 0x30]));
        let scopes = [(0x8..0x10, 1), (0x30..0x34, 1)];
        let mut lines = vec![BTreeMap::new()];
        index_statements(
            &mut lines,
            &mut HashMap::new(),
            &HashMap::new(),
            &sequence,
            &[],
            &scopes,
            &scopes,
        );
        assert_eq!(lines[0].get(&5), Some(&vec![0x4, 0x8]), "two ranges of one inlined copy");

        // Issue #1243: a lexical block starts a new block for the line too, but not a new
        // instance; a block nested in it, then the outer block again, each get their own.
        let blocks = [(0x0..0x40, 1), (0x8..0x10, 2), (0x30..0x40, 1)];
        let mut lines = vec![BTreeMap::new()];
        index_statements(&mut lines, &mut HashMap::new(), &HashMap::new(), &sequence, &[], &[], &blocks);
        assert_eq!(
            lines[0].get(&5),
            Some(&vec![0x4, 0x8]),
            "the outer block's later row adds none"
        );
    }

    /// Issue #120 (5): rows without `is_stmt` do not start a line for a step. Line 5 at
    /// 0x1000 is interleaved with a non-statement row of line 7 (0x1004); line 6 at 0x1008
    /// is followed by a non-statement row of line 5 (0x100c). A step from line 5 runs
    /// through 0x1004 and stops at 0x1008, and 0x100c belongs to line 6's statement.
    #[test]
    fn a_line_step_ignores_rows_that_are_not_statements()
    {
        use super::super::functions::FunctionIndex;

        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.rows = vec![(0x1000, 5), (0x1004, 7), (0x1008, 6), (0x100c, 5), (0x1010, 8)];
        unit.end = 0x1014;
        unit.non_statements = vec![0x1004, 0x100c];
        unit.functions = vec![("f", vec![(0x1000, 0x1014)], None)];
        let dwarf = write(&[unit]).load();
        let functions = FunctionIndex::build(&dwarf, None);
        let index = LineIndex::build(&dwarf, functions.fragments(), &SourcePaths::default());
        let (sequence, at) = index.row_at(0x1000).expect("row");
        assert!(!sequence.rows[1].is_stmt, "the writer emits non-statement rows");

        // Every row: the display line splits line 5 at 0x1004 ...
        let key = (sequence.rows[at].file, sequence.rows[at].line);
        assert_eq!(
            line_ranges(sequence, index.function_bounds(0x1000), |row| (row.file, row.line) == key),
            vec![0x1000..0x1004, 0x100c..0x1010]
        );
        // ... statements only: line 5 runs on through the line-7 row to line 6.
        let (key, _) = index.statement_at(sequence, at).expect("statement");
        assert_eq!(index.statement_ranges(sequence, key, 0x1000), vec![0x1000..0x1008]);
        let (_, at) = index.row_at(0x100c).expect("row");
        let (key, _) = index.statement_at(sequence, at).expect("statement");
        assert_eq!(key.1, 6);
        assert_eq!(index.statement_ranges(sequence, key, 0x100c), vec![0x1008..0x1010]);
        let (_, at) = index.row_at(0x1004).expect("row");
        assert_eq!(index.statement_at(sequence, at).map(|(key, _)| key.1), Some(5));

        // A statement does not carry into the next function's leading non-statement rows,
        // even with no row exactly at the function's start.
        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.rows = vec![(0x2000, 3), (0x200c, 9), (0x2010, 10)];
        unit.end = 0x2014;
        unit.non_statements = vec![0x200c];
        unit.functions = vec![("f", vec![(0x2000, 0x2008)], None), ("g", vec![(0x2008, 0x2014)], None)];
        let dwarf = write(&[unit]).load();
        let functions = FunctionIndex::build(&dwarf, None);
        let index = LineIndex::build(&dwarf, functions.fragments(), &SourcePaths::default());
        let (sequence, at) = index.row_at(0x200c).expect("row");
        assert_eq!(index.statement_at(sequence, at).map(|(key, _)| key.1), Some(9));
    }

    /// A statement key, its column, and its ranges in one fragment.
    type Statement = ((u32, u32), u32, Vec<Range<u64>>);

    /// The statement lookup before issue #987, kept as the reference: statement keys of
    /// every row of the sequence, then the ranges of row `at`'s key within the fragment of
    /// `address`.
    fn reference_statement(index: &LineIndex, sequence: &LineSequence, at: usize, address: u64) -> Option<Statement>
    {
        let mut current: Option<((u32, u32), u32)> = None;
        let mut fragment = None;
        let keys: Vec<((u32, u32), u32)> = sequence
            .rows
            .iter()
            .map(|row| {
                let bounds = index.function_bounds(row.address);
                if fragment.as_ref() != Some(&bounds) {
                    current = None;
                    fragment = Some(bounds);
                }
                if row.is_stmt {
                    current = Some(((row.file, row.line), row.column));
                }
                current.unwrap_or(((row.file, row.line), row.column))
            })
            .collect();
        let (key, column) = keys[at];
        if key.1 == 0 {
            return None;
        }
        let function = index.function_bounds(address);
        let mut ranges: Vec<Range<u64>> = Vec::new();
        for (row, pair) in sequence.rows.windows(2).enumerate() {
            let (start, next) = (pair[0], pair[1]);
            if keys[row].0 != key || start.address >= next.address || !function.contains(&start.address) {
                continue;
            }
            let end = next.address.min(function.end);
            match ranges.last_mut() {
                Some(last) if last.end == start.address => last.end = end,
                _ => ranges.push(start.address..end),
            }
        }
        Some((key, column, ranges))
    }

    /// Issue #987: the fragment-scoped statement lookup matches the whole-sequence one at
    /// every address of a sequence holding several functions: hot and cold parts, a
    /// fragment boundary inside a row's range, leading non-statement rows, line 0, and a
    /// statement line repeated in other fragments.
    #[test]
    fn statement_lookup_matches_the_whole_sequence_scan_across_fragments()
    {
        use super::super::functions::FunctionIndex;

        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.rows = vec![
            (0x1000, 5),
            (0x1004, 7),
            (0x1008, 6),
            (0x100c, 5),
            (0x1010, 0),
            (0x1014, 5),
            // `g` starts at 0x1018, inside this row's range.
            (0x1016, 8),
            (0x101c, 9),
            (0x1020, 5),
            (0x1024, 3),
            (0x1028, 5),
            (0x1030, 3),
            (0x1038, 5),
        ];
        unit.end = 0x1040;
        unit.non_statements = vec![0x1004, 0x100c, 0x1016, 0x101c, 0x1028, 0x1038];
        unit.functions = vec![
            ("f", vec![(0x1000, 0x1018), (0x1030, 0x1038)], None),
            ("g", vec![(0x1018, 0x1024)], None),
            ("h", vec![(0x1024, 0x1030), (0x1038, 0x1040)], None),
        ];
        let dwarf = write(&[unit]).load();
        let functions = FunctionIndex::build(&dwarf, None);
        let index = LineIndex::build(&dwarf, functions.fragments(), &SourcePaths::default());
        let mut seen = 0;
        for address in 0x1000..0x1040 {
            let (sequence, at) = index.row_at(address).expect("row");
            let want = reference_statement(&index, sequence, at, address);
            let got = index
                .statement_at(sequence, at)
                .map(|(key, column)| (key, column, index.statement_ranges(sequence, key, address)));
            assert_eq!(got, want, "address {address:#x}");
            seen += usize::from(got.is_some());
        }
        assert!(seen > 0x30, "most addresses have a statement");
        // 0x1018 is in `g` but its row (0x1016) starts in `f`: the statement is `f`'s line
        // 5, and its ranges in `g` leave out that row, which starts outside `g`.
        let (sequence, at) = index.row_at(0x1018).expect("row");
        let (key, _) = index.statement_at(sequence, at).expect("statement");
        assert_eq!(key.1, 5);
        assert_eq!(index.statement_ranges(sequence, key, 0x1018), vec![0x1020..0x1024]);
    }

    /// Issue #987: with overlapping sequences, `row_at`'s binary search finds the first
    /// sequence (by start, then end) that contains the address, as a linear scan would.
    #[test]
    fn row_at_finds_the_first_overlapping_sequence()
    {
        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.rows = vec![(0x1000, 1), (0x1100, 2)];
        unit.end = 0x1200;
        unit.more_sequences = vec![
            (vec![(0x1010, 3)], 0x1020),
            (vec![(0x1150, 4)], 0x1300),
            (vec![(0x1400, 5)], 0x1410),
            (vec![(0x0f00, 6)], 0x0f10),
        ];
        let dwarf = write(&[unit]).load();
        let index = LineIndex::build(&dwarf, &[], &SourcePaths::default());
        assert_eq!(index.sequences.len(), 5);
        for address in 0x0e00..0x1500 {
            let want = index
                .sequences
                .iter()
                .find(|sequence| sequence.start <= address && address < sequence.end)
                .map(|sequence| {
                    (
                        sequence.start,
                        sequence.rows.partition_point(|row| row.address <= address) - 1,
                    )
                });
            let got = index.row_at(address).map(|(sequence, at)| (sequence.start, at));
            assert_eq!(got, want, "address {address:#x}");
        }
        assert_eq!(index.row_at(0x1250).map(|(sequence, _)| sequence.start), Some(0x1150));
        assert_eq!(index.row_at(0x1350), None);
    }

    #[test]
    fn function_bounds_split_a_sequence_at_fragment_starts()
    {
        let index = LineIndex::with_fragments(&[0x100..0x120, 0x120..0x140]);
        assert_eq!(index.function_bounds(0x110), 0x100..0x120);
        assert_eq!(index.function_bounds(0x120), 0x120..0x140);
        assert_eq!(index.function_bounds(0x150), 0x140..u64::MAX);
        assert_eq!(index.function_bounds(0x10), 0..0x100);
    }

    /// Issue #92: two split functions whose cold parts are laid out back to back in one
    /// sequence (`G.cold`, then `F.cold`) and share a file and line, with hot parts (and
    /// entries) elsewhere. `F` also has a `DW_AT_entry_pc` inside its hot part.
    fn split_functions() -> LineIndex
    {
        use super::super::functions::FunctionIndex;

        let mut unit = TestUnit::new("/w", "src/lib.rs");
        unit.rows = vec![(0x1000, 9), (0x1010, 9), (0x1020, 3), (0x1030, 3), (0x1040, 5)];
        unit.end = 0x1050;
        unit.functions = vec![
            ("g", vec![(0x1030, 0x1040), (0x1000, 0x1010)], None),
            ("f", vec![(0x1040, 0x1050), (0x1010, 0x1020)], Some(0x1048)),
            ("h", vec![(0x1020, 0x1030)], None),
        ];
        let dwarf = write(&[unit]).load();
        let functions = FunctionIndex::build(&dwarf, None);
        assert!(functions.skipped().is_empty(), "{:?}", functions.skipped());
        LineIndex::build(&dwarf, functions.fragments(), &SourcePaths::default())
    }

    /// AC1 (issue #92): adjacent cold fragments that share a file and line each get an
    /// address from the line map.
    #[test]
    fn adjacent_cold_fragments_each_get_an_address()
    {
        let lines = split_functions();
        let file = resolve_file(&lines, "lib.rs", &SourcePaths::default()).expect("lib.rs");
        assert_eq!(lines.lines[file as usize].get(&9), Some(&vec![0x1000, 0x1010]));
        // `h` follows `F.cold` with another line, and `g`'s hot part repeats line 3.
        assert_eq!(lines.lines[file as usize].get(&3), Some(&vec![0x1020, 0x1030]));
    }

    /// AC2 (issue #92): the bounds of an address in a cold fragment are that fragment's,
    /// and the bytes of a hot part before its `DW_AT_entry_pc` are bounded by the part.
    #[test]
    fn function_bounds_of_a_cold_fragment_is_the_fragment()
    {
        let lines = split_functions();
        assert_eq!(lines.function_bounds(0x1004), 0x1000..0x1010);
        assert_eq!(lines.function_bounds(0x1018), 0x1010..0x1020);
        assert_eq!(lines.function_bounds(0x1044), 0x1040..0x1050);
        assert_eq!(lines.function_bounds(0x104c), 0x1040..0x1050);
    }

    /// Issue #705: lines reached only through `DW_TAG_inlined_subroutine` `DW_AT_call_line`
    /// resolve to their call-site start addresses; adjacent calls on the same line merge,
    /// non-adjacent inlined copies stay distinct, and lines that already have a line-table
    /// statement in the same fragment do not gain a duplicate site.
    #[test]
    fn inlined_call_sites_resolve_lines_missing_from_line_table()
    {
        use gimli::write::{Address, AttributeValue, DwarfUnit, EndianVec, LineProgram, LineString, Sections};
        use gimli::{
            DW_AT_call_file, DW_AT_call_line, DW_AT_comp_dir, DW_AT_high_pc, DW_AT_linkage_name, DW_AT_low_pc, DW_AT_name,
            DW_TAG_inlined_subroutine, DW_TAG_subprogram, LineEncoding, LittleEndian,
        };

        let mut line_program = LineProgram::new(
            synthetic::ENCODING,
            LineEncoding::default(),
            LineString::String("/w".into()),
            None,
            LineString::String("src/main.rs".into()),
            None,
        );
        let dir = line_program.default_directory();
        let main_file = line_program.add_file(LineString::String("src/main.rs".into()), dir, None);
        let callee_file = line_program.add_file(LineString::String("src/callee.rs".into()), dir, None);
        let helper_file = line_program.add_file(LineString::String("src/helper.rs".into()), dir, None);

        // Line table has `main.rs:10` (prologue) at 0x1000 and `main.rs:20` (epilogue) at 0x1020;
        // everything in between belongs to `callee.rs` in the line table.
        line_program.begin_sequence(Some(Address::Constant(0x1000)));
        for &(addr, file, line) in &[
            (0x1000, main_file, 10),
            (0x1004, callee_file, 99),
            (0x1008, callee_file, 100),
            (0x100c, callee_file, 99),
            (0x1014, callee_file, 99),
            (0x1020, main_file, 20),
        ] {
            let row = line_program.row();
            row.address_offset = addr - 0x1000;
            row.file = file;
            row.line = line;
            row.is_statement = true;
            line_program.generate_row();
        }
        line_program.end_sequence(0x28);

        let mut unit = DwarfUnit::new(synthetic::ENCODING);
        unit.unit.line_program = line_program;
        let root = unit.unit.root();
        unit.unit
            .get_mut(root)
            .set(DW_AT_comp_dir, AttributeValue::String("/w".into()));
        let sub = unit.unit.add(root, DW_TAG_subprogram);
        {
            let die = unit.unit.get_mut(sub);
            die.set(DW_AT_name, AttributeValue::String("caller".into()));
            die.set(DW_AT_linkage_name, AttributeValue::String("caller".into()));
            die.set(DW_AT_low_pc, AttributeValue::Address(Address::Constant(0x1000)));
            die.set(DW_AT_high_pc, AttributeValue::Udata(0x28));
        }
        let add_inline = |unit: &mut DwarfUnit, file: gimli::write::FileId, line: u64, start: u64, size: u64| {
            let id = unit.unit.add(sub, DW_TAG_inlined_subroutine);
            let die = unit.unit.get_mut(id);
            die.set(DW_AT_call_file, AttributeValue::FileIndex(Some(file)));
            die.set(DW_AT_call_line, AttributeValue::Udata(line));
            die.set(DW_AT_low_pc, AttributeValue::Address(Address::Constant(start)));
            die.set(DW_AT_high_pc, AttributeValue::Udata(size));
        };
        // Two adjacent inlined calls on `main.rs:12` -> should merge to a single site at 0x1004.
        add_inline(&mut unit, main_file, 12, 0x1004, 4);
        add_inline(&mut unit, main_file, 12, 0x1008, 4);
        // Two non-adjacent inlined copies of `helper.rs:5` (a file with no line-table rows) -> both kept.
        add_inline(&mut unit, helper_file, 5, 0x100c, 4);
        add_inline(&mut unit, helper_file, 5, 0x1014, 4);
        // An inlined call on `main.rs:10` (already has a line-table statement at 0x1000) -> no duplicate site.
        add_inline(&mut unit, main_file, 10, 0x1018, 4);

        let mut dwarf_write = gimli::write::Dwarf::new();
        dwarf_write.units.add(unit.unit);
        let mut sections = Sections::new(EndianVec::new(LittleEndian));
        dwarf_write.write(&mut sections).expect("write");
        let mut bytes = std::collections::HashMap::new();
        sections
            .for_each(|id, section| {
                bytes.insert(id, section.slice().to_vec());
                Ok::<_, gimli::Error>(())
            })
            .expect("collect");
        let dwarf = synthetic::TestDwarf { sections: bytes }.load();
        let functions = super::super::functions::FunctionIndex::build(&dwarf, None);
        let index = LineIndex::build(&dwarf, functions.fragments(), &SourcePaths::default());
        assert!(index.skipped().is_empty(), "{:?}", index.skipped());

        let main_id = resolve_file(&index, "main.rs", &SourcePaths::default()).expect("main.rs");
        assert_eq!(index.lines[main_id as usize].get(&12), Some(&vec![0x1004]));
        assert_eq!(index.lines[main_id as usize].get(&10), Some(&vec![0x1000]));

        let helper_id = resolve_file(&index, "helper.rs", &SourcePaths::default()).expect("helper.rs");
        assert_eq!(index.lines[helper_id as usize].get(&5), Some(&vec![0x100c, 0x1014]));

        // Issue #785: each instance records its first line of the file; an inlined call
        // site takes its caller's (`caller` starts at `main.rs:10`).
        assert_eq!(index.first_lines.get(&(main_id, 0x1000)), Some(&10));
        assert_eq!(index.first_lines.get(&(main_id, 0x1004)), Some(&10));
        assert!(index.begins_by(main_id, 0x1004, 11));
        assert!(!index.begins_by(main_id, 0x1004, 9));
    }
}
