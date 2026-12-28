//! # Symbol Resolution and DWARF Introspection
//!
//! This module provides symbol resolution, DWARF parsing, and type introspection
//! for debugging Rust programs. It uses the `gimli` crate to parse DWARF debugging
//! information, including address-to-line mapping.
//!
//! ## Module Structure
//!
//! - **`cache`**: Symbol cache for binary images and address symbolication
//! - **`demangle`**: Symbol demangling utilities (Rust, C++)
//! - **`frames`**: Frame ownership and inline symbolication
//! - **`full_names`**: The path of a function that debug info names without one, from the
//!   linker's symbols
//! - **`functions`**: Function index: function name to entry and post-prologue addresses
//! - **`image`**: Binary images: DWARF sections, segment mapping and unwind information
//!   read by the session's [`ObjectFormat`](crate::objfile::ObjectFormat)
//! - **`lines`**: Line-table index: `file:line` to addresses, address to line and ranges
//! - **`listing`**: Source files and functions with line information, for listing
//! - **`source_map`**: The local files that recorded source paths stand for
//! - **`unwind`**: Stack unwinding: call frame information, unwind hints, frame-pointer chain
//!
//! ## DWARF Sections
//!
//! The module reads these DWARF sections, which the object format finds in an image or
//! its companion files:
//!
//! - **`.debug_info`**: Debugging information entries (DIEs)
//! - **`.debug_line`**: Line number information
//! - **`.debug_abbrev`**: Abbreviation tables
//! - **`.debug_str`**: String tables
//! - **`.debug_frame`**: Call frame information (CFI)
//!
//! ## References
//!
//! - [DWARF Debugging Information Format](https://dwarfstd.org/)
//! - [gimli crate documentation](https://docs.rs/gimli/0.32.3/gimli/)

use gimli::{Dwarf, EndianArcSlice, RunTimeEndian};

pub(crate) mod cache;
pub(crate) mod demangle;
pub(crate) mod frames;
mod full_names;
pub(crate) mod functions;
#[cfg(any(test, fuzzing))]
pub mod fuzz;
pub(crate) mod image;
pub(crate) mod lines;
pub(crate) mod listing;
pub(crate) mod source_map;
pub(crate) mod unwind;

// Shared type aliases
pub(crate) type OwnedReader = EndianArcSlice<RunTimeEndian>;
pub(crate) type OwnedDwarf = Dwarf<OwnedReader>;

// The public surface of this module. The submodules are crate-internal; image layout types
// live in `objfile` (`ImageMapping`, `ImageSegment`), the memory reader in
// `runtime` (`MemoryAccess`), and the unwinder through `test_util`.
pub use cache::{SymbolCache, SymbolFrame, Symbolication};
pub use functions::FunctionAddress;
pub use image::{BinaryImage, ImageDescriptor, ImageId};
pub use lines::{AddressLine, LineAddresses, SkippedDebugInfo};
pub use listing::{FunctionSymbol, SourceFile};
pub use source_map::{MissingSource, SourceMap, SourceMapFinder, SourcePrefix};

// Defined in `error` so that `error` names no higher module (#545); its public path is here.
pub use crate::error::source_lookup::SourceLookupError;
