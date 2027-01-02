//! Binary image parsing and DWARF section loading.
//!
//! This module turns what an [`ObjectFormat`](crate::objfile::ObjectFormat) read from an
//! image's file ([`ImageContents`]) into a [`BinaryImage`]: the image's DWARF and call
//! frame information, indexed for lookups. It handles:
//!
//! - DWARF section access (`.debug_info`, `.debug_line`, etc.) by [`DwarfSection`](crate::objfile::DwarfSection)
//! - Address relocation (mapping runtime addresses to file addresses)
//! - Symbolication (mapping addresses to function names and source locations)
//! - An opaque per-image extension slot, where higher layers keep their own indexes of
//!   the image's DWARF (the value reader's types and statics) without this module
//!   naming them
//!
//! The container itself (headers, segments, where the sections are, companion debug
//! files) is the format's business; this module never parses it.
//!
//! ## Image Descriptors
//!
//! An `ImageDescriptor` describes a binary image that's mapped into the debuggee's
//! address space. It contains the path to the binary file and its load address
//! (the address where the binary is mapped at runtime).
//!
//! ## Address Relocation
//!
//! When a binary is loaded at runtime, it may be mapped at a different address
//! than its link-time address. The `BinaryImage` handles this relocation by
//! computing a "slide" (offset) between the file's virtual addresses and the
//! runtime addresses.
//!
//! ## Map of this file
//!
//! - `---- ImageDescriptor ----`: what a caller supplies to load an image.
//! - `---- ImageId ----`: stable identity of a loaded image.
//! - `---- BinaryImage ----`: construction (`from_contents`), layout queries, call frame sections
//!   (`eh_frame_section`, `debug_frame_section`), `unwind_hints`, `symbolicate`, `load_dwarf`
//!   (a fresh DWARF handle for an index that owns one), and `extension` (the opaque per-image
//!   slot). Line and function lookups on `BinaryImage` live in `lines.rs` and `functions.rs`.

use std::any::Any;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use gimli::{AbbreviationsCacheStrategy, Dwarf, EndianArcSlice, RunTimeEndian, SectionId};
use once_cell::sync::OnceCell;

use super::cache::Symbolication;
use super::frames::{DwarfFrames, FrameIndex, MissingLines};
use super::functions::FunctionIndex;
use super::lines::LineIndex;
use super::source_map::{SourceMapFinder, SourcePaths};
use super::{OwnedDwarf, OwnedReader, SourceLookupError};
use crate::error::{DebuggerError, Result};
use crate::objfile::{
    ByteOrder, DebugInfoRetry, DebugSections, DwarfSection, ImageContents, ImageMapping, ImageSlice, LinkerNames,
    LoadInputs, SectionData, UnwindHints,
};
use crate::types::{Address, Architecture};

// ---- ImageDescriptor ----
/// Describes a binary image mapped in the debuggee's address space.
///
/// This structure contains the information needed to locate and parse a binary
/// image (executable or shared library) that's loaded in the target process.
///
/// ## Example
///
/// ```rust
/// use std::path::PathBuf;
///
/// use ferros_core::symbols::ImageDescriptor;
///
/// let descriptor = ImageDescriptor {
///     path: PathBuf::from("/usr/bin/my_program"),
///     load_address: 0x100000000, // Address where binary is loaded
/// };
/// ```
#[derive(Debug, Clone)]
pub struct ImageDescriptor
{
    /// Path to the binary file on disk
    ///
    /// This should be an absolute path to the executable or shared library.
    pub path: PathBuf,
    /// Load address where the binary is mapped in the debuggee's address space
    ///
    /// This is the runtime address of the binary's header (reported by the loader),
    /// corresponding to file offset zero. Used to compute address relocation.
    pub load_address: u64,
}

// ---- ImageId ----
/// Unique identifier for a binary image.
///
/// The symbol cache keys on path and load address. When the session knows which slice
/// and build of the file is mapped ([`ImageSlice`]), that also contributes to the key
/// (#170, #175).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImageId(u64);

impl ImageId
{
    /// Create an `ImageId` from a raw `u64`.
    #[must_use]
    pub const fn new(raw: u64) -> Self
    {
        Self(raw)
    }

    /// Create an `ImageId` from a path and load address.
    ///
    /// The ID is computed by hashing the path and load address together. This
    /// ensures that the same binary loaded at different addresses gets different IDs.
    ///
    /// ## Parameters
    ///
    /// - `path`: Path to the binary file
    /// - `load_address`: Load address where the binary is mapped
    ///
    /// ## Example
    ///
    /// ```rust
    /// use std::path::Path;
    ///
    /// use ferros_core::symbols::ImageId;
    ///
    /// let id1 = ImageId::from_parts(Path::new("/usr/bin/prog"), 0x100000000);
    /// let id2 = ImageId::from_parts(Path::new("/usr/bin/prog"), 0x200000000);
    /// assert_ne!(id1, id2); // Different load addresses = different IDs
    /// ```
    pub fn from_parts(path: &Path, load_address: u64) -> Self
    {
        Self::with_slice(path, load_address, None)
    }

