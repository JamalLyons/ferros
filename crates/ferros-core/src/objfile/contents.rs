//! What an [`ObjectFormat`](super::ObjectFormat) reads from a mapped header and from an
//! image's file, in terms the engine understands without knowing the format.

use std::collections::HashMap;
use std::sync::Arc;

use gimli::{RunTimeEndian, SectionId};

use super::{ImageMapping, LoadInputs};
use crate::types::{Address, Architecture, BuildIdentity};

/// A DWARF section the engine reads, named by the engine rather than by its DWARF reader
/// so that a format crate does not depend on the reader's version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum DwarfSection
{
    /// `.debug_abbrev`.
    DebugAbbrev,
    /// `.debug_addr`.
    DebugAddr,
    /// `.debug_info`.
    DebugInfo,
    /// `.debug_line`.
    DebugLine,
    /// `.debug_line_str`.
    DebugLineStr,
    /// `.debug_ranges`.
    DebugRanges,
    /// `.debug_rnglists`.
    DebugRngLists,
    /// `.debug_str`.
    DebugStr,
    /// `.debug_str_offsets`.
    DebugStrOffsets,
    /// `.debug_types`.
    DebugTypes,
    /// `.debug_loc`.
    DebugLoc,
    /// `.debug_loclists`.
    DebugLocLists,
    /// `.debug_pubnames`.
    DebugPubNames,
    /// `.debug_pubtypes`.
    DebugPubTypes,
    /// `.debug_frame`.
    DebugFrame,
    /// `.debug_macro`.
    DebugMacro,
    /// `.debug_cu_index`.
    DebugCuIndex,
    /// `.debug_tu_index`.
    DebugTuIndex,
    /// `.debug_aranges`.
    DebugAranges,
}

impl DwarfSection
{
    /// The section's ELF-style name, such as `.debug_info`. A format that spells its
    /// sections differently maps from this name.
    #[must_use]
    pub const fn name(self) -> &'static str
    {
        match self {
            Self::DebugAbbrev => ".debug_abbrev",
            Self::DebugAddr => ".debug_addr",
            Self::DebugInfo => ".debug_info",
            Self::DebugLine => ".debug_line",
            Self::DebugLineStr => ".debug_line_str",
            Self::DebugRanges => ".debug_ranges",
            Self::DebugRngLists => ".debug_rnglists",
            Self::DebugStr => ".debug_str",
            Self::DebugStrOffsets => ".debug_str_offsets",
            Self::DebugTypes => ".debug_types",
            Self::DebugLoc => ".debug_loc",
            Self::DebugLocLists => ".debug_loclists",
            Self::DebugPubNames => ".debug_pubnames",
            Self::DebugPubTypes => ".debug_pubtypes",
            Self::DebugFrame => ".debug_frame",
            Self::DebugMacro => ".debug_macro",
            Self::DebugCuIndex => ".debug_cu_index",
            Self::DebugTuIndex => ".debug_tu_index",
            Self::DebugAranges => ".debug_aranges",
        }
    }

    /// The section whose ELF-style [`name`](Self::name) is `name`, if the engine reads it.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self>
    {
        DWARF_SECTIONS.iter().copied().find(|section| section.name() == name)
    }

    /// The DWARF reader's id for this section.
    pub(crate) const fn id(self) -> SectionId
    {
        match self {
            Self::DebugAbbrev => SectionId::DebugAbbrev,
            Self::DebugAddr => SectionId::DebugAddr,
            Self::DebugInfo => SectionId::DebugInfo,
            Self::DebugLine => SectionId::DebugLine,
            Self::DebugLineStr => SectionId::DebugLineStr,
            Self::DebugRanges => SectionId::DebugRanges,
            Self::DebugRngLists => SectionId::DebugRngLists,
            Self::DebugStr => SectionId::DebugStr,
            Self::DebugStrOffsets => SectionId::DebugStrOffsets,
            Self::DebugTypes => SectionId::DebugTypes,
            Self::DebugLoc => SectionId::DebugLoc,
            Self::DebugLocLists => SectionId::DebugLocLists,
            Self::DebugPubNames => SectionId::DebugPubNames,
            Self::DebugPubTypes => SectionId::DebugPubTypes,
            Self::DebugFrame => SectionId::DebugFrame,
            Self::DebugMacro => SectionId::DebugMacro,
            Self::DebugCuIndex => SectionId::DebugCuIndex,
            Self::DebugTuIndex => SectionId::DebugTuIndex,
            Self::DebugAranges => SectionId::DebugAranges,
        }
    }

