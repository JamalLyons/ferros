//! The Mach-O implementation of [`ferros_core::objfile::ObjectFormat`].
//!
//! [`MachOFormat`] answers the engine's container questions for 64-bit little-endian
//! Mach-O images as mapped in a target:
//!
//! - **Symbol tables** (`symtab`): an image's `LC_SYMTAB`, `LC_FUNCTION_STARTS`,
//!   executable sections, `__eh_frame` ranges and `__unwind_info` entry starts, read from
//!   the mapped image. This
//!   includes images in the dyld shared cache, which have no file of their own.
//! - **Unlisted images**: code that no listed image contains (an image a backend leaves
//!   out, or code mapped outside every image) is named from the nearest `MH_MAGIC_64`
//!   header before it. Images in the dyld shared cache start on 4 KiB boundaries, finer
//!   than the 16 KiB page, so that is the alignment searched; the session decides which
//!   regions to search and caches what each probe found.
//! - **Mapped images** ([`image`]): the segment layout of a mapped header (without
//!   `__PAGEZERO`) and its [`SliceIdentity`] (CPU type, subtype and `LC_UUID`), which picks
//!   the slice of a universal file to read (#169, #175).
//! - **Image files** ([`image`], [`debuginfo`]): DWARF from the image, its `.dSYM`, a
//!   cache keyed by UUID and debug map, or `dsymutil` ([`DebugInfoOptions`]); `__eh_frame`,
//!   `__eh_frame_hdr`, and `__unwind_info` (Apple compact unwind, `compact_unwind`) as
//!   the engine's unwind hints.
//!
//! Mach-O prefixes C-level names with an underscore (`_main`, `__ZN...`), which is not
//! part of the function's name; [`MappedSymbols::function_name`] removes it.

pub(crate) mod compact_unwind;
pub mod debuginfo;
#[cfg(any(test, fuzzing))]
pub mod fuzz;
pub mod image;
mod object_record;
pub(crate) mod symtab;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use ferros_core::error::Result as EngineResult;
use ferros_core::objfile::{
    DebugInfoRetry, FileIdentityReader, ImageContents, ImageProbe, ImageSlice, MappedImage, MappedSymbols, ObjectFormat,
    SymbolIndex, SymbolKey, TargetMemory,
};
use ferros_core::types::Address;
use object::Endianness;
use object::macho::MachHeader64;
use object::read::macho::MachHeader as _;

pub use self::debuginfo::DebugInfoOptions;
pub use self::image::SliceIdentity;
#[cfg(any(test, feature = "test-util"))]
pub use self::image::{file_mapping, slice_mapping};
use self::symtab::{Boundary, SymbolTable, SymtabLayout};

/// `MH_MAGIC_64`, the first word of a 64-bit Mach-O header.
pub(crate) const MH_MAGIC_64: u32 = 0xfeed_facf;

/// Size of a 64-bit Mach-O header, which precedes its load commands.
pub const MACH_HEADER_SIZE: usize = 32;

/// Largest `sizeofcmds` read from a target.
const MAX_LOAD_COMMANDS_SIZE: usize = 1 << 20;

/// Alignment of Mach-O headers searched for: images in the dyld shared cache start on
/// 4 KiB boundaries.
const UNLISTED_IMAGE_ALIGNMENT: u64 = 0x1000;

/// Longest symbol name read; a longer one is cut off here.
const MAX_SYMBOL_NAME: usize = 4096;

/// The Mach-O [`ObjectFormat`]. See the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct MachOFormat
{
    debug_info: DebugInfoOptions,
}

impl MachOFormat
{
    /// The format with the default [`DebugInfoOptions`].
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// The format with explicit companion debug-info discovery options.
    #[must_use]
    pub fn with_debug_info_options(debug_info: DebugInfoOptions) -> Self
    {
        Self { debug_info }
    }

    /// The format with the default options, as a session holds it.
    #[must_use]
    pub fn shared() -> Arc<dyn ObjectFormat>
    {
        Arc::new(Self::default())
    }

    /// This format as a session holds it.
    #[must_use]
    pub fn into_shared(self) -> Arc<dyn ObjectFormat>
    {
        Arc::new(self)
    }
}