    pub(crate) fn with_slice(path: &Path, load_address: u64, slice: Option<&ImageSlice>) -> Self
    {
        use std::collections::hash_map::DefaultHasher;
        let mut hasher = DefaultHasher::new();
        path.hash(&mut hasher);
        load_address.hash(&mut hasher);
        if let Some(slice) = slice {
            slice.hash(&mut hasher);
        }
        ImageId(hasher.finish())
    }

    /// Get the raw `u64` value of this image ID.
    ///
    /// This is useful for serialization or debugging. The value hashes the path,
    /// load address, and any slice.
    ///
    /// ## Example
    ///
    /// ```rust
    /// use std::path::Path;
    ///
    /// use ferros_core::symbols::ImageId;
    ///
    /// let id = ImageId::from_parts(Path::new("/usr/bin/prog"), 0x100000000);
    /// let raw = id.raw();
    /// ```
    #[must_use]
    pub const fn raw(self) -> u64
    {
        self.0
    }
}

impl fmt::Display for ImageId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{:#x}", self.0)
    }
}

impl From<u64> for ImageId
{
    fn from(raw: u64) -> Self
    {
        Self::new(raw)
    }
}

impl From<ImageId> for u64
{
    fn from(id: ImageId) -> Self
    {
        id.raw()
    }
}

// ---- BinaryImage ----
/// Cached binary image with DWARF + unwind metadata.
///
/// This structure represents a parsed binary image (executable or shared library)
/// with all its DWARF debugging sections loaded and cached. It provides methods
/// for:
///
/// - Address symbolication (mapping addresses to function names and source locations)
/// - Unwind information access (`.eh_frame`, `.debug_frame`)
///
/// ## Caching
///
/// The `BinaryImage` caches parsed DWARF data and frame indexes to avoid
/// re-parsing on every lookup. The caches are lazily initialized on first use.
///
/// ## Address Relocation
///
/// The image handles address relocation between file addresses (link-time addresses)
/// and runtime addresses (where the binary is actually loaded). Use `file_address()`
/// to convert a runtime address to a file address for DWARF lookups.
pub struct BinaryImage
{
    executable: Arc<ExecutableImage>,
    /// The image's source debug information, or why there is none. The executable half
    /// above is usable for unwinding either way.
    debug: Result<DebugSections>,
    retry_debug: Option<DebugInfoRetry>,
    dwarf_cache: OnceCell<OwnedDwarf>,
    frame_index: OnceCell<gimli::Result<FrameIndex>>,
    /// Built on the first source lookup (see `symbols::lines`); a failure to load the
    /// DWARF sections is cached too.
    line_index: OnceCell<std::result::Result<LineIndex, SourceLookupError>>,
    /// Built on the first function lookup (see `symbols::functions`); a failure to load the
    /// DWARF sections is cached too.
    function_index: OnceCell<std::result::Result<FunctionIndex, SourceLookupError>>,
    /// Indexes a higher layer keeps of this image's DWARF (see [`Self::extension`]). Like
    /// the indexes above it belongs to this `BinaryImage`, so it is dropped with it and
    /// starts empty in the image [`Self::retry_debug_info`] returns.
    extension: OnceCell<Box<dyn Any + Send + Sync>>,
}

impl std::fmt::Debug for BinaryImage
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        // Section bytes and lazily built indexes are large: show the identity only.
        f.debug_struct("BinaryImage")
            .field("id", &self.executable.id)
            .field("path", &self.executable.path)
            .field("architecture", &self.executable.architecture)
            .field("debug", &self.debug.as_ref().map(|_| ()))
            .finish_non_exhaustive()
    }
}

struct ExecutableImage
{
    id: ImageId,
    path: PathBuf,
    /// When the file was last modified, read just before the file was.
    modified: Option<SystemTime>,
    architecture: Architecture,
    endian: ByteOrder,
    mapping: ImageMapping,
    eh_frame: Option<SectionData>,
    eh_frame_hdr: Option<SectionData>,
    /// The format's own per-function unwind table, consulted before the CFI.
    unwind_hints: Option<Box<dyn UnwindHints>>,
    /// The local files of the source paths in the debug information.
    sources: Arc<SourcePaths>,
}

impl BinaryImage
{
    /// The image `desc` names, from what its format read of its file. `slice` is the
    /// mapped slice the contents were read for, part of the image's id. `modified` is when
    /// the file was last modified, read before its contents. `source_maps` finds the way from
    /// the source paths in its debug information to local files.
    pub(crate) fn from_contents(
        desc: ImageDescriptor,
        slice: Option<&ImageSlice>,
        modified: Option<SystemTime>,
        contents: ImageContents,
        retry_debug: Option<DebugInfoRetry>,
        source_maps: Option<Arc<SourceMapFinder>>,
    ) -> Self
    {
        let executable = Arc::new(ExecutableImage {
            id: ImageId::with_slice(&desc.path, desc.load_address, slice),
            sources: Arc::new(SourcePaths::new(&desc.path, source_maps)),
            path: desc.path,
            modified,
            architecture: contents.architecture,
            endian: contents.endian,
            mapping: contents.mapping,
            eh_frame: contents.eh_frame,
            eh_frame_hdr: contents.eh_frame_hdr,
            unwind_hints: contents.unwind_hints,
        });
        Self::new(executable, contents.debug, retry_debug)
    }

