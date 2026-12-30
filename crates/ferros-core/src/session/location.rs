//! Breakpoint locations: what a user asks for, and the addresses it resolves to.
//!
//! A [`BreakpointLocation`] is a source line, a function name or a raw address. The
//! session resolves it against the debug info of every loaded image that has some into
//! one [`BreakpointSite`] per address. The main executable (the image the backend marks as
//! the main executable, wherever it is listed, which is where a Rust program's own code and
//! its statically linked `std` live) is searched first, then each library in list order:
//!
//! - `file:line` takes every statement address of the first line at or after `line` that
//!   has code ([`BinaryImage::line_addresses`]). Any site that lands before its enclosing
//!   function's prologue ends (such as a breakpoint on `fn foo(...)` or a closure's
//!   `|...| {` line) advances past the prologue, as a function breakpoint does, so
//!   arguments are stored before the stop. The line used is reported, so a line with no
//!   code or a prologue advance shows where the breakpoint really is.
//! - A function name takes the post-prologue address of every matching function
//!   ([`BinaryImage::function_addresses`]), one per generic instantiation. A function that
//!   exists only as inlined copies takes the start of every copy, and each site names the
//!   inlined function (issue #923).
//! - An address is used as is.
//!
//! Matches in several images are one result, by the rules of a single image: a query that
//! matches two different source files, or two different function paths, across images is
//! ambiguous (unless one of the paths is the whole function name), and the error lists
//! the candidates. A file suffix that matches both the program's own sources and
//! dependency sources (Cargo registry and git checkouts, the standard library) resolves
//! among the program's own alone, per image and across images. One file or function path found in several images resolves in the main
//! executable alone when it is one of them: a library's copy of the program's code (a
//! statically linked `std`, a source file compiled into both) does not add sites to a
//! breakpoint the program already resolves, so what resolves in the main executable is
//! unchanged by the libraries it loads. Otherwise every library holding it gets its sites.
//! Each site names the library it is in ([`BreakpointSite::image`]); a site in the main
//! executable names none.
//!
//! A library is searched only when its mapped header was read and its file has source
//! debug information. Each library is loaded through the same per-image cache as a
//! backtrace (kept while the same build stays mapped, see `session/images.rs`), so a
//! library without debug info is read once and then skipped, and an image whose header
//! the format could not map (system libraries in a shared region) is never read. The
//! search is per image, so it can be repeated for one image the loader adds later.
//!
//! A main executable without source debug information has nothing to search, and the
//! libraries are searched all the same (issue #1390): a Rust library under a host built
//! without it, such as an interpreter. When no library has the location either, the error is
//! the main executable's [`DebuggerError::NoDebugInfo`], which names it and how to rebuild
//! it, not an unknown file or function. Any other error loading its symbols ends the search.
//!
//! A main executable with some debug information can still have none for the program's own
//! code (issue #1402): with some toolchains `std` has line tables of its own. When its units
//! or its object format show that, the pending reason of an unknown file or function says so
//! and how to build it ([`BinaryImage::missing_debug_info`]). One crate built without debug
//! information among others leaves no trace, so the reason is then the plain one.
//!
//! A list that marks no image as the main executable resolves no file or function
//! location: a library is never searched in its place.
//!
//! Each site records the [`SourcePosition`] of its address, taken from the address's
//! symbolication: the frame of the function the address belongs to, not the innermost
//! line-table row, which can be an inlined `std` function. A stop at the site reports that
//! same position, so the file a breakpoint resolved to and the file of its stop are always
//! spelled the same way (normalized as the line index normalizes paths). A file or
//! function location reads the image list once: its sites are positioned in the symbol
//! request that found them, without enumerating the images again per site.

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use super::Session;
use crate::error::{DebuggerError, Result};
use crate::symbols::functions::normalized_path;
use crate::symbols::lines::{AbsoluteMatch, absolute_match};
use crate::symbols::{BinaryImage, LineAddresses, SourceLookupError, SymbolFrame};
use crate::types::Address;
use crate::types::origin::{is_dependency_source, normalize_path};

