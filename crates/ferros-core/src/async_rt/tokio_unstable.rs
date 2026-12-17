//! What a `tokio_unstable` build of Tokio adds to each task: where it was spawned.
//!
//! Built with `--cfg tokio_unstable`, Tokio keeps the caller's `Location` of
//! `tokio::spawn` (and the other spawn functions) in the task's `Core`, and its task vtable
//! gains `spawn_location_offset`, the bytes from the task header to that `&'static
//! Location`. A stable build has neither, so [`SpawnLayout::read`] finds no layout and
//! every task's spawn location stays `None`.
//!
//! Only DWARF names and offsets are used: the vtable member, and `Location`'s `line`,
//! `col` and file pointer (`filename` from Rust 1.92, `file` before).
//!
//! Tokio 1.x keeps no task name in task memory: `task::Builder::name` goes only to the
//! task's `tracing` span, whose fields only a subscriber records. So Tokio tasks have no
//! name here.

use gimli::RunTimeEndian;

use super::tokio::{member, word};
use crate::types::SourceLocation;
use crate::values::types::{TypeKind, TypeTable};

const VTABLE: &str = "tokio::runtime::task::raw::Vtable";
const LOCATION: &str = "core::panic::location::Location";

/// The longest file name read from a `Location`: a bound on a corrupt one.
const MAX_FILE: u64 = 4096;

/// Where a `tokio_unstable` task keeps its spawn location, from the image's DWARF.
#[derive(Debug, Clone, Copy)]
pub(super) struct SpawnLayout
{
    /// `Vtable::spawn_location_offset`.
    offset: u64,
    /// `Location`'s size, and its fields' offsets.
    size: u64,
    file_data: u64,
    file_length: u64,
    line: u64,
    col: u64,
}

impl SpawnLayout
{
    /// The layout, or `None` for a Tokio built without `tokio_unstable`.
    pub(super) fn read(types: &TypeTable) -> Option<Self>
    {
        let vtable = types.type_named(VTABLE)?;
        let (offset, _) = member(types, vtable, "spawn_location_offset")?;
        let location = types.type_named(LOCATION)?;
        let size = types.get(location)?.size?;
        let (file, file_ty) = member(types, location, "filename").or_else(|| member(types, location, "file"))?;
        // `NonNull<str>` or `&str`: a fat pointer `{ data_ptr, length }`.
        let (data, data_ty) = member(types, file_ty, "data_ptr")?;
        if !matches!(types.get(types.strip_aliases(data_ty))?.kind, TypeKind::Pointer(_)) {
            return None;
        }
        let (length, _) = member(types, file_ty, "length")?;
        Some(Self {
            offset,
            size,
            file_data: file.checked_add(data)?,
            file_length: file.checked_add(length)?,
            line: member(types, location, "line")?.0,
            col: member(types, location, "col")?.0,
        })
    }

    /// Where the task whose header is at `header` and vtable at `vtable` was spawned;
    /// `read(address, len)` reads target memory.
    pub(super) fn spawn_location(
        &self,
        header: u64,
        vtable: u64,
        pointer: usize,
        endian: RunTimeEndian,
        read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>,
    ) -> Option<SourceLocation>
    {
        let mut read_word = |address: u64, size: usize| word(&read(address, size)?, 0, size, endian);
        let offset = read_word(vtable.checked_add(self.offset)?, pointer)?;
        let location = read_word(header.checked_add(offset)?, pointer)?;
        if location == 0 {
            return None;
        }
        let bytes = read(location, usize::try_from(self.size).ok()?)?;
        let field = |offset: u64, size: usize| word(&bytes, usize::try_from(offset).ok()?, size, endian);
        let data = field(self.file_data, pointer)?;
        let length = field(self.file_length, pointer)?;
        let line = u32::try_from(field(self.line, 4)?).ok()?;
        let col = u32::try_from(field(self.col, 4)?).ok()?;
        if data == 0 || length == 0 || length > MAX_FILE {
            return None;
        }
        let file = read(data, usize::try_from(length).ok()?)?;
        Some(SourceLocation {
            file: String::from_utf8(file).ok()?,
            line: (line != 0).then_some(line),
            column: (col != 0).then_some(col),
        })
    }
}