    fn new(executable: Arc<ExecutableImage>, debug: Result<DebugSections>, retry_debug: Option<DebugInfoRetry>) -> Self
    {
        Self {
            executable,
            debug,
            retry_debug,
            dwarf_cache: OnceCell::new(),
            frame_index: OnceCell::new(),
            line_index: OnceCell::new(),
            function_index: OnceCell::new(),
            extension: OnceCell::new(),
        }
    }

    /// Refresh the source debug information and its indexes over the same executable.
    pub(super) fn retry_debug_info(&self) -> Option<Self>
    {
        let (debug, retry) = self.retry_debug.as_ref()?.retry();
        Some(Self::new(self.executable.clone(), debug, Some(retry)))
    }

    pub(super) fn debug_load_inputs(&self) -> LoadInputs
    {
        self.retry_debug
            .as_ref()
            .map_or_else(LoadInputs::default, |retry| retry.inputs.clone())
    }

    /// The local files of the source paths in the image's debug information.
    pub(crate) fn sources(&self) -> &Arc<SourcePaths>
    {
        &self.executable.sources
    }

    pub(crate) fn runtime_range(&self) -> (u64, u64)
    {
        self.executable.mapping.runtime_range()
    }

    /// Get the pointer size in bytes for this image's architecture.
    ///
    /// Returns 8 for 64-bit architectures (ARM64, x86-64), or 8 for unknown
    /// architectures (defaults to 64-bit).
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
    /// use ferros_core::types::Address;
    ///
    /// # let format = ferros_core::objfile::mock::MockObjectFormat::shared();
    /// let mut cache = SymbolCache::new(format);
    /// let descriptor = ImageDescriptor {
    ///     path: std::path::PathBuf::from("/usr/bin/prog"),
    ///     load_address: 0x100000000,
    /// };
    /// let image = cache.load_image(descriptor).unwrap();
    /// assert_eq!(image.pointer_size(), 8); // 64-bit
    /// ```
    pub fn pointer_size(&self) -> u8
    {
        self.executable.architecture.pointer_size_bytes()
    }

    pub(crate) fn endian(&self) -> RunTimeEndian
    {
        self.executable.endian.runtime()
    }

    pub(crate) fn relocated_address(&self, vmaddr: u64) -> u64
    {
        self.executable.mapping.relocate(vmaddr).unwrap_or(0)
    }

    pub(crate) fn eh_frame_section(&self) -> Option<(u64, &[u8])>
    {
        self.executable
            .eh_frame
            .as_ref()
            .map(|blob| (blob.address, blob.data.as_ref()))
    }

    pub(crate) fn eh_frame_hdr_section(&self) -> Option<(u64, &[u8])>
    {
        self.executable
            .eh_frame_hdr
            .as_ref()
            .map(|blob| (blob.address, blob.data.as_ref()))
    }

    pub(crate) fn debug_frame_section(&self) -> Option<(u64, &[u8])>
    {
        let debug_frame = self.debug.as_ref().ok()?.debug_frame.as_ref()?;
        Some((debug_frame.address, debug_frame.data.as_ref()))
    }

    /// Whether the image has source debug information. Without it the image still
    /// unwinds from its own unwind tables, but names no function and maps no line.
    #[must_use]
    pub fn has_debug_info(&self) -> bool
    {
        self.debug.is_ok()
    }

    /// Why the image has no source debug information, or `None` when it has some.
    pub(crate) fn debug_error(&self) -> Option<&DebuggerError>
    {
        self.debug.as_ref().err()
    }

    fn debug_sections(&self) -> Result<&DebugSections>
    {
        self.debug.as_ref().map_err(DebuggerError::duplicate)
    }

    pub(crate) fn unwind_hints(&self) -> Option<&dyn UnwindHints>
    {
        self.executable.unwind_hints.as_deref()
    }

    /// Get the unique identifier for this image.
    ///
    /// The ID is computed from the image's path, load address, and any slice.
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
    ///
    /// # let format = ferros_core::objfile::mock::MockObjectFormat::shared();
    /// let mut cache = SymbolCache::new(format);
    /// let descriptor = ImageDescriptor {
    ///     path: std::path::PathBuf::from("/usr/bin/prog"),
    ///     load_address: 0x100000000,
    /// };
    /// let image = cache.load_image(descriptor).unwrap();
    /// let id = image.id();
    /// ```
    pub fn id(&self) -> ImageId
    {
        self.executable.id
    }

    /// Get the path to the binary file.
    ///
    /// Returns the absolute path to the binary file on disk.
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
    ///
    /// # let format = ferros_core::objfile::mock::MockObjectFormat::shared();
    /// let mut cache = SymbolCache::new(format);
    /// let descriptor = ImageDescriptor {
    ///     path: std::path::PathBuf::from("/usr/bin/prog"),
    ///     load_address: 0x100000000,
    /// };
    /// let image = cache.load_image(descriptor).unwrap();
    /// let path = image.path();
    /// ```
    pub fn path(&self) -> &Path
    {
        &self.executable.path
    }

    /// When the image's file was last modified, as it was when this image was read from it.
    /// `None` when the file system did not say.
    pub(crate) fn modified(&self) -> Option<SystemTime>
    {
        self.executable.modified
    }