/// Where a user asked for a breakpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakpointLocation
{
    /// A source line. `file` is a full path or a path suffix matched on component
    /// boundaries (`main.rs`, `src/main.rs`); `line` is 1-based. A full path also finds the
    /// same file under another name, such as through a symbolic link, and a file the debug info
    /// records under a relative path the full path ends in.
    Line
    {
        /// The file, as given.
        file: String,
        /// The requested line.
        line: u32,
    },
    /// A Rust function path, matched on `::` boundaries against the trailing segments of
    /// each function's path (`parse`, `my_crate::parse`, `Counter::bump`).
    Function(String),
    /// A runtime address.
    Address(Address),
}

impl fmt::Display for BreakpointLocation
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Line { file, line } => write!(f, "{file}:{line}"),
            Self::Function(name) => f.write_str(name),
            Self::Address(address) => write!(f, "*{:#x}", address.value()),
        }
    }
}

/// The function and source line of an address, each when known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourcePosition
{
    /// Demangled function name, without the hash.
    pub function: Option<String>,
    /// Source file, normalized (empty and `.` components dropped).
    pub file: Option<String>,
    /// 1-based source line.
    pub line: Option<u32>,
}

/// One address a breakpoint resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointSite
{
    /// Runtime address of the trap.
    pub address: Address,
    /// Function and source line of `address`.
    pub position: SourcePosition,
    /// The library holding `address`, by the path the backend lists it under. `None` in
    /// the main executable, or when no listed image holds the address.
    pub image: Option<PathBuf>,
}

/// Where a [`BreakpointLocation`] would land, as [`Session::preview_location`] answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLocation
{
    /// The sites a breakpoint there would get now, sorted by address: the same sites
    /// [`Session::set_breakpoint`] would set. A `file:line` without code reports the line
    /// it slides to in each site's [`position`](BreakpointSite::position).
    Sites(Vec<BreakpointSite>),
    /// A breakpoint there would be kept pending, for this reason: there is no process, or
    /// no loaded image has the file or function yet (a library loaded later may have it).
    /// When the main executable has no debug information, the reason says so.
    /// The same reason [`LogicalBreakpoint::pending`](super::LogicalBreakpoint::pending)
    /// would carry.
    Pending(String),
}

/// An image a file or function location is searched in: its symbols, and the path of the
/// library it is (`None` for the main executable).
pub(super) struct SearchedImage
{
    pub(super) library: Option<PathBuf>,
    pub(super) symbols: Arc<BinaryImage>,
}

/// What [`Session::searched_images`] found.
pub(super) struct SearchedImages
{
    /// The images with source debug information, the main executable first when it has some.
    pub(super) images: Vec<SearchedImage>,
    /// The [`DebuggerError::NoDebugInfo`] of a main executable that has none.
    pub(super) main_missing: Option<DebuggerError>,
}

impl SearchedImages
{
    /// The error to report for a search of these images that failed with `error`: when no
    /// image has the file or function and the main executable has no debug information,
    /// that is why.
    fn explain(self, error: DebuggerError) -> DebuggerError
    {
        match (error, self.main_missing) {
            (
                DebuggerError::SourceLookup(
                    SourceLookupError::UnknownFile { .. } | SourceLookupError::UnknownFunction { .. },
                ),
                Some(missing),
            ) => missing,
            (error, _) => error,
        }
    }
}