/// Bytes of the header and load commands, given the first [`MACH_HEADER_SIZE`] bytes of a
/// 64-bit Mach-O header. The size is target-controlled: it is bounded before anyone
/// allocates it.
///
/// # Errors
/// A description of why `header` does not start a 64-bit Mach-O header, or why its load
/// commands are too large.
pub fn header_size(header: &[u8]) -> Result<usize, String>
{
    let mach = MachHeader64::<Endianness>::parse(header, 0).map_err(|error| format!("invalid image header: {error}"))?;
    let endian = mach.endian().map_err(|error| format!("invalid image header: {error}"))?;
    usize::try_from(mach.sizeofcmds(endian))
        .ok()
        .filter(|&commands| commands <= MAX_LOAD_COMMANDS_SIZE)
        .map(|commands| commands + MACH_HEADER_SIZE)
        .ok_or_else(|| "image load commands exceed the size limit".to_owned())
}

/// The Mach-O header and load commands mapped at `load_address`.
fn read_mapped_header(memory: &mut dyn TargetMemory, load_address: Address) -> Result<Vec<u8>, String>
{
    let header = memory
        .read(load_address, MACH_HEADER_SIZE)
        .map_err(|error| format!("reading the Mach-O header at {load_address}: {error}"))?;
    let size = header_size(&header).map_err(|error| format!("header at {load_address}: {error}"))?;
    memory
        .read(load_address, size)
        .map_err(|error| format!("reading {size} bytes of load commands at {load_address}: {error}"))
}

fn mapped_layout(memory: &mut dyn TargetMemory, load_address: Address) -> Result<Arc<MachOSymbols>, String>
{
    let header = read_mapped_header(memory, load_address)?;
    let layout = SymtabLayout::from_header(&header, load_address.value()).map_err(|error| error.to_string())?;
    Ok(Arc::new(MachOSymbols { layout }))
}

impl ObjectFormat for MachOFormat
{
    fn mapped_symbols(&self, memory: &mut dyn TargetMemory, load_address: Address)
    -> Result<Arc<dyn MappedSymbols>, String>
    {
        Ok(mapped_layout(memory, load_address)?)
    }

    fn unlisted_image_alignment(&self) -> Option<u64>
    {
        Some(UNLISTED_IMAGE_ALIGNMENT)
    }

    /// Whether a usable Mach-O header starts at `at`: an `MH_MAGIC_64` word whose header
    /// parses into a symbol table layout.
    fn probe_unlisted_image(&self, memory: &mut dyn TargetMemory, at: Address) -> ImageProbe
    {
        let magic = match memory.read(at, 4) {
            Ok(magic) => magic,
            Err(error) => {
                tracing::debug!("image header probe at {at}: {error}");
                return ImageProbe::Unreadable;
            }
        };
        if magic != MH_MAGIC_64.to_le_bytes() {
            return ImageProbe::Nothing;
        }
        match mapped_layout(memory, at) {
            Ok(symbols) => ImageProbe::Image(symbols),
            Err(detail) => {
                tracing::debug!("skipping a candidate image header at {at}: {detail}");
                ImageProbe::Nothing
            }
        }
    }

    /// The segments of the mapped header without `__PAGEZERO`, and its CPU type,
    /// subtype and `LC_UUID` as the slice. A header without `LC_UUID` leaves the build
    /// identity unknown, never absent (#170).
    fn map_image(&self, memory: &mut dyn TargetMemory, load_address: Address) -> MappedImage
    {
        let header = match read_mapped_header(memory, load_address) {
            Ok(header) => header,
            Err(detail) => {
                return MappedImage {
                    mapping: Err(detail),
                    slice: None,
                };
            }
        };
        let slice = SliceIdentity::from_header(&header).ok().map(|slice| slice.to_image_slice());
        let mapping = image::mapping_from_header(&header, load_address.value())
            .map_err(|error| format!("header at {load_address}: {error}"));
        MappedImage { mapping, slice }
    }

    fn open_image(&self, path: &Path, load_address: u64, slice: Option<&ImageSlice>) -> EngineResult<ImageContents>
    {
        self.open_image_with_debug_retry(path, load_address, slice)
            .map(|(contents, _)| contents)
    }

    fn open_image_with_debug_retry(
        &self,
        path: &Path,
        load_address: u64,
        slice: Option<&ImageSlice>,
    ) -> EngineResult<(ImageContents, Option<DebugInfoRetry>)>
    {
        let target = slice.and_then(SliceIdentity::from_image_slice);
        image::open(path, load_address, target.as_ref(), &self.debug_info)
    }

    /// The image and its `.dSYM` bundle's DWARF directory and members.
    fn load_inputs(&self, path: &Path) -> Vec<PathBuf>
    {
        debuginfo::load_inputs(path)
    }

    /// Device, file number and status-change time. A rewrite that keeps the size and
    /// restores the modification time still moves the status-change time (#346).
    fn file_identity_reader(&self) -> Option<FileIdentityReader>
    {
        Some(crate::file_identity::unix_file_identity)
    }
}