    /// Get the CPU architecture of this image.
    ///
    /// Returns `Architecture::Arm64` for ARM64 binaries, `Architecture::X86_64`
    /// for x86-64 binaries, or `Architecture::Unknown` for other architectures.
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
    /// use ferros_core::types::Architecture;
    ///
    /// # let format = ferros_core::objfile::mock::MockObjectFormat::shared();
    /// let mut cache = SymbolCache::new(format);
    /// let descriptor = ImageDescriptor {
    ///     path: std::path::PathBuf::from("/usr/bin/prog"),
    ///     load_address: 0x100000000,
    /// };
    /// let image = cache.load_image(descriptor).unwrap();
    /// match image.architecture() {
    ///     Architecture::Arm64 => println!("ARM64 binary"),
    ///     Architecture::X86_64 => println!("x86-64 binary"),
    ///     _ => println!("Unknown architecture"),
    /// }
    /// ```
    pub fn architecture(&self) -> Architecture
    {
        self.executable.architecture
    }

    /// Check if an address is within this image's address range.
    ///
    /// Returns `true` if the address falls within the image's runtime address
    /// range (from `load_address` to `load_address + size`).
    ///
    /// ## Parameters
    ///
    /// - `address`: The runtime address to check
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
    /// use ferros_core::types::Address;
    ///
    /// # let format = ferros_core::objfile::mock::MockObjectFormat::shared();
    /// let mut cache = SymbolCache::new(format);
    /// let descriptor = ImageDescriptor {
    ///     path: std::path::PathBuf::from("/usr/bin/prog"),
    ///     load_address: 0x100000000,
    /// };
    /// let image = cache.load_image(descriptor).unwrap();
    /// let addr = Address::from(0x100001000);
    /// if image.contains(addr) {
    ///     println!("Address is in this image");
    /// }
    /// ```
    pub fn contains(&self, address: Address) -> bool
    {
        self.executable.mapping.contains(address)
    }

    /// Convert a runtime address to a file address (link-time address).
    ///
    /// This method handles address relocation by subtracting the "slide" (offset
    /// between runtime and file addresses). Returns `None` if the address is not
    /// within this image's address range.
    ///
    /// ## Parameters
    ///
    /// - `address`: The runtime address to convert
    ///
    /// ## Returns
    ///
    /// `Some(file_address)` if the address is within this image, `None` otherwise.
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
    /// use ferros_core::types::Address;
    ///
    /// # let format = ferros_core::objfile::mock::MockObjectFormat::shared();
    /// let mut cache = SymbolCache::new(format);
    /// let descriptor = ImageDescriptor {
    ///     path: std::path::PathBuf::from("/usr/bin/prog"),
    ///     load_address: 0x100000000,
    /// };
    /// let image = cache.load_image(descriptor).unwrap();
    /// let runtime_addr = Address::from(0x100001000);
    /// if let Some(file_addr) = image.file_address(runtime_addr) {
    ///     // Use file_addr for DWARF lookups
    /// }
    /// ```
    pub fn file_address(&self, address: Address) -> Option<u64>
    {
        self.executable.mapping.file_address(address)
    }

    /// Convert a file virtual address within a mapped segment to a runtime address.
    pub fn runtime_address(&self, address: u64) -> Option<Address>
    {
        self.executable.mapping.runtime_address(address)
    }

    /// The lazily built line-table index slot, filled once by `symbols::lines` with the
    /// index or with the error that prevented building it.
    pub(super) fn line_index_cell(&self) -> &OnceCell<std::result::Result<LineIndex, SourceLookupError>>
    {
        &self.line_index
    }

    /// The lazily built function index slot, filled once by `symbols::functions` with the
    /// index or with the error that prevented building it.
    pub(super) fn function_index_cell(&self) -> &OnceCell<std::result::Result<FunctionIndex, SourceLookupError>>
    {
        &self.function_index
    }

    /// The image's DWARF, loaded on first use.
    ///
    /// # Errors
    /// Why the image has no source debug information, or why its DWARF does not load.
    pub(crate) fn dwarf(&self) -> Result<&OwnedDwarf>
    {
        let sections = self.debug_sections()?;
        self.dwarf_cache.get_or_try_init(|| {
            let mut dwarf = Dwarf::load(|section| Ok::<_, gimli::Error>(self.section_reader(sections, section)))
                .map_err(|err| DebuggerError::InvalidArgument(format!("failed to load DWARF: {err}")))?;
            // The frame, function and line indexes each parse every unit of this shared
            // handle, so every abbreviation table is read more than once: parse each once.
            dwarf.populate_abbreviations_cache(AbbreviationsCacheStrategy::All);
            Ok(dwarf)
        })
    }

    fn section_reader(&self, sections: &DebugSections, id: SectionId) -> OwnedReader
    {
        let data = DwarfSection::from_id(id)
            .and_then(|section| sections.dwarf.get(&section))
            .cloned()
            .unwrap_or_else(|| Arc::<[u8]>::from(Vec::new()));
        EndianArcSlice::new(data, self.executable.endian.runtime())
    }

    /// The linker's names for the code its debug information describes.
    pub(super) fn linker_names(&self) -> Option<&dyn LinkerNames>
    {
        self.debug.as_ref().ok()?.linker_names.as_deref()
    }