impl Session
{
    /// Where a breakpoint at `location` would land, without setting one: the sites
    /// [`set_breakpoint`](Self::set_breakpoint) would set, or the reason it would keep the
    /// breakpoint pending. No breakpoint, trap or image-load hook is added or changed; only
    /// the symbol cache may load images.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while running; [`DebuggerError::NotAttached`] for an
    /// address with no process; otherwise any lookup error for which
    /// [`set_breakpoint`](Self::set_breakpoint) would fail (an ambiguous file or function, a
    /// line with no code at or after it, the main image's symbol-loading error).
    pub fn preview_location(&mut self, location: &BreakpointLocation) -> Result<ResolvedLocation>
    {
        match self.state {
            super::SessionState::Running => Err(DebuggerError::NotStopped),
            super::SessionState::Stopped => match self.resolve_location(location) {
                Ok(sites) => Ok(ResolvedLocation::Sites(sites)),
                Err(error) => self.pending_until_load(&error).map(ResolvedLocation::Pending).ok_or(error),
            },
            super::SessionState::NotStarted | super::SessionState::Exited => {
                if matches!(location, BreakpointLocation::Address(_)) {
                    return Err(DebuggerError::NotAttached);
                }
                Ok(ResolvedLocation::Pending(super::breakpoints::NO_PROCESS.to_owned()))
            }
        }
    }

    /// Resolve `location` to its sites, sorted by address. The process must be stopped.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::SourceLookup`] for an unknown or ambiguous file or function (in
    /// one image or across images), a line past the file's last line with code, or the main
    /// image's unreadable debug info; [`DebuggerError::NoDebugInfo`] in place of an unknown
    /// file or function when the main image has no debug info; the main image's other
    /// symbol-loading errors ([`DebuggerError::SymbolLoad`],
    /// [`DebuggerError::ImageMapping`]); or [`DebuggerError::InvalidArgument`] when the
    /// process marks no image as its main executable. A library's errors are never
    /// reported: the library is skipped.
    pub(super) fn resolve_location(&mut self, location: &BreakpointLocation) -> Result<Vec<BreakpointSite>>
    {
        let mut sites = match location {
            BreakpointLocation::Address(address) => {
                let position = self.position_at(*address, None);
                vec![BreakpointSite {
                    address: *address,
                    position,
                    image: self.library_containing(*address),
                }]
            }
            BreakpointLocation::Line { file, line } => {
                let images = self.searched_images()?;
                let found = match line_addresses(&images.images, file, *line) {
                    Ok(found) => found,
                    Err(error) => return Err(images.explain(error)),
                };
                let mut sites = Vec::new();
                for (symbols, library, found) in found {
                    for &address in &found.addresses {
                        let (address, prefer) = advance_past_prologue(&symbols, address, &found);
                        let position = self.position_in_request(address, prefer);
                        sites.push(BreakpointSite {
                            address,
                            position,
                            image: library.clone(),
                        });
                    }
                }
                sites
            }
            BreakpointLocation::Function(name) => {
                let images = self.searched_images()?;
                let mut addresses = match function_addresses(&images.images, name) {
                    Ok(addresses) => addresses,
                    Err(error) => return Err(images.explain(error)),
                };
                addresses.sort_unstable();
                addresses.dedup();
                addresses
                    .into_iter()
                    .map(|(address, library, inlined)| {
                        let mut position = self.position_in_request(address, None);
                        if let Some(name) = inlined {
                            position = self.inlined_position_in_request(address, &name).unwrap_or(position);
                        }
                        BreakpointSite {
                            address,
                            position,
                            image: library,
                        }
                    })
                    .collect()
            }
        };
        sites.sort_by_key(|site| site.address);
        sites.dedup_by_key(|site| site.address);
        Ok(sites)
    }

