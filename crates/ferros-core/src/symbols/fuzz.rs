//! Fuzzing checks for DWARF symbol decoding (line tables, functions, frames) and
//! stack unwinding (`.eh_frame`, `.eh_frame_hdr`, `.debug_frame`, unwind hints).
//!
//! Built only under `cfg(test)` (for the corpus replay unit tests) and `cfg(fuzzing)`
//! (for the `cargo-fuzz` targets in `fuzz/`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::unwind::StackUnwinder;
use super::{BinaryImage, ImageDescriptor, SymbolCache};
use crate::arch;
use crate::error::{DebuggerError, Result as EngineResult};
use crate::objfile::{
    ByteOrder, DWARF_SECTIONS, DebugSections, DwarfSection, FunctionUnwind, ImageContents, ImageMapping, ImageProbe,
    ImageSegment, ImageSlice, MappedImage, MappedSymbols, ObjectFormat, SavedRegisterSlots, SectionData, TargetMemory,
    UnwindHint, UnwindHints,
};
use crate::runtime::MemoryAccess;
use crate::types::{Address, Architecture, BuildIdentity, Registers, ThreadId, VectorRegisterValue};

/// Link-time base address of synthetic fuzz images.
pub(crate) const FILE_BASE: u64 = 0x1_0000_0000;
/// Size of the single segment in synthetic fuzz images.
pub(crate) const IMAGE_SIZE: u64 = 0x10_0000;
/// Slide applied when the slide flag bit is set.
const SLIDE: u64 = 0x4000;
/// Base address of synthetic stack memory.
pub(crate) const STACK_BASE: u64 = 0x7000;
/// Maximum size of any single section unpacked from a fuzz input.
const MAX_SECTION_LEN: usize = 64 * 1024;
/// Maximum number of DWARF sections unpacked from one fuzz input.
const MAX_SECTIONS: usize = 16;

/// Deterministic byte cursor over a fuzz input slice.
pub(crate) struct ByteCursor<'a>
{
    bytes: &'a [u8],
}