    pub(crate) fn dwarf_frames(&self, pc: u64) -> std::result::Result<Option<DwarfFrames<'_>>, String>
    {
        let dwarf = self.dwarf().map_err(|error| error.to_string())?;
        self.frame_index(dwarf)
            .map_err(|error| format!("failed to index frame units: {error}"))?
            .lookup(dwarf, self.linker_names(), pc)
    }

    /// Whether the code at the file address `pc` was compiled with optimization, if the debug
    /// information tells.
    pub(crate) fn is_optimized(&self, pc: u64) -> Option<bool>
    {
        let marks = self.debug.as_ref().ok()?.marks_optimized;
        let optimized = self.dwarf_frames(pc).ok()??.says_optimized()?;
        (optimized || marks).then_some(optimized)
    }

    /// Whether a Rust crate of the program itself in this image was compiled with optimization,
    /// if the debug information tells ([`FrameIndex::says_own_code_optimized`]).
    pub(crate) fn is_own_code_optimized(&self) -> Option<bool>
    {
        let sections = self.debug.as_ref().ok()?;
        let dwarf = self.dwarf().ok()?;
        let optimized = self.frame_index(dwarf).ok()?.says_own_code_optimized(dwarf)?;
        // A crate that is left out could be optimized.
        let knows_all = sections.marks_optimized && sections.incomplete.is_none();
        (optimized || knows_all).then_some(optimized)
    }

    /// Whether the image is known to have no debug information for Rust crates of the program's own,
    /// as one that Cargo's release profile built. The toolchain's `std` can have some all the same.
    /// So has an image without such crates, as one in C. Without debug information nothing tells
    /// the two apart, and with that of C only, Rust code without any can be linked to it.
    pub(crate) fn lacks_own_debug_info(&self) -> bool
    {
        if let Some(error) = self.debug_error() {
            return matches!(error, DebuggerError::NoDebugInfo { .. });
        }
        // What cannot be read is not missing.
        let Ok(dwarf) = self.dwarf() else { return false };
        self.frame_index(dwarf).is_ok_and(|index| !index.may_have_own_code(dwarf))
    }

    fn frame_index(&self, dwarf: &OwnedDwarf) -> std::result::Result<&FrameIndex, &gimli::Error>
    {
        self.frame_index.get_or_init(|| FrameIndex::build(dwarf)).as_ref()
    }

    /// Which code the image's debug information is known to leave out, and how to build with
    /// it. `None` when nothing is known to be left out, as when one crate of several was
    /// built without debug information: nothing records that. Also `None` for an image
    /// without any ([`Self::debug_error`]).
    pub(crate) fn missing_debug_info(&self) -> Option<String>
    {
        let sections = self.debug.as_ref().ok()?;
        let path = self.path().display();
        let units = self
            .dwarf()
            .ok()
            .and_then(|dwarf| self.frame_index(dwarf).ok()?.missing_lines(dwarf));
        // Cranelift first: rebuilding as `incomplete` says would not bring those lines back.
        match (units, &sections.incomplete) {
            (Some(MissingLines::Cranelift), _) => Some(format!(
                "{path} has code compiled by Cranelift, whose line information is not usable here. Build it with rustc's \
                 default backend (no `codegen-backend = \"cranelift\"` in the Cargo profile) to break in it"
            )),
            (_, Some(incomplete)) => Some(format!("{path} is missing debug information: {incomplete}")),
            (Some(MissingLines::Program), None) if sections.own_code => Some(format!(
                "{path} was built with debug information, but only the Rust toolchain's own crates have any left after \
                 linking. If that was linked after the object files were deleted, rebuild with split-debuginfo = \
                 \"packed\" or \"unpacked\". If the Cargo profile has `codegen-backend = \"cranelift\"`, which loses it \
                 too, build with the default backend"
            )),
            (Some(MissingLines::Program), None) => Some(format!(
                "{path} has debug information for the Rust toolchain's own crates only. If Cargo built it with less than \
                 `debug = 2`, set that in its profile (such as [profile.release]) and rebuild"
            )),
            (None, None) => None,
        }
    }

