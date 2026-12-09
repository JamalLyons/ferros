//! Fuzzing checks for Mach-O parsing: headers and load commands, the mapped symbol
//! table (`LC_SYMTAB`, `LC_FUNCTION_STARTS`, `__eh_frame` ranges), and `__unwind_info`.
//!
//! Built only under `cfg(test)` (for the corpus replay unit tests) and `cfg(fuzzing)`
//! (for the `cargo-fuzz` targets in `fuzz/`). Each check panics only when the code under
//! test does or an invariant below fails; malformed input must give an error or `None`.

use std::path::Path;

use ferros_core::objfile::{ObjectFormat, SymbolKey, TargetMemory, UnwindHints};
use ferros_core::types::Address;

use super::compact_unwind::{self, Arm64Mode, Boundary, CompactUnwind};
use super::image::{self, SliceIdentity};
use super::symtab::SymtabLayout;
use super::{MachOFormat, debuginfo, header_size};

/// Load addresses an input's image is placed at, picked by its first byte: no slide, a
/// positive and a negative slide, and near the top of the address space.
const LOAD_ADDRESSES: [u64; 4] = [0x1_0000_0000, 0x1_2345_4000, 0x4000, 0xffff_ffff_ffff_c000];

/// Most symbols whose names are read per input, so one input stays fast.
const MAX_NAMES: usize = 64;

/// Memory of a target with `bytes` mapped at `base` and nothing else.
struct FlatMemory<'a>
{
    base: u64,
    bytes: &'a [u8],
}

impl TargetMemory for FlatMemory<'_>
{
    fn read(&mut self, at: Address, len: usize) -> Result<Vec<u8>, String>
    {
        let start = at
            .value()
            .checked_sub(self.base)
            .and_then(|offset| usize::try_from(offset).ok())
            .ok_or_else(|| format!("{at} is not mapped"))?;
        start
            .checked_add(len)
            .and_then(|end| self.bytes.get(start..end))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| format!("{len} bytes at {at} are not mapped"))
    }
}

/// The first byte picks the load address; the rest is the input proper.
fn split_load_address(data: &[u8]) -> (u64, &[u8])
{
    match data.split_first() {
        Some((&pick, rest)) => (LOAD_ADDRESSES[usize::from(pick) % LOAD_ADDRESSES.len()], rest),
        None => (LOAD_ADDRESSES[0], data),
    }
}

/// Fuzz check (`just fuzz macho_header`, and the corpus replay test): parse arbitrary
/// bytes as a mapped Mach-O header and load commands, and as an image file (single or
/// universal), the way [`MachOFormat`] does.
pub fn check_macho_header(data: &[u8])
{
    let (load_address, bytes) = split_load_address(data);

    if let Ok(size) = header_size(bytes) {
        assert!(size >= super::MACH_HEADER_SIZE, "header size {size} below the header itself");
    }
    let _ = SymtabLayout::from_header(bytes, load_address);
    let _ = image::mapping_from_header(bytes, load_address);
    let _ = image::main_entry_offset(bytes);
    if let Ok(identity) = SliceIdentity::from_header(bytes) {
        let slice = identity.to_image_slice();
        let back = SliceIdentity::from_image_slice(&slice).expect("a slice this format made reads back");
        assert_eq!(back.cpu_type, identity.cpu_type);
        assert_eq!(back.uuid, identity.uuid);
    }

    // The header as mapped in a target.
    let format = MachOFormat::new();
    let mut memory = FlatMemory {
        base: load_address,
        bytes,
    };
    let at = Address::new(load_address);
    let _ = format.map_image(&mut memory, at);
    let _ = format.probe_unlisted_image(&mut memory, at);

    // The same bytes as an image file: no slice known, then the header's own slice.
    let path = Path::new("/fuzz/image");
    if let Some(Ok(slices)) = debuginfo::universal_slices(bytes) {
        for slice in slices {
            if let Ok(data) = slice.data {
                let _ = SliceIdentity::from_header(data);
            }
        }
    }
    let targets = [None, SliceIdentity::from_header(bytes).ok()];
    for target in &targets {
        let opened = image::parse_image(path, bytes, load_address, target.as_ref(), |file| {
            let _ = debuginfo::has_debug_map(file);
            let _ = debuginfo::has_dwarf(file);
            (image::debug_sections(file), None)
        });
        if let Ok((contents, _)) = opened
            && let Some(hints) = contents.unwind_hints
        {
            for offset in [0, 0x1000, 0x4000, 0x10_0000] {
                let _ = hints.lookup(Address::new(load_address.wrapping_add(offset)));
            }
        }
    }
}