    /// The pending reason for `error` when it means only that no loaded image has the
    /// location yet: a `file:line` naming an unknown file or a function name matching
    /// nothing, or either one when the main executable has no debug information (the reason
    /// then says so, not that the name is unknown). A library loaded later may have it, so
    /// the breakpoint is kept pending and resolved on load. `None` for any other error.
    ///
    /// When some code of the main executable is known to lack its debug information, the
    /// reason adds that and how to build with it (issue #1402): the location may be there. It
    /// also names a file that may be the one asked for, where ferros cannot tell because the
    /// debug info names it through `..` in a directory that is not here (issue #1545).
    pub(super) fn pending_until_load(&self, error: &DebuggerError) -> Option<String>
    {
        // After advice to rebuild, the library is the other possibility, not a second answer.
        // `ferros-controller` cuts either ending off for a run to a location.
        const OR_LIBRARY: &str = "; or, if the code is in a library, it may resolve when that loads";
        match error {
            DebuggerError::SourceLookup(
                lookup @ (SourceLookupError::UnknownFile { .. } | SourceLookupError::UnknownFunction { .. }),
            ) => {
                let missing = self
                    .main_image_path()
                    .and_then(|(load_address, _)| self.symbols.image_for_address(load_address))
                    .and_then(|image| {
                        image.missing_debug_info().or_else(|| match lookup {
                            SourceLookupError::UnknownFile { query } => {
                                image.unresolved_source_like(query).map(unresolved_source)
                            }
                            _ => None,
                        })
                    });
                Some(match missing {
                    Some(missing) => format!("{error} in the loaded images: {missing}{OR_LIBRARY}"),
                    None => format!("{error} in the loaded images; it may resolve when a library loads"),
                })
            }
            // From a location's search, only ever the main executable's (`Self::resolve_location`).
            DebuggerError::NoDebugInfo { .. } => Some(format!("{error}{OR_LIBRARY}")),
            _ => None,
        }
    }

    /// The images a file or function location is searched in: the main executable
    /// ([`main_image`](Self::main_image)), then every library with a mapped header and
    /// source debug information, in list order. All in the one symbol request `main_image`
    /// starts.
    ///
    /// # Errors
    ///
    /// As for [`main_image`](Self::main_image), except [`DebuggerError::NoDebugInfo`]: a main
    /// executable without debug information is left out, and that error is kept in
    /// [`SearchedImages::main_missing`].
    pub(super) fn searched_images(&mut self) -> Result<SearchedImages>
    {
        let mut images = Vec::new();
        let mut main_missing = None;
        match self.main_image() {
            Ok(symbols) => images.push(SearchedImage { library: None, symbols }),
            Err(error @ DebuggerError::NoDebugInfo { .. }) => main_missing = Some(error),
            Err(error) => return Err(error),
        }
        for (load_address, path) in self.library_images() {
            if let Some(symbols) = self.library_debug_info(load_address, &path) {
                images.push(SearchedImage {
                    library: Some(path),
                    symbols,
                });
            }
        }
        Ok(SearchedImages { images, main_missing })
    }

    /// The symbols of the library whose header is mapped at `load_address`, when its file
    /// has source debug information; `None` otherwise, without an error. The file is
    /// loaded at most once while the same build stays mapped (a failure is kept with the
    /// stamp of its inputs, see `session/images.rs`), so a library without debug info is
    /// not read again by the next location.
    pub(super) fn library_debug_info(&mut self, load_address: Address, path: &std::path::Path) -> Option<Arc<BinaryImage>>
    {
        if let Err(error) = self.load_executable_for_address(load_address) {
            tracing::debug!("not searching {} for breakpoints: {error}", path.display());
            return None;
        }
        self.symbols
            .image_for_address(load_address)
            .filter(|symbols| symbols.has_debug_info())
    }

    /// The main executable's symbols (the image the backend marks as the main executable).
    /// Refreshes the image list and starts the symbol request that the location's sites
    /// are then positioned in ([`position_in_request`](Self::position_in_request)).
    pub(super) fn main_image(&mut self) -> Result<Arc<BinaryImage>>
    {
        self.load_images()?;
        self.begin_symbol_request();
        let load_address = self
            .main_load_address()?
            .ok_or_else(|| DebuggerError::InvalidArgument("the process reports no executable image".into()))?;
        self.load_symbols_for_address(load_address)?;
        self.symbols
            .image_for_address(load_address)
            .ok_or_else(|| DebuggerError::InvalidArgument(format!("no symbols are loaded for the image at {load_address}")))
    }