/// One mapped image's symbol table layout.
struct MachOSymbols
{
    layout: SymtabLayout,
}

impl MappedSymbols for MachOSymbols
{
    fn contains(&self, address: Address) -> bool
    {
        self.layout.contains(address)
    }

    /// Read the image's `nlist` entries and any function starts. FDE ranges are loaded on demand.
    fn load(&self, memory: &mut dyn TargetMemory) -> Result<Box<dyn SymbolIndex>, String>
    {
        let (at, size) = self.layout.nlist_range();
        let nlists = memory
            .read(at, size)
            .map_err(|error| format!("reading the symbol table at {at}: {error}"))?;
        let mut table = self.layout.parse_symbols(&nlists);
        if let Some((at, size)) = self.layout.function_starts_range() {
            let starts = memory
                .read(at, size)
                .map_err(|error| format!("reading the function starts at {at}: {error}"))?;
            table = table.with_function_starts(self.layout.parse_function_starts(&starts));
        }
        Ok(Box::new(MachOIndex {
            layout: self.layout.clone(),
            table,
            fde_ranges: OnceLock::new(),
            unwind_info: OnceLock::new(),
        }))
    }

    fn function_name<'a>(&self, raw: &'a str) -> &'a str
    {
        symtab::strip_symbol_prefix(raw)
    }
}

/// One image's parsed symbol table. A [`SymbolKey`] is a string table index.
struct MachOIndex
{
    layout: SymtabLayout,
    table: SymbolTable,
    /// Sorted FDE starts with the maximum exclusive end at or before each start.
    fde_ranges: OnceLock<Vec<(u64, u64)>>,
    /// The mapped `__unwind_info`, empty when absent or unreadable.
    unwind_info: OnceLock<Vec<u8>>,
}

impl MachOIndex
{
    /// The `__unwind_info` evidence at a symbol's `address` outside FDE coverage.
    ///
    /// An entry start with unwind information confirms a function; one with encoding 0 may
    /// be an interior `.alt_entry` label that older ld64 split off. Inside an entry, ld may have merged adjacent
    /// functions with the same encoding (and no LSDA) into one, so a real entry can lack
    /// an entry start. Rejecting every such symbol would hide real functions, and rejecting
    /// only local ones would keep exported `.alt_entry` labels. So the label is an entry
    /// only when the instruction before it (skipping `nop` alignment padding strictly
    /// after the previous known start) never falls through
    /// ([`compact_unwind::ends_flow`]): code that falls into a label is that function's
    /// interior. A previous instruction that cannot be read is no evidence.
    fn compact_boundary(&self, memory: &mut dyn TargetMemory, address: u64) -> Boundary
    {
        const MAX_PADDING_INSNS: usize = 16;

        let section = self.unwind_info.get_or_init(|| {
            let Some((at, size)) = self.layout.unwind_info_range() else {
                return Vec::new();
            };
            memory.read(at, size).unwrap_or_else(|error| {
                tracing::debug!("reading __unwind_info at {at}: {error}");
                Vec::new()
            })
        });
        let Some(offset) = address
            .checked_sub(self.layout.header_at())
            .and_then(|offset| u32::try_from(offset).ok())
        else {
            return Boundary::Uncovered;
        };
        match compact_unwind::boundary(section, offset) {
            Boundary::Interior => {}
            other => return other,
        }
        let Some(previous) = address.checked_sub(4) else {
            return Boundary::Uncovered;
        };
        let read_insn = |mem: &mut dyn TargetMemory, at: u64| -> Option<u32> {
            let bytes = mem.read(Address::new(at), 4).ok()?;
            <[u8; 4]>::try_from(bytes.as_slice()).ok().map(u32::from_le_bytes)
        };
        let Some(first) = read_insn(memory, previous) else {
            return Boundary::Uncovered;
        };
        if compact_unwind::ends_flow(first) {
            return Boundary::Start;
        }
        if first != compact_unwind::NOP {
            return Boundary::Interior;
        }
        let Some(floor) = self.table.previous_start(address) else {
            return Boundary::Interior;
        };
        let mut cursor = previous;
        for _ in 1..MAX_PADDING_INSNS {
            if cursor <= floor {
                break;
            }
            let Some(next) = cursor.checked_sub(4) else {
                break;
            };
            let Some(insn) = read_insn(memory, next) else {
                return Boundary::Uncovered;
            };
            if compact_unwind::ends_flow(insn) {
                return Boundary::Start;
            }
            if insn != compact_unwind::NOP {
                return Boundary::Interior;
            }
            cursor = next;
        }
        Boundary::Interior
    }
}