    /// The section the DWARF reader asks for by `id`, if the engine reads it.
    pub(crate) fn from_id(id: SectionId) -> Option<Self>
    {
        DWARF_SECTIONS.iter().copied().find(|section| section.id() == id)
    }
}

/// The DWARF sections the engine reads, in the order a format may look them up. A format
/// returns any of them it finds in [`DebugSections::dwarf`]; one it does not return reads
/// as empty. Append new sections to preserve the section kinds in serialized mock images.
pub const DWARF_SECTIONS: &[DwarfSection] = &[
    DwarfSection::DebugAbbrev,
    DwarfSection::DebugAddr,
    DwarfSection::DebugInfo,
    DwarfSection::DebugLine,
    DwarfSection::DebugLineStr,
    DwarfSection::DebugRanges,
    DwarfSection::DebugRngLists,
    DwarfSection::DebugStr,
    DwarfSection::DebugStrOffsets,
    DwarfSection::DebugTypes,
    DwarfSection::DebugLoc,
    DwarfSection::DebugLocLists,
    DwarfSection::DebugPubNames,
    DwarfSection::DebugPubTypes,
    DwarfSection::DebugFrame,
    DwarfSection::DebugMacro,
    DwarfSection::DebugCuIndex,
    DwarfSection::DebugTuIndex,
    DwarfSection::DebugAranges,
];

/// The byte order of an image's DWARF and call frame information.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByteOrder
{
    /// Least significant byte first.
    Little,
    /// Most significant byte first.
    Big,
}

impl ByteOrder
{
    /// The DWARF reader's byte order.
    pub(crate) const fn runtime(self) -> RunTimeEndian
    {
        match self {
            Self::Little => RunTimeEndian::Little,
            Self::Big => RunTimeEndian::Big,
        }
    }
}

/// Which build of an image is mapped, and which part of its file holds it.
///
/// A format whose files can hold several images (one per architecture, for example)
/// fills `selector` with whatever names the mapped one; the engine never interprets it.
/// It is part of the symbol cache's key, so two slices of one file at one address are
/// cached apart, and it is passed back to
/// [`ObjectFormat::open_image`](super::ObjectFormat::open_image). `build_id` is the
/// build identity the mapped header records, completed by the loader's report when the
/// header's could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageSlice
{
    selector: Arc<[u8]>,
    build_id: BuildIdentity,
}

impl ImageSlice
{
    /// A slice named by the format-defined `selector`, of the build `build_id`.
    #[must_use]
    pub fn new(selector: impl Into<Arc<[u8]>>, build_id: BuildIdentity) -> Self
    {
        Self {
            selector: selector.into(),
            build_id,
        }
    }

    /// The format-defined bytes that name this slice.
    #[must_use]
    pub fn selector(&self) -> &[u8]
    {
        &self.selector
    }

    /// The slice's build identity.
    #[must_use]
    pub const fn build_id(&self) -> BuildIdentity
    {
        self.build_id
    }

    /// This slice with its build identity completed by a later report
    /// ([`BuildIdentity::or_later`]): an unknown id becomes a known one.
    #[must_use]
    pub fn or_later(mut self, later: BuildIdentity) -> Self
    {
        self.build_id = self.build_id.or_later(later);
        self
    }
}

/// What [`ObjectFormat::map_image`](super::ObjectFormat::map_image) read from one mapped
/// header.
#[derive(Debug, Clone)]
pub struct MappedImage
{
    /// The image's segment layout, or why the header could not be read or parsed.
    pub mapping: Result<ImageMapping, String>,
    /// Which slice and build is mapped; `None` when the header could not be read.
    pub slice: Option<ImageSlice>,
}

/// One section's bytes and its file (link-time) virtual address.
#[derive(Debug, Clone)]
pub struct SectionData
{
    /// The section's link-time address.
    pub address: u64,
    /// The section's bytes, uncompressed.
    pub data: Arc<[u8]>,
}