    /// Function and source line of `address`, from the frame of the function that owns
    /// it (not an inlined callee), with the file normalized as the line index does.
    ///
    /// For an address that is a breakpoint site, the site's own
    /// [`position`](BreakpointSite::position) is the one to show: it is what the breakpoint
    /// reported when it was set. This is for any other address.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running. Missing symbols give an empty position, not an error.
    pub fn source_position(&mut self, address: Address) -> Result<SourcePosition>
    {
        self.require_stopped()?;
        Ok(self.position_at(address, None))
    }

    /// The position of the inlined call that the source step reported by the current stop
    /// entered: [`step_into`](Self::step_into) on `thread` stopped at the first instruction
    /// of an inlined frame, and this is that frame's function and line (issue #923). A
    /// [`step_out`](Self::step_out) of an inlined frame whose caller is inlined too names
    /// that caller the same way (issue #935).
    /// [`source_position`](Self::source_position) of the same pc names the function the
    /// code is inlined into. `None` for any other stop, or once another stop or a resume
    /// has come since.
    #[must_use]
    pub fn inline_step_position(&self, thread: crate::types::ThreadId) -> Option<SourcePosition>
    {
        let step = self.inline_step.as_ref()?;
        (self.state == super::SessionState::Stopped
            && step.generation == self.stop_generation
            && step.thread == thread
            && self
                .last_stop
                .as_ref()
                .is_some_and(|stop| *stop == crate::backend::StopEvent::SingleStep { thread }))
        .then(|| step.position.clone())
    }

    /// Function and source line of `address`, best effort.
    ///
    /// Without `prefer`, the frame is the one of the function that owns the address (the
    /// last, physical frame of the symbolication; the frames before it are inlined
    /// callees). With `prefer` (a normalized file and a line from the line table), see
    /// [`site_position`]. An address without symbols has an empty position.
    pub(super) fn position_at(&mut self, address: Address, prefer: Option<(&str, u32)>) -> SourcePosition
    {
        let symbolication = match self.symbolicate(address) {
            Ok(Some(symbolication)) => symbolication,
            Ok(None) => return SourcePosition::default(),
            Err(error) => {
                tracing::debug!("no source position for {address}: {error}");
                return SourcePosition::default();
            }
        };
        position_from(&symbolication.frames, prefer)
    }

    /// [`position_at`](Self::position_at) within the current symbol request, over the
    /// images loaded at its start: no new image enumeration and no new request. An image
    /// whose load failed earlier in the request is not read again, and the address then
    /// has an empty position.
    fn position_in_request(&mut self, address: Address, prefer: Option<(&str, u32)>) -> SourcePosition
    {
        if let Err(error) = self.load_symbols_for_address(address) {
            tracing::debug!("no source position for {address}: {error}");
            return SourcePosition::default();
        }
        self.symbols
            .symbolicate(address)
            .map_or_else(SourcePosition::default, |symbolication| {
                position_from(&symbolication.frames, prefer)
            })
    }
}

/// What a pending reason says of `path`, which may be the file asked for.
fn unresolved_source(path: &str) -> String
{
    format!(
        "`{path}` has, but a directory in it is unknown on this machine, so ferros cannot tell whether that is the same \
         file; if it is, use that path"
    )
}

/// The function addresses one image search found: the address, the library holding it, and
/// for an inlined copy (issue #923), the inlined function's name.
type FoundFunction = (Address, Option<PathBuf>, Option<String>);

/// The line addresses one image search found: the image's symbols, its library path
/// (`None` for the main executable), and the matching line addresses.
type FoundLine = (Arc<BinaryImage>, Option<PathBuf>, LineAddresses);