/// Fuzz check (`just fuzz macho_symtab`, and the corpus replay test): treat the input as
/// one image mapped in a target, header first, and name addresses from its symbol table,
/// function starts, `__eh_frame` FDEs and `__unwind_info`, as a stack trace and a
/// function-pointer lookup do.
pub fn check_macho_symtab(data: &[u8])
{
    let (load_address, bytes) = split_load_address(data);
    let mut memory = FlatMemory {
        base: load_address,
        bytes,
    };
    let format = MachOFormat::new();
    let Ok(mapped) = format.mapped_symbols(&mut memory, Address::new(load_address)) else {
        return;
    };
    let Ok(index) = mapped.load(&mut memory) else {
        return;
    };

    // Addresses to name: every symbol and its neighbours, the header, and the input's
    // last words read as offsets from it.
    let symbols: Vec<(Address, SymbolKey)> = index.symbols().collect();
    let mut addresses = vec![load_address];
    for &(address, _) in &symbols {
        let value = address.value();
        addresses.extend([value, value.wrapping_sub(4), value.wrapping_add(1), value.wrapping_add(4)]);
    }
    for word in bytes.rchunks_exact(4).take(16) {
        let offset = u32::from_le_bytes(word.try_into().expect("four bytes"));
        addresses.push(load_address.wrapping_add(u64::from(offset)));
    }
    let symbol_addresses: Vec<u64> = symbols.iter().map(|&(address, _)| address.value()).collect();
    for &value in &addresses {
        let address = Address::new(value);
        if index.lookup(address).is_some() {
            assert!(mapped.contains(address), "{address} named outside the image's code");
        }
        if index.lookup_entry(&mut memory, address).is_some() {
            assert!(symbol_addresses.contains(&value), "{address} is an entry without a symbol");
        }
    }

    for &(_, key) in symbols.iter().take(MAX_NAMES) {
        if let Ok(Some(name)) = index.read_name(&mut memory, key) {
            let _ = mapped.function_name(&name);
        }
    }
    let _ = index.matching_symbols(&mut memory, &mut |name| name.starts_with('_'));
}

/// Fuzz check (`just fuzz macho_compact_unwind`, and the corpus replay test): look up
/// offsets in an arbitrary `__unwind_info` section and decode its encodings.
pub fn check_macho_compact_unwind(data: &[u8])
{
    // Offsets to look up: fixed ones, the section's own first-level function offsets
    // (where its index says entries are), and those plus one.
    let mut offsets = vec![0, 1, 0x1000, 0x4000, u32::MAX - 1, u32::MAX];
    let index_offset = data
        .get(20..24)
        .map_or(0, |word| u32::from_le_bytes(word.try_into().expect("four bytes")));
    let index_count = data
        .get(24..28)
        .map_or(0, |word| u32::from_le_bytes(word.try_into().expect("four bytes")));
    for i in 0..index_count.min(64) {
        let at = u64::from(index_offset) + u64::from(i) * 12;
        let Some(word) = usize::try_from(at).ok().and_then(|at| data.get(at..at.checked_add(4)?)) else {
            break;
        };
        let function = u32::from_le_bytes(word.try_into().expect("four bytes"));
        offsets.extend([function, function.wrapping_add(1), function.wrapping_add(0x40)]);
    }

    for &offset in &offsets {
        if let Some(entry) = compact_unwind::lookup(data, offset) {
            assert!(
                entry.function_offset <= offset,
                "entry at {:#x} covers {offset:#x} before it",
                entry.function_offset
            );
            let _ = Arm64Mode::decode(entry.encoding);
        }
        match compact_unwind::boundary(data, offset) {
            Boundary::Start => assert!(compact_unwind::lookup(data, offset).is_some()),
            Boundary::Interior | Boundary::Uncovered => {}
        }
    }

    for header in [0, 0x1_0000_0000, u64::MAX - u64::from(u32::MAX)] {
        let hints = CompactUnwind::new(data.into(), header);
        for &offset in &offsets {
            let address = header.wrapping_add(u64::from(offset));
            if let Some(found) = hints.lookup(Address::new(address)) {
                assert!(found.start.value() <= address, "a function starts after its pc");
            }
        }
    }

    for &word in data.as_chunks::<4>().0 {
        let insn = u32::from_le_bytes(word);
        let _ = Arm64Mode::decode(insn);
        let _ = compact_unwind::ends_flow(insn);
    }
}

