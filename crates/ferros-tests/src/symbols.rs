//! Fixture function lookup from Mach-O symbols and source-marker lookup from DWARF.
//!
//! The engine has no `function` breakpoints yet, and resolving a source marker needs the
//! fixture's DWARF. A function's entry address only needs the executable's symbol table,
//! which every fixture build has.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};

use ferros_core::symbols::ImageDescriptor;
use ferros_core::{Address, Session, SymbolCache};
use ferros_macos::MachOFormat;
use ferros_macos::macho::file_mapping;
use object::{Object, ObjectSymbol, SymbolKind};

use crate::Fixture;

/// Runtime address of the first instruction of the fixture function `name`.
///
/// `name` is the function's path inside the fixture crate, without the crate: `"tick"`
/// for `fn tick` of `loop_counter`, `"worker_body"` for `threads`. The fixture's crate is
/// named after its binary (`ferros-fixture-loop_counter` is the crate
/// `ferros_fixture_loop_counter`), so the symbol looked up is the defined text symbol
/// whose demangled name (without hash) is `ferros_fixture_loop_counter::tick`. Both the
/// legacy and the v0 mangling are understood.
///
/// The address comes from the Mach-O symbol table of [`Fixture::path`] (no DWARF) plus
/// the session's per-image mapping. The executable symbol table supplies the file
/// virtual address, and the loader supplies the runtime header address.
///
/// `session` is any stopped session on that fixture: a harness `Debuggee` (through
/// deref, `function_address(&mut d, ..)`) or a `Session` attached to a spawned fixture.
/// The file address is cached per fixture and function, so later launches only pay for the
/// `images` call. Mark the function `#[inline(never)]` in the fixture, or it may have no
/// symbol of its own.
///
/// # Panics
///
/// Panics if the session is not stopped (`images` fails) or reports no image, if the
/// executable cannot be read or parsed or mapped, or if no text symbol, or
/// more than one at different addresses, has that name.
pub fn function_address(session: &mut Session, fixture: &Fixture, name: &str) -> Address
{
    static ADDRESSES: OnceLock<Mutex<HashMap<(PathBuf, String), u64>>> = OnceLock::new();

    let key = (fixture.path().to_path_buf(), name.to_owned());
    let addresses = ADDRESSES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut addresses = addresses.lock().unwrap_or_else(PoisonError::into_inner);
    let file_address = *addresses.entry(key).or_insert_with(|| symbol_address(fixture, name));
    drop(addresses);
    runtime_address(session, fixture, name, file_address)
}