/// Every statement address of `file:line` in `images` (the main executable first, if it is
/// there), per image with its symbols and library path, as [`BinaryImage::line_addresses`]
/// finds them in one.
///
/// The images are one search: `file` must name one source path across them all; two
/// different paths are [`SourceLookupError::AmbiguousFile`], like two in one image, except
/// that an absolute `file` keeps only its closest match (the equal path, else another name of
/// the same file, else the longest relative path), and that dependency sources drop out when one of the paths is the
/// program's own. The path's sites are the main executable's when it has the path, else
/// those of every library that has it. An image where `file` names no path is skipped, and so is a library whose debug info cannot
/// be read. When no image has code for `line`, the first such image's
/// [`SourceLookupError::NoCodeAtOrAfterLine`] or
/// [`SourceLookupError::NoCodeInEnclosingFunction`] is returned.
fn line_addresses(images: &[SearchedImage], file: &str, line: u32) -> Result<Vec<FoundLine>>
{
    // Checked here too: `images` may be empty, and a library's error only skips it.
    if line == 0 {
        return Err(SourceLookupError::InvalidLine { line }.into());
    }
    let mut found = Vec::new();
    let mut paths = BTreeSet::new();
    // The path of each image that has the file but no code for `line`, and its error.
    let mut no_code = Vec::new();
    for image in images {
        match image.symbols.line_addresses(file, line) {
            Ok(addresses) => {
                paths.insert(addresses.file.clone());
                found.push((Arc::clone(&image.symbols), image.library.clone(), addresses));
            }
            Err(SourceLookupError::UnknownFile { .. }) => {}
            Err(SourceLookupError::AmbiguousFile { candidates, .. }) => paths.extend(candidates),
            Err(
                ref error @ (SourceLookupError::NoCodeAtOrAfterLine { file: ref path, .. }
                | SourceLookupError::NoCodeInEnclosingFunction { file: ref path, .. }),
            ) => {
                paths.insert(path.clone());
                no_code.push((path.clone(), error.clone()));
            }
            Err(error) if image.library.is_none() => return Err(error.into()),
            Err(error) => skip_library(image, &error),
        }
    }
    // Issue #1451: across images too, an absolute path takes its closest match.
    if file.starts_with('/') {
        // An image that matched a path of another text asked the file system.
        let closeness = |path: &String| absolute_match(file, path).unwrap_or(AbsoluteMatch::SameFile);
        let closest = paths.iter().map(closeness).max();
        paths.retain(|path| Some(closeness(path)) == closest);
    }
    // Issue #772: across images too, the program's own files win over dependency sources.
    if paths.iter().any(|path| !is_dependency_source(path)) {
        paths.retain(|path| !is_dependency_source(path));
    }
    found.retain(|(_, _, addresses)| paths.contains(&addresses.file));
    no_code.retain(|(path, _)| paths.contains(path));
    if paths.len() > 1 {
        return Err(SourceLookupError::AmbiguousFile {
            query: file.to_owned(),
            candidates: paths.into_iter().collect(),
        }
        .into());
    }
    if found.is_empty() {
        let error = no_code.into_iter().next().map_or_else(
            || SourceLookupError::UnknownFile { query: file.to_owned() },
            |(_, error)| error,
        );
        return Err(error.into());
    }
    prefer_main_executable(&mut found, |(_, library, _)| library.is_none());
    Ok(found)
}