impl<'a> ByteCursor<'a>
{
    /// Create a cursor over `bytes`.
    #[must_use]
    pub(crate) const fn new(bytes: &'a [u8]) -> Self
    {
        Self { bytes }
    }

    /// Remaining unread bytes.
    #[must_use]
    pub(crate) const fn rest(&self) -> &'a [u8]
    {
        self.bytes
    }

    /// Read one byte, or `0` when exhausted.
    pub(crate) fn take_u8(&mut self) -> u8
    {
        match self.bytes.split_first() {
            Some((&head, tail)) => {
                self.bytes = tail;
                head
            }
            None => 0,
        }
    }

    /// Read a little-endian `u16`, zero-padded if short.
    pub(crate) fn take_u16(&mut self) -> u16
    {
        let mut buf = [0u8; 2];
        let n = self.bytes.len().min(2);
        buf[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        u16::from_le_bytes(buf)
    }

    /// Read a little-endian `u32`, zero-padded if short.
    pub(crate) fn take_u32(&mut self) -> u32
    {
        let mut buf = [0u8; 4];
        let n = self.bytes.len().min(4);
        buf[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        u32::from_le_bytes(buf)
    }

    /// Read a little-endian `u64`, zero-padded if short.
    pub(crate) fn take_u64(&mut self) -> u64
    {
        let mut buf = [0u8; 8];
        let n = self.bytes.len().min(8);
        buf[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        u64::from_le_bytes(buf)
    }

    /// Read a `u16`-length-prefixed slice, clamped to `max_len` and remaining bytes.
    pub(crate) fn take_slice(&mut self, max_len: usize) -> &'a [u8]
    {
        let raw_len = usize::from(self.take_u16());
        let len = raw_len.min(max_len).min(self.bytes.len());
        let (head, tail) = self.bytes.split_at(len);
        self.bytes = tail;
        head
    }

    /// Read a `u16`-length-prefixed lossy UTF-8 string.
    pub(crate) fn take_string(&mut self, max_len: usize) -> String
    {
        String::from_utf8_lossy(self.take_slice(max_len)).into_owned()
    }
}

/// In-memory [`ObjectFormat`] that returns pre-built [`ImageContents`] without touching disk.
struct FuzzObjectFormat
{
    contents: Mutex<Option<ImageContents>>,
}

impl FuzzObjectFormat
{
    fn shared(contents: ImageContents) -> Arc<dyn ObjectFormat>
    {
        Arc::new(Self {
            contents: Mutex::new(Some(contents)),
        })
    }
}

impl ObjectFormat for FuzzObjectFormat
{
    fn mapped_symbols(
        &self,
        _memory: &mut dyn TargetMemory,
        _load_address: Address,
    ) -> Result<Arc<dyn MappedSymbols>, String>
    {
        Err("fuzz object format has no mapped symbol table".to_owned())
    }

    fn unlisted_image_alignment(&self) -> Option<u64>
    {
        None
    }

    fn probe_unlisted_image(&self, _memory: &mut dyn TargetMemory, _at: Address) -> ImageProbe
    {
        ImageProbe::Nothing
    }

    fn map_image(&self, _memory: &mut dyn TargetMemory, _load_address: Address) -> MappedImage
    {
        MappedImage {
            mapping: Err("fuzz object format has no mapped header".to_owned()),
            slice: None,
        }
    }

    fn open_image(&self, _path: &Path, _load_address: u64, _slice: Option<&ImageSlice>) -> EngineResult<ImageContents>
    {
        self.contents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| DebuggerError::InvalidArgument("fuzz image already taken".to_owned()))
    }
}

fn single_segment_mapping(load_address: u64) -> ImageMapping
{
    let segment = ImageSegment {
        address: FILE_BASE,
        size: IMAGE_SIZE,
        file_offset: 0,
        file_size: IMAGE_SIZE,
    };
    ImageMapping::from_segments(&[segment], load_address).expect("valid fuzz segment mapping")
}

/// Unpack a fuzz input's DWARF section table and load it into a [`SymbolCache`] via an
/// in-memory [`ObjectFormat`]. Returns the cache, loaded image, load address, and a cursor
/// positioned at the trailing query bytes.
pub(crate) fn load_dwarf_image(data: &[u8]) -> Option<(SymbolCache, Arc<BinaryImage>, u64, ByteCursor<'_>)>
{
    let mut cursor = ByteCursor::new(data);
    let flags = cursor.take_u8();
    let endian = if flags & 1 == 0 { ByteOrder::Little } else { ByteOrder::Big };
    let slide = if flags & 2 == 0 { 0 } else { SLIDE };
    let load_address = FILE_BASE + slide;

    let section_count = usize::from(cursor.take_u8()).min(MAX_SECTIONS);
    let mut dwarf: HashMap<DwarfSection, Arc<[u8]>> = HashMap::new();
    let mut debug_frame = None;
    for _ in 0..section_count {
        if cursor.rest().is_empty() {
            break;
        }
        let id = DWARF_SECTIONS[usize::from(cursor.take_u8()) % DWARF_SECTIONS.len()];
        let bytes: Arc<[u8]> = cursor.take_slice(MAX_SECTION_LEN).into();
        if id == DwarfSection::DebugFrame {
            debug_frame = Some(SectionData {
                address: FILE_BASE + 0x400,
                data: bytes.clone(),
            });
        }
        dwarf.insert(id, bytes);
    }

    let (cache, image) = load_sections(
        endian,
        load_address,
        DebugSections {
            dwarf,
            debug_frame,
            incomplete: None,
            own_code: false,
            marks_optimized: false,
            linker_names: None,
        },
    )?;
    Some((cache, image, load_address, cursor))
}

/// Load an in-memory image whose debug information is `debug` into a new [`SymbolCache`].
pub(crate) fn load_sections(
    endian: ByteOrder,
    load_address: u64,
    debug: DebugSections,
) -> Option<(SymbolCache, Arc<BinaryImage>)>
{
    let contents = ImageContents {
        architecture: Architecture::Arm64,
        endian,
        build_id: BuildIdentity::Unknown,
        mapping: single_segment_mapping(load_address),
        eh_frame: None,
        eh_frame_hdr: None,
        unwind_hints: None,
        debug: Ok(debug),
    };

    let mut cache = SymbolCache::new(FuzzObjectFormat::shared(contents));
    let image = cache
        .load_image(ImageDescriptor {
            path: "/fuzz/image".into(),
            load_address,
        })
        .ok()?;
    Some((cache, image))
}

/// Fuzz check (`just fuzz dwarf_symbols`, and the corpus replay test): decode arbitrary
/// DWARF sections through an in-memory [`ObjectFormat`] and exercise line tables,
/// function indexing, and address symbolication.
pub fn check_dwarf_symbols(data: &[u8])
{
    let Some((cache, image, load_address, mut cursor)) = load_dwarf_image(data) else {
        return;
    };

    let line = cursor.take_u32();
    let addr_offset = u64::from(cursor.take_u32()) % IMAGE_SIZE;
    let file_query = cursor.take_string(128);
    let func_query = cursor.take_string(128);

    // Line-table lookups: file:line -> addresses.
    for (file, requested_line) in [(file_query.as_str(), line), ("main.rs", line.max(1)), ("/src/main.rs", 1)] {
        if let Ok(found) = image.line_addresses(file, requested_line) {
            assert!(!found.addresses.is_empty(), "line_addresses returned empty list");
            assert!(
                found.addresses.windows(2).all(|pair| pair[0] < pair[1]),
                "line_addresses not strictly sorted"
            );
            assert!(
                found.line >= requested_line,
                "matched line {} before requested {}",
                found.line,
                requested_line
            );
        }
    }

    // Function lookups: name -> entry/after_prologue/end.
    for query in [func_query.as_str(), "main", "foo"] {
        if let Ok(functions) = image.function_addresses(query) {
            for function in functions {
                assert!(
                    function.entry <= function.after_prologue,
                    "after_prologue {} before entry {}",
                    function.after_prologue,
                    function.entry
                );
                assert!(
                    function.entry < function.end,
                    "function entry {} not before end {}",
                    function.entry,
                    function.end
                );
            }
        }
    }

    // Address-based lookups: line_at_address, statement_at_address, function queries, symbolication.
    let probe_addrs = [
        Address::new(load_address),
        Address::new(load_address + 0x1000),
        Address::new(load_address + 0x1004),
        Address::new(load_address + addr_offset),
    ];
    for addr in probe_addrs {
        if let Ok(Some(addr_line)) = image.line_at_address(addr) {
            for range in &addr_line.ranges {
                assert!(range.start < range.end, "empty or inverted line range");
            }
            assert!(
                addr_line.ranges.windows(2).all(|pair| pair[0].end < pair[1].start),
                "line ranges not strictly disjoint and sorted"
            );
        }
        let _ = image.statement_at_address(addr);
        let _ = image.function_name_at(addr);
        let _ = image.function_containing(addr);
        let _ = image.symbolicate(addr);
        let _ = cache.symbolicate(addr);
    }

    let _ = image.skipped_debug_info();
}

/// Unwind hints sorted by runtime start address, for fuzzing `UnwindHints`.
struct FuzzHints(Vec<(u64, UnwindHint)>);

impl UnwindHints for FuzzHints
{
    fn lookup(&self, address: Address) -> Option<FunctionUnwind>
    {
        let index = self
            .0
            .partition_point(|&(start, _)| start <= address.value())
            .checked_sub(1)?;
        let (start, hint) = self.0[index];
        Some(FunctionUnwind {
            start: Address::new(start),
            hint,
        })
    }
}

/// Bounded in-memory target memory for unwinding: one stack slice and one code slice.
struct FuzzMemory<'a>
{
    stack_base: u64,
    stack: &'a [u8],
    code_base: u64,
    code: &'a [u8],
}

impl FuzzMemory<'_>
{
    fn slice_at(&self, address: Address, len: usize) -> Option<&[u8]>
    {
        let addr = address.value();
        for (base, bytes) in [(self.stack_base, self.stack), (self.code_base, self.code)] {
            if let Some(offset) = addr.checked_sub(base)
                && let Ok(offset) = usize::try_from(offset)
                && let Some(end) = offset.checked_add(len)
                && let Some(slice) = bytes.get(offset..end)
            {
                return Some(slice);
            }
        }
        None
    }
}

impl MemoryAccess for FuzzMemory<'_>
{
    fn read_u64(&self, address: Address) -> EngineResult<u64>
    {
        let bytes = self
            .slice_at(address, 8)
            .ok_or_else(|| DebuggerError::InvalidArgument(format!("unmapped u64 at {address}")))?;
        Ok(u64::from_le_bytes(bytes.try_into().expect("8 bytes")))
    }

    fn read_u32(&self, address: Address) -> EngineResult<u32>
    {
        let bytes = self
            .slice_at(address, 4)
            .ok_or_else(|| DebuggerError::InvalidArgument(format!("unmapped u32 at {address}")))?;
        Ok(u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
    }
}

/// Fuzz check (`just fuzz unwind_eh_frame`, and the corpus replay test): unwind a thread
/// over arbitrary `.eh_frame`, `.eh_frame_hdr`, `.debug_frame`, unwind hints, registers,
/// and stack/code memory.
pub fn check_unwind_eh_frame(data: &[u8])
{
    let mut cursor = ByteCursor::new(data);
    let flags = cursor.take_u8();
    let endian = if flags & 1 == 0 { ByteOrder::Little } else { ByteOrder::Big };
    let slide = if flags & 2 == 0 { 0 } else { SLIDE };
    let has_hdr = flags & 4 != 0;
    let has_debug_frame = flags & 8 != 0;
    let has_hints = flags & 16 != 0;
    let load_address = FILE_BASE + slide;

    let eh_frame_bytes: Arc<[u8]> = cursor.take_slice(16 * 1024).into();
    let eh_frame_hdr = has_hdr.then(|| SectionData {
        address: FILE_BASE + 0x300,
        data: cursor.take_slice(4 * 1024).into(),
    });
    let debug_frame = has_debug_frame.then(|| SectionData {
        address: FILE_BASE + 0x600,
        data: cursor.take_slice(8 * 1024).into(),
    });

    let unwind_hints = if has_hints {
        let count = usize::from(cursor.take_u8()).min(4);
        let mut hints = Vec::with_capacity(count);
        for _ in 0..count {
            let kind = cursor.take_u8() % 3;
            let start = load_address + u64::from(cursor.take_u16());
            let arg0 = cursor.take_u32();
            let arg1 = cursor.take_u32();
            let saved = SavedRegisterSlots {
                mask: arg1,
                vector_mask: arg1.rotate_left(16),
                first_offset: (arg0 as i32).clamp(-512, 512),
            };
            let hint = match kind {
                0 => UnwindHint::Cfi {
                    eh_frame_offset: usize::try_from(arg0).unwrap_or(0) % eh_frame_bytes.len().max(1),
                },
                1 => UnwindHint::Leaf {
                    stack_size: u64::from(arg0 & 0xfff0),
                    saved,
                },
                _ => UnwindHint::FrameRecord { saved },
            };
            hints.push((start, hint));
        }
        hints.sort_unstable_by_key(|&(start, _)| start);
        (!hints.is_empty()).then(|| Box::new(FuzzHints(hints)) as Box<dyn UnwindHints>)
    } else {
        None
    };

    let pc_offset = u64::from(cursor.take_u16() & !3);
    let pc = load_address + 0x1000 + pc_offset;
    let sp = STACK_BASE + u64::from(cursor.take_u16() & 0x3f8);
    let fp = STACK_BASE + u64::from(cursor.take_u16() & 0x3f8);
    let lr = cursor.take_u64();
    let x19 = cursor.take_u64();
    let x20 = cursor.take_u64();
    let stack = cursor.take_slice(1024);
    let code = cursor.take_slice(256);

    let debug = Ok(DebugSections {
        dwarf: HashMap::new(),
        debug_frame,
        incomplete: None,
        own_code: false,
        marks_optimized: false,
        linker_names: None,
    });

    let contents = ImageContents {
        architecture: Architecture::Arm64,
        endian,
        build_id: BuildIdentity::Unknown,
        mapping: single_segment_mapping(load_address),
        eh_frame: (!eh_frame_bytes.is_empty()).then_some(SectionData {
            address: FILE_BASE + 0x400,
            data: eh_frame_bytes,
        }),
        eh_frame_hdr,
        unwind_hints,
        debug,
    };

    let mut cache = SymbolCache::new(FuzzObjectFormat::shared(contents));
    let desc = ImageDescriptor {
        path: "/fuzz/unwind".into(),
        load_address,
    };
    if cache.load_image(desc).is_err() {
        return;
    }

    let arch = arch::for_architecture(Architecture::Arm64).expect("arm64");
    let mut registers = Registers::new();
    registers.general.resize(31, 0);
    registers.pc = Address::new(pc);
    registers.sp = Address::new(sp);
    arch.set_fp(&mut registers, Address::new(fp));
    let _ = arch.set_link_register(&mut registers, Address::new(lr));
    registers.general[19] = x19;
    registers.vector = vec![VectorRegisterValue::from_u128(u128::from(x19) << 32); 32];
    registers.general[20] = x20;

    let memory = FuzzMemory {
        stack_base: STACK_BASE,
        stack,
        code_base: pc.saturating_sub(64) & !3,
        code,
    };

    const MAX_FRAMES: usize = 32;
    let Ok(trace) = StackUnwinder::new(arch, &cache, &memory).unwind_stack(ThreadId::from(1), &registers, MAX_FRAMES) else {
        return;
    };
    assert!(
        !trace.frames().is_empty() && trace.frames().len() <= MAX_FRAMES,
        "unexpected frame count: {}",
        trace.frames().len()
    );
}

#[cfg(test)]
mod tests
{
    use std::path::Path;

    use super::{check_dwarf_symbols, check_unwind_eh_frame};

    fn replay_corpus(target: &str, check: fn(&[u8]))
    {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus").join(target);
        let mut inputs = 0;
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())) {
            let path = entry.unwrap().path();
            if path.is_file() {
                check(&std::fs::read(&path).unwrap());
                inputs += 1;
            }
        }
        assert!(inputs > 0, "{} is empty", dir.display());
    }

    /// Every input in `fuzz/corpus/dwarf_symbols` passes the fuzz check on stable.
    #[test]
    fn replays_dwarf_symbols_corpus()
    {
        replay_corpus("dwarf_symbols", check_dwarf_symbols);
    }

    /// Every input in `fuzz/corpus/unwind_eh_frame` passes the fuzz check on stable.
    #[test]
    fn replays_unwind_eh_frame_corpus()
    {
        replay_corpus("unwind_eh_frame", check_unwind_eh_frame);
    }
}