    /// Symbolicate an address to function names and source locations.
    ///
    /// This method maps a runtime address to its corresponding function name
    /// and source location using DWARF line information. It handles inlined
    /// functions by returning multiple frames (outermost to innermost).
    ///
    /// ## Parameters
    ///
    /// - `address`: The runtime address to symbolicate
    ///
    /// ## Returns
    ///
    /// `Some(symbolication)` if the address is found in this image, `None` otherwise.
    /// The symbolication contains multiple frames for inlined functions.
    ///
    /// ## Example
    ///
    /// ```rust,no_run
    /// use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
    /// use ferros_core::types::Address;
    ///
    /// # let format = ferros_core::objfile::mock::MockObjectFormat::shared();
    /// let mut cache = SymbolCache::new(format);
    /// let descriptor = ImageDescriptor {
    ///     path: std::path::PathBuf::from("/usr/bin/prog"),
    ///     load_address: 0x100000000,
    /// };
    /// let image = cache.load_image(descriptor).unwrap();
    /// let addr = Address::from(0x100001000);
    /// if let Some(symbolication) = image.symbolicate(addr) {
    ///     for frame in symbolication.frames {
    ///         println!("Function: {}", frame.symbol.display_name());
    ///         if let Some(loc) = frame.location {
    ///             println!("Location: {}:{}", loc.file, loc.line.unwrap_or(0));
    ///         }
    ///     }
    /// }
    /// ```
    pub fn symbolicate(&self, address: Address) -> Option<Symbolication>
    {
        let file_addr = match self.file_address(address) {
            Some(addr) => addr,
            None => {
                use tracing::debug;
                debug!(
                    "Address 0x{:x} not in image {}",
                    address.value(),
                    self.executable.path.display()
                );
                return None;
            }
        };

        let mut frames = match self.dwarf_frames(file_addr) {
            Ok(Some(frames)) => frames.symbols(file_addr),
            Ok(None) => return None,
            Err(error) => {
                tracing::debug!(file_addr, path = %self.executable.path.display(), %error, "failed to find DWARF frames");
                return None;
            }
        };
        for location in frames.iter_mut().filter_map(|frame| frame.location.as_mut()) {
            location.file = self.sources().local(std::mem::take(&mut location.file));
        }
        (!frames.is_empty()).then_some(Symbolication {
            image_id: self.executable.id,
            frames,
        })
    }

    /// A fresh handle on the image's DWARF, for an index that takes ownership of one.
    /// The sections are shared, not copied; only the section readers are new.
    ///
    /// # Errors
    ///
    /// [`SourceLookupError::DebugInfo`] when the image has no debug information or its
    /// DWARF sections cannot be loaded.
    pub(crate) fn load_dwarf(&self) -> std::result::Result<OwnedDwarf, SourceLookupError>
    {
        let sections = self
            .debug_sections()
            .map_err(|error| SourceLookupError::DebugInfo(error.to_string()))?;
        let mut dwarf = Dwarf::load(|section| Ok::<_, gimli::Error>(self.section_reader(sections, section)))
            .map_err(|error| SourceLookupError::DebugInfo(format!("failed to load DWARF: {error}")))?;
        // The owner parses each unit once; share only tables that several units use.
        dwarf.populate_abbreviations_cache(AbbreviationsCacheStrategy::Duplicates);
        Ok(dwarf)
    }

    /// The image's extension slot: a `T` that a higher layer keeps alongside this image,
    /// created with `T::default()` on the first call and returned by every later one.
    ///
    /// This module never names `T`. The slot holds exactly one type for the life of the
    /// image, so each caller must ask for the same `T`; the value reader is the only one
    /// (its per-image types and statics).
    ///
    /// # Panics
    ///
    /// When called with a different `T` than the call that filled the slot.
    pub(crate) fn extension<T: Any + Default + Send + Sync>(&self) -> &T
    {
        self.extension
            .get_or_init(|| Box::new(T::default()))
            .downcast_ref()
            .expect("BinaryImage::extension is used with a single type")
    }
}

#[cfg(test)]
mod tests
{
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::ImageId;
    use crate::objfile::{ByteOrder, DebugSections, DwarfSection, LinkerNames};
    use crate::symbols::fuzz::{FILE_BASE, load_sections};
    use crate::symbols::lines::synthetic::{Naming, TestUnit, write};

    /// Each index parses every unit of the shared DWARF handle, so its abbreviation tables
    /// are parsed once, when the DWARF loads, and handed out from the cache after that.
    #[test]
    fn shared_dwarf_parses_each_abbreviation_table_once()
    {
        let mut first = TestUnit::new("/src", "a.rs");
        first.functions = vec![("a", vec![(0x1000, 0x1008)], None)];
        let mut second = TestUnit::new("/src", "b.rs");
        second.functions = vec![("b", vec![(0x2000, 0x2008)], None)];
        let written = write(&[first, second]);
        let dwarf = written
            .sections
            .iter()
            .filter_map(|(&id, data)| Some((DwarfSection::from_id(id)?, Arc::<[u8]>::from(data.as_slice()))))
            .collect::<HashMap<_, _>>();
        let debug = DebugSections {
            dwarf,
            debug_frame: None,
            incomplete: None,
            own_code: false,
            marks_optimized: false,
            linker_names: None,
        };
        let (_cache, image) = load_sections(ByteOrder::Little, FILE_BASE, debug).expect("load synthetic image");

        let dwarf = image.dwarf().expect("DWARF loads");
        let mut units = dwarf.units();
        let mut seen = 0;
        while let Some(header) = units.next().expect("unit header") {
            let once = dwarf.abbreviations(&header).expect("abbreviations");
            let again = dwarf.abbreviations(&header).expect("abbreviations");
            assert!(Arc::ptr_eq(&once, &again), "unit {seen}: abbreviations parsed again");
            seen += 1;
        }
        assert_eq!(seen, 2);
    }

    #[test]
    fn image_id_conventions()
    {
        const ID: ImageId = ImageId::new(0xdead_beef);
        const RAW: u64 = ID.raw();
        assert_eq!(RAW, 0xdead_beef);

        let high = ImageId::new(u64::MAX);
        assert_eq!(ImageId::from(0xdead_beef_u64), ID);
        assert_eq!(u64::from(ID), 0xdead_beef_u64);
        assert_eq!(ID.to_string(), "0xdeadbeef");
        assert!(ID < high);

        let mut set = HashSet::new();
        set.insert(ID);
        set.insert(high);
        assert_eq!(set.len(), 2);
    }