/// Runtime address of the text symbol whose raw (unmangled) name is `symbol`, such as
/// `"_frameless_spill"` for a function written in assembly or C, which
/// [`function_address`] cannot name.
///
/// # Panics
///
/// As [`function_address`].
pub fn raw_symbol_address(session: &mut Session, fixture: &Fixture, symbol: &str) -> Address
{
    let path = fixture.path();
    let data = std::fs::read(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    let file = object::File::parse(&*data).unwrap_or_else(|err| panic!("parse {}: {err}", path.display()));
    let mut addresses: Vec<u64> = file
        .symbols()
        .filter(|candidate| candidate.kind() == SymbolKind::Text && candidate.is_definition())
        .filter(|candidate| candidate.name() == Ok(symbol))
        .map(|candidate| candidate.address())
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    let [file_address] = addresses.as_slice() else {
        panic!(
            "expected one text symbol named {symbol} in {}, found {addresses:#x?}",
            path.display()
        );
    };
    runtime_address(session, fixture, symbol, *file_address)
}

/// `file_address` in the fixture's main executable, translated to its runtime address.
fn runtime_address(session: &mut Session, fixture: &Fixture, name: &str, file_address: u64) -> Address
{
    let images = session.images().expect("images");
    let main = images
        .iter()
        .find(|image| image.path == fixture.path())
        .expect("the main executable image");
    session
        .runtime_address(main, file_address)
        .expect("image mapping")
        .unwrap_or_else(|| {
            // Keep the failure: these reads explain it rather than supplying a fallback.
            let current_main = session
                .images()
                .map(|images| images.into_iter().find(|image| image.path == main.path));
            let mapping = file_mapping(&main.path, main.load_address.value());
            let direct_address = mapping.as_ref().map(|mapping| mapping.runtime_address(file_address));
            let mut detail = format!("mapped symbol {name}: file_address={file_address:#x}");
            write!(detail, ", image={main:?}, current_main={current_main:?}").expect("format image diagnostic");
            write!(detail, ", on_disk_mapping={mapping:?}, direct_address={direct_address:?}")
                .expect("format mapping diagnostic");
            panic!("{detail}");
        })
}

/// File virtual address of fixture function `name` from its symbol table.
fn symbol_address(fixture: &Fixture, name: &str) -> u64
{
    let path = fixture.path();
    let data = std::fs::read(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    let file = object::File::parse(&*data).unwrap_or_else(|err| panic!("parse {}: {err}", path.display()));

    let binary = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_else(|| panic!("fixture path {} has no file name", path.display()));
    let wanted = format!("{}::{name}", binary.replace('-', "_"));

    let mut addresses: Vec<u64> = file
        .symbols()
        .filter(|symbol| symbol.kind() == SymbolKind::Text && symbol.is_definition())
        .filter(|symbol| {
            symbol
                .name()
                .ok()
                .and_then(|raw| rustc_demangle::try_demangle(raw).ok())
                .is_some_and(|demangled| format!("{demangled:#}") == wanted)
        })
        .map(|symbol| symbol.address())
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    let [address] = addresses.as_slice() else {
        // Zero or several different addresses (`function_address` documents the panic).
        panic!(
            "expected one text symbol named {wanted} in {}, found {addresses:#x?}",
            path.display()
        );
    };
    *address
}

/// Address of the first instruction of the line marked `marker` in `fixture`'s source.
///
/// The session has no `file:line` breakpoints, so this symbolicates (with the fixture's
/// dSYM) every instruction of the main executable's executable regions (a breakpoint
/// write splits its text mapping into several) and picks the lowest address attributed to that
/// line (by any frame, so a call site of an inlined function counts). The offset from
/// the image's load address is cached, because later launches only differ by the slide.
///
/// # Panics
/// Panics if the marker, image, executable region or matching DWARF instruction is
/// missing, or if the session cannot read image or memory-region information.
pub fn marker_address(d: &mut Session, fixture: &Fixture, marker: &str) -> Address
{
    static OFFSETS: OnceLock<Mutex<HashMap<(String, String), u64>>> = OnceLock::new();

    let images = d.images().expect("images");
    let main = images
        .iter()
        .find(|image| image.path == fixture.path())
        .expect("the main executable image");
    let load_address = main.load_address.value();
    let key = (fixture.name().to_owned(), marker.to_owned());
    let offsets = OFFSETS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(offset) = offsets.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Address::from(load_address + offset);
    }

    let address = scan_marker_address(d, fixture, marker);
    offsets
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, address.value() - load_address);
    address
}

/// [`marker_address`] without its offset cache: always scans the image's executable
/// regions, so a test can look a marker up cold after a breakpoint write.
///
/// # Panics
/// As [`marker_address`].
pub fn scan_marker_address(d: &mut Session, fixture: &Fixture, marker: &str) -> Address
{
    let images = d.images().expect("images");
    let main = images
        .iter()
        .find(|image| image.path == fixture.path())
        .expect("the main executable image");
    let load_address = main.load_address.value();
    let line = fixture.marker_line(marker);
    let source_name = format!("{}.rs", fixture.name());
    // A breakpoint write splits the text mapping into several regions, so scan every
    // executable region inside the image's segments, not only the one at its header.
    let mapping = file_mapping(fixture.path(), load_address)
        .unwrap_or_else(|err| panic!("segment layout of {}: {err}", fixture.path().display()));
    let mut text: Vec<_> = d
        .memory_regions()
        .expect("memory_regions")
        .into_iter()
        .filter(|region| region.is_executable() && mapping.contains(region.start))
        .collect();
    assert!(
        !text.is_empty(),
        "no executable region holds the image at {}",
        main.load_address
    );
    text.sort_by_key(|region| region.start);
    // The executable supplies the runtime layout; its matching dSYM is discovered.
    let mut symbols = SymbolCache::new(MachOFormat::shared());
    symbols
        .load_image(ImageDescriptor {
            path: fixture.path().to_path_buf(),
            load_address,
        })
        .unwrap_or_else(|err| panic!("load the fixture's symbols: {err}"));

    let found = text
        .iter()
        .flat_map(|region| (region.start.value()..region.end.value()).step_by(4))
        .find(|&address| {
            symbols.symbolicate(Address::from(address)).is_some_and(|symbolication| {
                symbolication.frames.iter().any(|frame| {
                    frame
                        .location
                        .as_ref()
                        .is_some_and(|location| location.line == Some(line) && location.file.ends_with(&source_name))
                })
            })
        });
    let address = found.unwrap_or_else(|| panic!("no instruction for {source_name}:{line} (marker {marker})"));
    Address::from(address)
}