impl SymbolIndex for MachOIndex
{
    fn lookup(&self, address: Address) -> Option<SymbolKey>
    {
        self.table
            .lookup(&self.layout, address)
            .map(|strx| SymbolKey(u64::from(strx)))
    }

    fn lookup_entry(&self, memory: &mut dyn TargetMemory, address: Address) -> Option<SymbolKey>
    {
        let ranges = self.fde_ranges.get_or_init(|| {
            let Some((at, size)) = self.layout.eh_frame_range() else {
                return Vec::new();
            };
            match memory.read(at, size) {
                Ok(bytes) => SymbolTable::read_function_ranges(&self.layout, at, &bytes),
                Err(error) => {
                    tracing::debug!("reading function ranges at {at}: {error}");
                    Vec::new()
                }
            }
        });
        self.table
            .entry(address, ranges, |at| self.compact_boundary(memory, at))
            .map(|strx| SymbolKey(u64::from(strx)))
    }

    fn function_range(&self, address: Address) -> Option<(Address, Option<Address>)>
    {
        self.table.function_range(&self.layout, address)
    }

    fn symbols(&self) -> Box<dyn Iterator<Item = (Address, SymbolKey)> + '_>
    {
        Box::new(
            self.table
                .symbols()
                .map(|(address, strx)| (address, SymbolKey(u64::from(strx)))),
        )
    }

    /// Read the NUL-terminated string at the key's string table index, in pages so a
    /// short name near the end of mapped memory still reads.
    fn read_name(&self, memory: &mut dyn TargetMemory, key: SymbolKey) -> Result<Option<String>, String>
    {
        const CHUNK: usize = 256;
        let Some((start, available)) = u32::try_from(key.0).ok().and_then(|strx| self.layout.string_range(strx)) else {
            return Ok(None);
        };
        let limit = available.min(MAX_SYMBOL_NAME);
        let mut bytes = Vec::new();
        while bytes.len() < limit {
            let at = Address::new(start.value().wrapping_add(bytes.len() as u64));
            // Stay within one page so a read never crosses into unmapped memory needlessly.
            let to_page = usize::try_from(0x4000 - (at.value() & 0x3fff)).unwrap_or(CHUNK);
            let length = CHUNK.min(limit - bytes.len()).min(to_page);
            let chunk = memory
                .read(at, length)
                .map_err(|error| format!("reading a symbol name at {at}: {error}"))?;
            if let Some(end) = chunk.iter().position(|&byte| byte == 0) {
                bytes.extend_from_slice(&chunk[..end]);
                break;
            }
            if chunk.is_empty() {
                return Err(format!("reading a symbol name at {at}: no bytes"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8(bytes).ok().filter(|name| !name.is_empty()))
    }

    /// Read the string table in one transfer and scan every symbol name against
    /// `predicate`, falling back to [`read_name`](Self::read_name) if the table is too
    /// large or cannot be read contiguously.
    fn matching_symbols(
        &self,
        memory: &mut dyn TargetMemory,
        predicate: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Vec<Address>, String>
    {
        let Some((at, size)) = self.layout.string_table_range() else {
            return self.matching_symbols_slow(memory, predicate);
        };
        let Ok(strtab) = memory.read(at, size) else {
            return self.matching_symbols_slow(memory, predicate);
        };
        let mut matched = Vec::new();
        for (address, strx) in self.table.symbols() {
            let Some(tail) = strtab.get(strx as usize..) else {
                continue;
            };
            let limit = tail.len().min(MAX_SYMBOL_NAME);
            let slice = &tail[..limit];
            let end = slice.iter().position(|&byte| byte == 0).unwrap_or(slice.len());
            if end == 0 {
                continue;
            }
            if let Ok(name) = std::str::from_utf8(&slice[..end])
                && predicate(name)
                && !matched.contains(&address)
            {
                matched.push(address);
            }
        }
        Ok(matched)
    }
}

impl MachOIndex
{
    fn matching_symbols_slow(
        &self,
        memory: &mut dyn TargetMemory,
        predicate: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Vec<Address>, String>
    {
        let mut matched = Vec::new();
        for (address, key) in self.symbols() {
            if let Some(name) = self.read_name(memory, key)?
                && predicate(&name)
                && !matched.contains(&address)
            {
                matched.push(address);
            }
        }
        Ok(matched)
    }
}

#[cfg(test)]
mod tests;