    /// Issue #1402: an image that records code of its own with debug information, but whose
    /// units are all the toolchain's, lost it when linked: `debug = 2` would not help. Nothing
    /// tells deleted object files from Cranelift's (issue #1507), so both are named. What the format says is missing comes first.
    #[test]
    fn missing_debug_info_follows_what_the_format_records()
    {
        let mut unit = TestUnit::new("/rustc/0ef1bc38", "library/std/src/lib.rs/@/std.d28d9deb04fda6f8-cgu.0");
        unit.functions = vec![("a", vec![(0x1000, 0x1008)], None)];
        let written = write(&[unit]);
        let dwarf = written
            .sections
            .iter()
            .filter_map(|(&id, data)| Some((DwarfSection::from_id(id)?, Arc::<[u8]>::from(data.as_slice()))))
            .collect::<HashMap<_, _>>();
        let missing = |own_code, incomplete: Option<&str>| {
            let debug = DebugSections {
                dwarf: dwarf.clone(),
                debug_frame: None,
                incomplete: incomplete.map(str::to_owned),
                own_code,
                marks_optimized: false,
                linker_names: None,
            };
            let (_cache, image) = load_sections(ByteOrder::Little, FILE_BASE, debug).expect("load synthetic image");
            image.missing_debug_info().expect("the program has no unit")
        };
        assert!(missing(false, None).contains("`debug = 2`"));
        let lost = missing(true, None);
        assert!(lost.contains("split-debuginfo") && lost.contains("cranelift"), "{lost}");
        assert!(!lost.contains("debug = 2"), "{lost}");
        assert!(missing(true, Some("the files are gone")).ends_with("is missing debug information: the files are gone"));
    }

    /// A DWARF 4 compile unit without code: its name, directory and producer, and what it notes
    /// about optimization. Its abbreviations are at `table`.
    fn unit(name: &str, directory: &str, producer: &str, optimized: Option<bool>, table: u8) -> Vec<u8>
    {
        let mut unit = vec![4, 0, table, 0, 0, 0, 8, if optimized.is_some() { 1 } else { 2 }];
        for text in [name, directory, producer] {
            unit.extend_from_slice(text.as_bytes());
            unit.push(0);
        }
        unit.extend(optimized.map(u8::from));
        let length = u32::try_from(unit.len()).expect("a short unit");
        [length.to_le_bytes().as_slice(), &unit].concat()
    }

    fn is_own_code_optimized(units: &[Vec<u8>], marks_optimized: bool, incomplete: bool) -> Option<bool>
    {
        own_code(units, marks_optimized, incomplete).0
    }

    /// Whether the program's own code is optimized, and whether it lacks debug information.
    fn own_code(units: &[Vec<u8>], marks_optimized: bool, incomplete: bool) -> (Option<bool>, bool)
    {
        // DW_AT_name, DW_AT_comp_dir and DW_AT_producer (string), and in the first of the two
        // DW_AT_APPLE_optimized (flag).
        let abbrev = b"\x01\x11\x00\x03\x08\x1b\x08\x25\x08\xe1\x7f\x0c\x00\x00\
                       \x02\x11\x00\x03\x08\x1b\x08\x25\x08\x00\x00\x00";
        let sections = [
            (DwarfSection::DebugInfo, units.concat()),
            (DwarfSection::DebugAbbrev, abbrev.to_vec()),
        ];
        let debug = DebugSections {
            dwarf: sections.into_iter().map(|(id, data)| (id, Arc::from(data))).collect(),
            marks_optimized,
            incomplete: incomplete.then(|| "a file is gone".to_owned()),
            ..DebugSections::default()
        };
        let (_cache, image) = load_sections(ByteOrder::Little, FILE_BASE, debug).expect("load synthetic image");
        (image.is_own_code_optimized(), image.lacks_own_debug_info())
    }

    /// Issue #1534: `std` has debug information in a program whose own code has none.
    #[test]
    fn a_program_lacks_debug_information_only_when_none_of_its_code_has_any()
    {
        let of = |directory, producer, table| unit("src/main.rs/@/app.0123-cgu.0", directory, producer, None, table);
        let std = of("/rustc/0ef1bc38", "rustc", 0);
        let own = of("/work/app", "rustc", 0);
        let lacks = |units: &[Vec<u8>]| own_code(units, false, false).1;
        assert!(lacks(std::slice::from_ref(&std)));
        assert!(lacks(&[std.clone(), unit("native.c", "/work/app", "clang", None, 0)]));
        assert!(!lacks(&[std.clone(), own]));
        // Cranelift's units lose their names, and what cannot be read can be anything.
        let nameless = unit("", "", "rustc version 1.100.0 with cranelift 0.138.0", None, 0);
        assert!(!lacks(&[std.clone(), nameless]));
        assert!(!lacks(&[std, of("/work/app", "rustc", 200)]));
    }