/// If `address` is before the end of its enclosing function's prologue (for instance, a
/// `file:line` breakpoint on `fn foo(...)` or a closure's `|v| {` line), advance it to
/// `after_prologue` so the stop happens with the frame and arguments set up, and drop
/// `prefer` so the site reports the post-prologue line (issue #1019). Otherwise keep
/// `address` and prefer `found`'s file and line.
fn advance_past_prologue<'a>(
    symbols: &BinaryImage,
    address: Address,
    found: &'a LineAddresses,
) -> (Address, Option<(&'a str, u32)>)
{
    match symbols.function_containing(address) {
        Ok(Some(function)) if address < function.after_prologue => (function.after_prologue, None),
        _ => (address, Some((&found.file, found.line))),
    }
}

/// The post-prologue address of every function matching `name` in `images` (the main
/// executable first), with the library path of each, as
/// [`BinaryImage::function_addresses`] finds them in one, and the name of each inlined copy.
/// Inlined copies are found only in an image where no concrete function matches.
///
/// The images are one search: matches with more than one distinct path across them are
/// [`SourceLookupError::AmbiguousFunction`] unless one of the paths is the whole of `name`,
/// which is then kept alone, as in one image. The path's sites are the main executable's
/// when it has the path, else those of every library that has it. An image where
/// nothing matches is skipped, and so is a library whose debug info cannot be read.
fn function_addresses(images: &[SearchedImage], name: &str) -> Result<Vec<FoundFunction>>
{
    // As for line 0 in `line_addresses`.
    let Some(wanted) = normalized_path(name) else {
        return Err(SourceLookupError::InvalidFunctionName { query: name.to_owned() }.into());
    };
    let mut found = Vec::new();
    let mut paths = BTreeSet::new();
    for image in images {
        match image.symbols.function_addresses(name) {
            Ok(functions) => {
                for function in functions {
                    paths.insert(function.path.clone());
                    found.push((function, image.library.clone()));
                }
            }
            Err(SourceLookupError::UnknownFunction { .. }) => {}
            Err(SourceLookupError::AmbiguousFunction { candidates, .. }) => paths.extend(candidates),
            Err(error) if image.library.is_none() => return Err(error.into()),
            Err(error) => skip_library(image, &error),
        }
    }
    if paths.len() > 1 {
        if !paths.contains(&wanted) {
            return Err(SourceLookupError::AmbiguousFunction {
                query: name.to_owned(),
                candidates: paths.into_iter().collect(),
            }
            .into());
        }
        found.retain(|(function, _)| function.path == wanted);
    }
    if found.is_empty() {
        return Err(SourceLookupError::UnknownFunction { query: name.to_owned() }.into());
    }
    prefer_main_executable(&mut found, |(_, library)| library.is_none());
    Ok(found
        .into_iter()
        .map(|(function, library)| {
            let inlined = function.inlined.then_some(function.name);
            (function.after_prologue, library, inlined)
        })
        .collect())
}

impl Session
{
    /// The position of an inlined copy's start: that of the innermost frame at `address`
    /// that is the inlined function `name` (not the function it is inlined into), so the
    /// site and its stop name the function the breakpoint asked for. `None` when no frame
    /// at `address` is `name`.
    fn inlined_position_in_request(&mut self, address: Address, name: &str) -> Option<SourcePosition>
    {
        if let Err(error) = self.load_symbols_for_address(address) {
            tracing::debug!("no source position for {address}: {error}");
            return None;
        }
        let symbolication = self.symbols.symbolicate(address)?;
        symbolication
            .frames
            .iter()
            .find(|frame| frame.symbol.display_name() == name)
            .map(frame_position)
    }
}

/// Keep only the main executable's matches when there are any (see the module
/// documentation): `found` holds matches of one path, and `in_main` tells which are the
/// main executable's.
fn prefer_main_executable<T>(found: &mut Vec<T>, in_main: impl Fn(&T) -> bool)
{
    if found.iter().any(&in_main) {
        found.retain(in_main);
    }
}

/// Log why a library is left out of a location's search.
fn skip_library(image: &SearchedImage, error: &SourceLookupError)
{
    if let Some(library) = &image.library {
        tracing::debug!("not searching {} for breakpoints: {error}", library.display());
    }
}

/// The position of an address whose symbolication is `frames`: see
/// [`Session::position_at`].
fn position_from(frames: &[SymbolFrame], prefer: Option<(&str, u32)>) -> SourcePosition
{
    match prefer {
        Some((file, line)) => site_position(frames, file, line),
        None => frames.last().map_or_else(SourcePosition::default, frame_position),
    }
}

/// The position of a `file:line` site whose line-table row is `file` (normalized) and
/// `line`, from `frames` (innermost first, as symbolication returns them).
///
/// The line table decides the file and the line: that is where the code is. The function
/// is that of the innermost frame at `file` and `line`, else of the innermost frame in
/// `file` (an inlined callee whose frame line differs from the row), else of the innermost
/// frame. It is never the outer function when an inlined callee holds the row's file, so
/// the function named is one whose source contains the line.
fn site_position(frames: &[SymbolFrame], file: &str, line: u32) -> SourcePosition
{
    let in_file = |frame: &&SymbolFrame| {
        frame
            .location
            .as_ref()
            .is_some_and(|location| normalize_path(&location.file) == file)
    };
    let frame = frames
        .iter()
        .filter(in_file)
        .find(|frame| frame.location.as_ref().is_some_and(|location| location.line == Some(line)))
        .or_else(|| frames.iter().find(in_file))
        .or_else(|| frames.first());
    SourcePosition {
        function: frame.map(|frame| frame.symbol.display_name().to_owned()),
        file: Some(file.to_owned()),
        line: Some(line),
    }
}

/// The position a symbol frame reports.
pub(super) fn frame_position(frame: &SymbolFrame) -> SourcePosition
{
    SourcePosition {
        function: Some(frame.symbol.display_name().to_owned()),
        file: frame.location.as_ref().map(|location| normalize_path(&location.file)),
        line: frame.location.as_ref().and_then(|location| location.line),
    }
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::types::{SourceLocation, SymbolLanguage, SymbolName};

    fn frame(function: &str, file: &str, line: u32) -> SymbolFrame
    {
        SymbolFrame {
            symbol: SymbolName::from_debug_info(function.to_owned(), None, SymbolLanguage::Rust),
            location: Some(SourceLocation {
                file: file.to_owned(),
                line: Some(line),
                column: None,
            }),
            parameters: Vec::new(),
        }
    }

    /// Issue #108: the row is in the inlined callee's file at a line its frame does not
    /// report; the site names the callee, not the caller, with the row's file and line.
    #[test]
    fn an_inlined_callee_in_the_rows_file_names_the_site()
    {
        let frames = [frame("inlined", "/src/callee.rs", 12), frame("caller", "/src/main.rs", 40)];
        let position = site_position(&frames, "/src/callee.rs", 10);
        assert_eq!(position.function.as_deref(), Some("inlined"));
        assert_eq!(position.file.as_deref(), Some("/src/callee.rs"));
        assert_eq!(position.line, Some(10));
    }

    /// An exact file and line match wins over an inner frame in the same file.
    #[test]
    fn an_exact_match_wins()
    {
        let frames = [
            frame("inner", "/src/main.rs", 5),
            frame("middle", "/src/main.rs", 10),
            frame("outer", "/src/main.rs", 40),
        ];
        let position = site_position(&frames, "/src/main.rs", 10);
        assert_eq!(position.function.as_deref(), Some("middle"));
        assert_eq!(position.line, Some(10));
    }

    /// The file is compared normalized, as the line index spells it.
    #[test]
    fn frame_files_are_normalized()
    {
        let frames = [frame("inlined", "/src/./callee.rs", 12), frame("caller", "/src/main.rs", 40)];
        let position = site_position(&frames, "/src/callee.rs", 10);
        assert_eq!(position.function.as_deref(), Some("inlined"));
    }

    /// No frame in the row's file: the innermost frame names the site.
    #[test]
    fn no_frame_in_the_file_uses_the_innermost()
    {
        let frames = [frame("inlined", "/std/num.rs", 3), frame("caller", "/src/main.rs", 40)];
        let position = site_position(&frames, "/src/other.rs", 7);
        assert_eq!(position.function.as_deref(), Some("inlined"));
        assert_eq!(position.file.as_deref(), Some("/src/other.rs"));
        assert_eq!(position.line, Some(7));
    }
}