#[cfg(test)]
mod tests
{
    use std::path::Path;

    use super::*;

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

    fn seed(target: &str, name: &str) -> Vec<u8>
    {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fuzz/corpus")
            .join(target)
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    /// The well-formed seeds reach the code under test: the image's symbols are named,
    /// its file parse finds `__unwind_info` and `__eh_frame`, and the section's entries
    /// are found, so the fuzzer starts past the parsers' first rejection.
    #[test]
    fn valid_seeds_parse()
    {
        let data = seed("macho_symtab", "valid-image");
        let (load_address, bytes) = split_load_address(&data);
        let mut memory = FlatMemory {
            base: load_address,
            bytes,
        };
        let mapped = MachOFormat::new()
            .mapped_symbols(&mut memory, Address::new(load_address))
            .expect("mapped symbols");
        let index = mapped.load(&mut memory).expect("symbol index");
        let names: Vec<String> = index
            .symbols()
            .filter_map(|(_, key)| index.read_name(&mut memory, key).ok().flatten())
            .collect();
        assert_eq!(names, ["_foo", "_bar", "_baz"]);
        let mut entry = |offset: u64| index.lookup_entry(&mut memory, Address::new(load_address + offset)).is_some();
        assert!(entry(0x200), "an __unwind_info entry start");
        assert!(entry(0x260), "an __eh_frame FDE start");

        let (contents, _) = image::parse_image(Path::new("/seed"), bytes, load_address, None, |file| {
            (image::debug_sections(file), None)
        })
        .expect("image file");
        assert!(contents.unwind_hints.is_some() && contents.eh_frame.is_some());

        let universal = seed("macho_header", "universal");
        let (_, bytes) = split_load_address(&universal);
        let slices = debuginfo::universal_slices(bytes).expect("universal").expect("fat header");
        assert!(slices.iter().all(|slice| slice.data.is_ok()));

        let section = seed("macho_compact_unwind", "valid-two-pages");
        assert!(compact_unwind::lookup(&section, 0x220).is_some());
        assert!(compact_unwind::lookup(&section, 0x250).is_some());
    }

    /// Every input in `fuzz/corpus/macho_header` passes the fuzz check on stable.
    #[test]
    fn replays_macho_header_corpus()
    {
        replay_corpus("macho_header", check_macho_header);
    }

    /// Every input in `fuzz/corpus/macho_symtab` passes the fuzz check on stable.
    #[test]
    fn replays_macho_symtab_corpus()
    {
        replay_corpus("macho_symtab", check_macho_symtab);
    }

    /// Every input in `fuzz/corpus/macho_compact_unwind` passes the fuzz check on stable.
    #[test]
    fn replays_macho_compact_unwind_corpus()
    {
        replay_corpus("macho_compact_unwind", check_macho_compact_unwind);
    }
}