    /// Issue #1531: `std` and its dependencies are optimized in every program, and others can be.
    #[test]
    fn only_the_programs_own_crates_make_it_optimized()
    {
        const RUSTC: &str = "clang LLVM (rustc version 1.100.0)";
        const STD: &str = "/rustc/0ef1bc38";
        const DEPENDENCY: &str = "/home/me/.cargo/registry/src/index.crates.io-1/dep-1.0.0";
        let own = |optimized| unit("src/main.rs/@/app.0123-cgu.0", "/work/app", RUSTC, optimized, 0);
        let other = |name: &str, directory| unit(name, directory, RUSTC, Some(true), 0);
        let answer = |units: &[Vec<u8>]| is_own_code_optimized(units, true, false);

        assert_eq!(answer(&[own(Some(true))]), Some(true));
        assert_eq!(answer(&[own(None)]), Some(false));
        assert_eq!(answer(&[own(None), own(Some(false))]), Some(false));
        assert_eq!(answer(&[own(None), other("src/lib.rs/@/0123", "/work/lib")]), Some(true));
        let not_own = [
            other("library/std/src/lib.rs/@/std.0123-cgu.0", STD),
            other("/rust/deps/hashbrown-0.16.0/src/lib.rs/@/hashbrown.0123-cgu.0", STD),
            other("src/lib.rs/@/dep.0123-cgu.0", DEPENDENCY),
            other(&format!("{DEPENDENCY}/src/lib.rs/@/0123"), "/work/app"),
            // As Cargo's `trim-paths` names it.
            other(
                "/cargo/registry/src/index.crates.io-1/dep-1.0.0/src/lib.rs/@/0123",
                "/work/app",
            ),
            other("native.c", "/work/app"),
        ];
        for library in not_own {
            assert_eq!(answer(std::slice::from_ref(&library)), None);
            assert_eq!(answer(&[own(None), library]), Some(false));
        }
    }

    #[test]
    fn whether_a_program_is_optimized_is_not_known_when_a_part_does_not_tell()
    {
        let of = |producer, optimized, table| unit("src/main.rs/@/app.0123-cgu.0", "/work/app", producer, optimized, table);
        let (plain, optimized) = (of("rustc", None, 0), of("rustc", Some(true), 0));
        let cranelift = of("rustc version 1.100.0 with cranelift 0.138.0", None, 0);
        let unreadable = of("rustc", None, 200);
        for missing in [cranelift, unreadable] {
            assert_eq!(is_own_code_optimized(&[plain.clone(), missing.clone()], true, false), None);
            assert_eq!(is_own_code_optimized(&[missing, optimized.clone()], true, false), Some(true));
        }
        for (marks, incomplete) in [(false, false), (true, true), (false, true)] {
            assert_eq!(is_own_code_optimized(std::slice::from_ref(&plain), marks, incomplete), None);
            assert_eq!(
                is_own_code_optimized(std::slice::from_ref(&optimized), marks, incomplete),
                Some(true)
            );
        }
        assert_eq!(is_own_code_optimized(&[], true, false), None);
    }

    /// Names the function at `FILE_BASE + 0x1000`, and counts how often it is asked.
    struct Names(Arc<AtomicUsize>);

    impl LinkerNames for Names
    {
        fn names_at(&self, address: u64) -> Vec<String>
        {
            self.0.fetch_add(1, Ordering::Relaxed);
            let name = "_RNvNtCs8taJvbrgsMz_2lt5inner4work".to_owned();
            if address == FILE_BASE + 0x1000 {
                vec![name]
            } else {
                Vec::new()
            }
        }
    }

    /// Issue #1400: naming the frames of a backtrace never builds the function index, which
    /// reads the whole image, and asks for the linker's names only with line tables only: not
    /// for the `#[no_mangle]` function of a build with full debug info, though it has no
    /// linkage name either.
    #[test]
    fn a_frame_is_named_without_the_function_index()
    {
        for (naming, expected, lookups) in [(Naming::Namespace("lt"), "work", 0), (Naming::Bare, "lt::inner::work", 1)] {
            let mut unit = TestUnit::new("/src", "lt.rs");
            let function = |name, at| (name, vec![(FILE_BASE + at, FILE_BASE + at + 8)], None);
            unit.functions = vec![function("work", 0x1000), function("other", 0x2000)];
            unit.naming = naming;
            unit.rows = vec![(FILE_BASE + 0x1000, 3)];
            unit.end = FILE_BASE + 0x1008;
            let asked = Arc::new(AtomicUsize::new(0));
            let debug = DebugSections {
                dwarf: write(&[unit])
                    .sections
                    .iter()
                    .filter_map(|(&id, data)| Some((DwarfSection::from_id(id)?, Arc::<[u8]>::from(data.as_slice()))))
                    .collect(),
                linker_names: Some(Arc::new(Names(asked.clone()))),
                ..DebugSections::default()
            };
            let (_cache, image) = load_sections(ByteOrder::Little, FILE_BASE, debug).expect("load synthetic image");
            let at = image.runtime_address(FILE_BASE + 0x1004).expect("in the image");
            let frames = image.symbolicate(at).expect("symbolicated").frames;
            assert_eq!(frames[0].symbol.display_name(), expected);
            assert_eq!(asked.load(Ordering::Relaxed), lookups, "{expected}");
            assert!(image.function_index_cell().get().is_none(), "{expected}: the index was built");
        }
    }
}