/// What [`ObjectFormat::open_image`](super::ObjectFormat::open_image) read of one image:
/// the image file's own layout and unwind information, and, apart from it, the source
/// debug information the format found for it.
///
/// The two halves are independent. An image whose file has unwind tables but no usable
/// debug information (no companion file was found) still unwinds: `debug` is then an
/// error and the rest is filled. Both halves describe the build the session asked for, at
/// the same load address.
pub struct ImageContents
{
    /// The image's architecture.
    pub architecture: Architecture,
    /// Byte order of the image's DWARF and CFI.
    pub endian: ByteOrder,
    /// The build identity the opened file records: [`BuildIdentity::Absent`] when it
    /// records none, [`BuildIdentity::Unknown`] when the format could not tell. When the
    /// file was opened while the mapped build was unknown and the loader reports the mapped
    /// id later, the session stops serving the file unless this can be the same build
    /// ([`same_build`](crate::objfile::same_build)).
    pub build_id: BuildIdentity,
    /// The file's segment layout at the load address.
    pub mapping: ImageMapping,
    /// `.eh_frame` (or the format's equivalent) of the image file itself, whose FDE
    /// ranges are runtime addresses once its own address is relocated.
    pub eh_frame: Option<SectionData>,
    /// `.eh_frame_hdr`, the binary-search table over `eh_frame`.
    pub eh_frame_hdr: Option<SectionData>,
    /// Per-function unwind hints of the format, consulted before the CFI.
    pub unwind_hints: Option<Box<dyn UnwindHints>>,
    /// The image's source debug information, from the file or a companion file the
    /// format found, or why there is none.
    ///
    /// [`DebuggerError::NoDebugInfo`](crate::DebuggerError::NoDebugInfo) when the image
    /// has no usable debug information; other errors for debug information that could
    /// not be read or parsed. The session checks the format's
    /// [`load_inputs`](super::ObjectFormat::load_inputs) before reusing either failure.
    pub debug: crate::Result<DebugSections>,
}

/// Re-read companion debug information for an already validated executable without
/// reparsing it. Returned by [`ObjectFormat::open_image_with_debug_retry`](super::ObjectFormat::open_image_with_debug_retry).
#[derive(Clone)]
pub struct DebugInfoRetry
{
    pub(crate) inputs: LoadInputs,
    read: Arc<dyn Fn() -> crate::Result<DebugSections> + Send + Sync>,
}

impl std::fmt::Debug for DebugInfoRetry
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("DebugInfoRetry")
            .field("inputs", &self.inputs)
            .finish_non_exhaustive()
    }
}

impl DebugInfoRetry
{
    /// Save the operation and stamps of any companion paths derived from the opened
    /// image. Capture those stamps before the initial lookup so changes during it can
    /// trigger another attempt.
    pub fn new(inputs: LoadInputs, read: impl Fn() -> crate::Result<DebugSections> + Send + Sync + 'static) -> Self
    {
        Self {
            inputs,
            read: Arc::new(read),
        }
    }

    /// Repeat discovery, returning the result and a retry with freshly stamped inputs.
    pub fn retry(&self) -> (crate::Result<DebugSections>, Self)
    {
        let inputs = self.inputs.refresh();
        let debug = (self.read)();
        (
            debug,
            Self {
                inputs,
                read: self.read.clone(),
            },
        )
    }
}

impl std::fmt::Debug for ImageContents
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("ImageContents")
            .field("architecture", &self.architecture)
            .field("endian", &self.endian)
            .field("build_id", &self.build_id)
            .field("mapping", &self.mapping)
            .field("eh_frame", &self.eh_frame.is_some())
            .field("eh_frame_hdr", &self.eh_frame_hdr.is_some())
            .field("unwind_hints", &self.unwind_hints.is_some())
            .field("debug", &self.debug)
            .finish()
    }
}

