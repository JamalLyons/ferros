//! Source files and functions with line information across the searched images, paged and
//! filtered, so a front end can open a file or go to a function before the program runs
//! (issue #848).
//!
//! The images are the ones a `file:line` or function breakpoint searches: the main
//! executable, then every loaded library with source debug information, in list order. A
//! main executable without any is left out, unless no image has some.
//! Each entry's [`FrameOrigin`](crate::types::FrameOrigin) says whether it is the
//! program's own, the standard library's or a dependency's.

use std::collections::HashSet;

use super::Session;
use super::location::{SearchedImage, SearchedImages};
use crate::error::Result;
use crate::symbols::{FunctionSymbol, SourceFile};
use crate::types::Address;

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
    /// loading error ([`DebuggerError::NoDebugInfo`](crate::DebuggerError::NoDebugInfo) only
    /// when no library has debug information either); or
    /// [`DebuggerError::SourceLookup`](crate::DebuggerError::SourceLookup) when its debug
    /// information cannot be read. A library's errors are never reported: the library is
    /// skipped.
    pub fn source_files(&mut self, filter: Option<&str>, start: usize, count: usize) -> Result<(usize, Vec<SourceFile>)>
    {
        self.require_stopped()?;
        let filter = Filter::new(filter);
        let images = self.listed_images()?;
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for image in &images {
            let found = match image.symbols.source_file_paths() {
                Ok(found) => found,
                Err(error) if image.library.is_none() => return Err(error.into()),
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
        let images = self.listed_images()?;
        let mut seen = HashSet::new();
        let mut functions = Vec::new();
        for image in &images {
            let found = match image.symbols.function_symbols(image.library.as_ref()) {
                Ok(found) => found,
                Err(error) if image.library.is_none() => return Err(error.into()),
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

    /// The images a listing reads: the searched ones, or the main executable's missing debug
    /// information when there are none.
    fn listed_images(&mut self) -> Result<Vec<SearchedImage>>
    {
        let SearchedImages { images, main_missing } = self.searched_images()?;
        match main_missing {
            Some(missing) if images.is_empty() => Err(missing),
            _ => Ok(images),
        }
    }

    /// The load addresses of the loaded images that have source debug information: the
    /// main executable when it has, then each library a `file:line` or function breakpoint
    /// searches, in list order. An image whose file cannot be read, or that the loader maps
    /// from a shared region the session does not read, is left out without an error. Each
    /// image is read at most once while the same build stays mapped.
    ///
    /// # Errors
    ///
    /// A state error unless stopped, as for [`Self::images`], or the backend's error
    /// listing the images.
    pub fn images_with_debug_info(&mut self) -> Result<Vec<Address>>
    {
        self.require_stopped()?;
        self.load_images()?;
        self.begin_symbol_request();
        let mut images: Vec<_> = self.main_image_path().into_iter().collect();
        images.extend(self.library_images());
        Ok(images
            .into_iter()
            .filter(|(load_address, path)| self.library_debug_info(*load_address, path).is_some())
            .map(|(load_address, _)| load_address)
            .collect())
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
