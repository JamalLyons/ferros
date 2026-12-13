//! Source files and functions of one image with line information, for listing before the
//! program runs (an "open file" or "go to function" picker).
//!
//! Both lists come from the image's cached indexes: source files from the line index (a
//! file counts when at least one statement row of a line program names it), functions
//! from the function index (concrete functions whose name normalizes to a path, see
//! `functions`) whose entry address falls in a line-table row with a source line. The
//! [`Session`](crate::Session) merges the lists of every searched image, dedupes,
//! filters, sorts and pages them ([`Session::source_files`](crate::Session::source_files),
//! [`Session::functions`](crate::Session::functions)).

use std::path::PathBuf;

use super::SourceLookupError;
use super::image::BinaryImage;
use super::lines::{LineIndex, LineSequence};
use crate::types::{Address, FrameOrigin};

/// A source file with line information, as [`Session::source_files`](crate::Session::source_files)
/// lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SourceFile
{
    /// Full path, normalized as the line index spells it (see the `lines` module
    /// documentation): the spelling a `file:line` breakpoint matches.
    pub path: String,
    /// Whose code the file holds, from its path ([`FrameOrigin::classify`]): the
    /// standard library's, a dependency's or the program's own.
    pub origin: FrameOrigin,
}

/// A function with line information, as [`Session::functions`](crate::Session::functions)
/// lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionSymbol
{
    /// Demangled name, generic arguments included where the linkage name has them
    /// (`my_crate::generic_identity::<u64>`, `<my_crate::Counter>::bump`).
    pub name: String,
    /// Normalized path, segments joined with `::`: what a function breakpoint matches
    /// (`my_crate::generic_identity`, `my_crate::Counter::bump`).
    pub path: String,
    /// Source file of the function's entry, normalized as [`SourceFile::path`].
    pub file: String,
    /// 1-based source line of the function's entry: usually its `fn` line, but the first
    /// line of its body for a function with no prologue.
    pub line: u32,
    /// Runtime address of the function's entry.
    pub entry: Address,
    /// Whose code the function is, from its name and file ([`FrameOrigin::classify`]).
    pub origin: FrameOrigin,
    /// The loader-reported path of the library that holds the function; `None` in the
    /// main executable.
    pub image: Option<PathBuf>,
}

impl SourceFile
{
    pub(crate) fn new(path: String) -> Self
    {
        let origin = FrameOrigin::classify(None, Some(&path));
        Self { path, origin }
    }
}

impl BinaryImage
{
    /// Every source file with at least one statement row in this image's line tables, in
    /// line-index order.
    pub(crate) fn source_file_paths(&self) -> Result<Vec<&str>, SourceLookupError>
    {
        Ok(self.line_index()?.files_with_lines().collect())
    }

    /// Every concrete function with a path whose entry has a source line, with that line,
    /// in entry order. `image` names the library holding this image (`None` for the main
    /// executable).
    pub(crate) fn function_symbols(&self, image: Option<&PathBuf>) -> Result<Vec<FunctionSymbol>, SourceLookupError>
    {
        let lines = self.line_index()?;
        let functions = self.function_index()?;
        let mut symbols = Vec::new();
        for (name, path, entry) in functions.named() {
            let Some((file, line)) = entry_line(lines, entry) else {
                continue;
            };
            let Some(runtime) = self.runtime_address(entry) else {
                continue;
            };
            let file = lines.files[file as usize].clone();
            symbols.push(FunctionSymbol {
                name: name.to_owned(),
                path,
                origin: FrameOrigin::classify(Some(name), Some(&file)),
                file,
                line,
                entry: runtime,
                image: image.cloned(),
            });
        }
        Ok(symbols)
    }
}

/// The `(file, line)` of the row holding `address`, or `None` without one or on line 0.
fn entry_line(lines: &LineIndex, address: u64) -> Option<(u32, u32)>
{
    // Sequences are sorted by start: search the last one starting at or below `address`
    // first, then fall back to the linear scan for overlapping sequences.
    let sequences = &lines.sequences;
    let below = sequences.partition_point(|sequence| sequence.start <= address);
    let found = below
        .checked_sub(1)
        .map(|at| &sequences[at])
        .filter(|sequence| address < sequence.end)
        .and_then(|sequence| row_in(sequence, address).map(|row| (sequence, row)))
        .or_else(|| lines.row_at(address));
    let (sequence, at) = found?;
    let row = sequence.rows[at];
    (row.line != 0).then_some((row.file, row.line))
}

fn row_in(sequence: &LineSequence, address: u64) -> Option<usize>
{
    sequence.rows.partition_point(|row| row.address <= address).checked_sub(1)
}