/// Source debug information of one image ([`ImageContents::debug`]): its DWARF, from the
/// image file or a companion debug file. The image file's own unwind tables are not here.
#[derive(Clone, Default)]
pub struct DebugSections
{
    /// DWARF sections by id (see [`DWARF_SECTIONS`]). A missing section reads as empty.
    pub dwarf: HashMap<DwarfSection, Arc<[u8]>>,
    /// `.debug_frame`, whose FDE ranges are file addresses.
    pub debug_frame: Option<SectionData>,
    /// Why `dwarf` is known to leave out code that was compiled with debug information, and
    /// how to build so that it does not. `None` when the format knows of nothing left out. A
    /// breakpoint whose location is not found reports it.
    pub incomplete: Option<String>,
    /// Whether the image records that it was linked from code of its own with debug
    /// information, besides libraries: `dwarf` without any then lost it on the way. `false`
    /// when the format does not know.
    pub own_code: bool,
    /// Whether the compilers for this format note in `dwarf` which units they optimized, so that
    /// one without the note was not. `false` when a missing note says nothing.
    pub marks_optimized: bool,
    /// The names the linker recorded for the same code, for functions `dwarf` names without
    /// their path. `None` when the format has none to offer.
    pub linker_names: Option<Arc<dyn LinkerNames>>,
}

impl std::fmt::Debug for DebugSections
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("DebugSections")
            .field("dwarf", &self.dwarf.keys().collect::<Vec<_>>())
            .field("debug_frame", &self.debug_frame.is_some())
            .field("incomplete", &self.incomplete)
            .field("own_code", &self.own_code)
            .field("marks_optimized", &self.marks_optimized)
            .field("linker_names", &self.linker_names.is_some())
            .finish()
    }
}

/// The names in the symbol table of a file with debug information
/// ([`DebugSections::linker_names`]).
///
/// Debug information with line tables only names a function without its module and type
/// (`work` for `my_crate::inner::work`); the linker's symbol for it has the whole path. The
/// engine asks only about such functions, so an implementor reads the table when first
/// asked, not when it opens the image. It is then asked often and keeps what it read: the
/// answers for one image must not change.
pub trait LinkerNames: Send + Sync
{
    /// Every name of the function that starts exactly at `address` (a link-time address, as in
    /// the debug information), still mangled but without the decoration the format adds.
    /// Functions with the same code can share an address and then all of them are named.
    /// Empty without a symbol there, and always when the table can no longer be read or is
    /// another build's.
    fn names_at(&self, address: u64) -> Vec<String>;
}

/// A format's own per-function unwind table, as hints the unwinder applies before the
/// image's CFI (see `symbols/unwind/`).
pub trait UnwindHints: Send + Sync
{
    /// The hint for the function containing the runtime `address`, or `None` when the
    /// table has no usable entry for it: the unwinder then searches the CFI.
    fn lookup(&self, address: Address) -> Option<FunctionUnwind>;
}

/// The unwind hint of one function ([`UnwindHints::lookup`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionUnwind
{
    /// Runtime address of the first instruction the hint covers. A table may give one
    /// entry to a run of adjacent functions; this is the first of them.
    pub start: Address,
    /// How the function's caller is found.
    pub hint: UnwindHint,
}

/// How to find a function's caller, as an [`UnwindHints`] table states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnwindHint
{
    /// The function's FDE is at this offset in the image's `eh_frame`.
    Cfi
    {
        /// Offset of the FDE in [`ImageContents::eh_frame`].
        eh_frame_offset: usize,
    },
    /// A leaf that saves neither the return address nor the frame pointer: the return
    /// address stays in the link register and the function allocates `stack_size` bytes
    /// below its caller's stack pointer.
    Leaf
    {
        /// Bytes allocated on the stack.
        stack_size: u64,
        /// Saved registers relative to the caller's stack pointer.
        saved: SavedRegisterSlots,
    },
    /// The function keeps a standard frame record at the frame pointer.
    FrameRecord
    {
        /// Saved registers relative to the frame pointer.
        saved: SavedRegisterSlots,
    },
}

/// Packed, 8-byte register saves in a frame: general registers, then the low halves of SIMD
/// and floating-point registers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SavedRegisterSlots
{
    /// Bit `n` identifies DWARF register `n`. Registers occupy consecutive slots in
    /// ascending register order, from higher to lower addresses.
    pub mask: u32,
    /// Bit `n` identifies SIMD and floating-point register `n` (V`n` on arm64), of which the
    /// low 64 bits are saved. Their slots follow the last one of [`mask`](Self::mask), in the
    /// same order.
    pub vector_mask: u32,
    /// The first slot's signed byte offset from the base named by the hint.
    /// Ignored when both masks are empty.
    pub first_offset: i32,
}
