//! Source files and functions with line information across the searched images, paged and
//! filtered, so a front end can open a file or go to a function before the program runs
//! (issue #848).
//!
//! The images are the ones a `file:line` or function breakpoint searches: the main
//! executable, then every loaded library with source debug information, in list order.
//! Each entry's [`FrameOrigin`](crate::types::FrameOrigin) says whether it is the
//! program's own, the standard library's or a dependency's.

use std::collections::HashSet;

use super::Session;
use crate::error::Result;
use crate::symbols::{FunctionSymbol, SourceFile};

impl Session
{
    /// Source files `start..start + count` of every searched image whose path contains
    /// `filter` (ignoring ASCII case; every file without one), sorted by path, and how
    /// many match. A file in several images is listed once. A `count` of `0` answers only
    /// the total.
    ///
    /// # Errors
    ///
    /// A state error unless stopped, as for [`Self::images`]; the main image's symbol
    /// loading error; or [`DebuggerError::SourceLookup`](crate::DebuggerError::SourceLookup)
    /// when its debug information cannot be read. A library's errors are never reported:
    /// the library is skipped.
    pub fn source_files(&mut self, filter: Option<&str>, start: usize, count: usize) -> Result<(usize, Vec<SourceFile>)>
    {
        self.require_stopped()?;
        let filter = Filter::new(filter);
        let images = self.searched_images()?;
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for (index, image) in images.iter().enumerate() {
            let found = match image.symbols.source_file_paths() {
                Ok(found) => found,
                Err(error) if index == 0 => return Err(error.into()),
                Err(_) => continue,
            };
            for path in found {
                if filter.matches(path) && seen.insert(path) {
                    paths.push(path.to_owned());
                }
            }
        }
        paths.sort_unstable();
        let total = paths.len();
        let page = paths.into_iter().skip(start).take(count).map(SourceFile::new).collect();
        Ok((total, page))
    }

    /// Functions `start..start + count` of every searched image whose name contains
    /// `filter` (ignoring ASCII case; every function without one), sorted by name, then
    /// file, line and entry, and how many match. Only functions whose entry has a source
    /// line are listed; one name at one `file:line` in several images is listed once,
    /// from the first image (the main executable before libraries). A `count` of `0`
    /// answers only the total.
    ///
    /// # Errors
    ///
    /// As for [`Self::source_files`].
    pub fn functions(&mut self, filter: Option<&str>, start: usize, count: usize) -> Result<(usize, Vec<FunctionSymbol>)>
    {
        self.require_stopped()?;
        let filter = Filter::new(filter);
        let images = self.searched_images()?;
        let mut seen = HashSet::new();
        let mut functions = Vec::new();
        for (index, image) in images.iter().enumerate() {
            let found = match image.symbols.function_symbols(image.library.as_ref()) {
                Ok(found) => found,
                Err(error) if index == 0 => return Err(error.into()),
                Err(_) => continue,
            };
            for function in found {
                if filter.matches(&function.name)
                    && seen.insert((function.name.clone(), function.file.clone(), function.line))
                {
                    functions.push(function);
                }
            }
        }
        functions.sort_by(|a, b| (&a.name, &a.file, a.line, a.entry).cmp(&(&b.name, &b.file, b.line, b.entry)));
        let total = functions.len();
        let page = functions.into_iter().skip(start).take(count).collect();
        Ok((total, page))
    }
}

/// A trimmed, lowercased substring filter; empty matches everything.
struct Filter(Option<String>);

impl Filter
{
    fn new(filter: Option<&str>) -> Self
    {
        Self(
            filter
                .map(str::trim)
                .filter(|filter| !filter.is_empty())
                .map(str::to_ascii_lowercase),
        )
    }

    fn matches(&self, text: &str) -> bool
    {
        self.0
            .as_deref()
            .is_none_or(|filter| text.to_ascii_lowercase().contains(filter))
    }
}
