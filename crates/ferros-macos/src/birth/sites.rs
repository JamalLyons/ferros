//! Where the birth traps go: the pthread entries in the loaded `libsystem_pthread`
//! slice, or the executable entry before dyld has published that library.
//!
//! Addresses come from the loaded image's own slice, matched by UUID, CPU type and CPU
//! subtype read from the image header in the target. Header, load-command and universal
//! file parsing is [`crate::macho`]'s.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Constants ----`: the pthread image name and its `ENTRY_SYMBOLS`.
//! - `---- Site resolution ----`: `resolve_main_entry` (the mapped `LC_MAIN`), `main_executable`,
//!   `resolve_sites`, `sites_from_slice`.
//! - `---- Image identity ----`: `mapped_header`, then `defined_symbol`,
//!   `file_instruction`, `read_word`, `read_target`.

use std::fs;

use ferros_core::backend::{ImageRole, LoadedImage};
use ferros_core::types::{Address, ProcessId};
use libc::mach_port_t;
use object::macho::{CPU_TYPE_ARM64, MachHeader64};
use object::read::macho::MachHeader as _;
use object::{Endianness, File, Object, ObjectSection, ObjectSymbol};

use super::{BRK, BirthInstallError, BirthSite};
use crate::macho::image::{image_slice, main_entry_offset};
use crate::macho::{MACH_HEADER_SIZE, SliceIdentity, header_size};
use crate::memory::read_memory;

// ---- Constants ----
const PTHREAD_FILE: &str = "libsystem_pthread.dylib";
pub(super) const ENTRY_SYMBOLS: [&str; 2] = ["_thread_start", "_start_wqthread"];

// ---- Site resolution ----
pub(super) fn resolve_main_entry(task: mach_port_t, pid: ProcessId) -> Result<Option<BirthSite>, BirthInstallError>
{
    let images = crate::images::loaded_images(task, pid).map_err(|err| {
        BirthInstallError::Os(format!(
            "dyld image list is unreadable ({err}); new threads cannot be suspended"
        ))
    })?;
    let load = main_executable(&images).load_address.value();
    let Some(header) = mapped_header(task, load).map_err(BirthInstallError::Os)? else {
        return Ok(None);
    };
    let entryoff = main_entry_offset(&header)
        .map_err(|err| BirthInstallError::Os(format!("executable load commands: {err}")))?
        .ok_or_else(|| BirthInstallError::Os("executable has no LC_MAIN".into()))?;
    let Some(address) = load.checked_add(entryoff) else {
        return Err(BirthInstallError::Os("executable entry overflows".into()));
    };
    let original = read_word(task, address).map_err(BirthInstallError::Os)?;
    Ok(Some(BirthSite {
        address,
        original,
        armed: false,
        client_breakpoint: original == BRK,
        entry: false,
    }))
}

/// The image marked [`ImageRole::MainExecutable`], wherever it is listed.
/// The adapter validates that there is exactly one.
pub(super) fn main_executable(images: &[LoadedImage]) -> &LoadedImage
{
    images
        .iter()
        .find(|image| image.role == ImageRole::MainExecutable)
        .expect("validated image list contains a main executable")
}

pub(super) fn resolve_sites(task: mach_port_t, pid: ProcessId) -> Result<Vec<BirthSite>, BirthInstallError>
{
    let images = crate::images::loaded_images(task, pid).map_err(|err| {
        BirthInstallError::Unsupported(format!(
            "dyld image list is unreadable ({err}); new threads cannot be suspended"
        ))
    })?;
    let Some(image) = images
        .iter()
        .find(|image| image.path.file_name().is_some_and(|name| name == PTHREAD_FILE))
    else {
        // pthread is not in the dyld list yet. The caller breakpoints the executable
        // entry so the entries can be trapped once dyld has mapped the library.
        return Ok(Vec::new());
    };
    let load = image.load_address.value();
    let header = mapped_header(task, load)
        .map_err(BirthInstallError::Os)?
        .ok_or_else(|| BirthInstallError::Os(format!("libsystem_pthread at {load:#x} has no 64-bit Mach-O header")))?;
    let identity = SliceIdentity::from_header(&header)
        .map_err(|err| BirthInstallError::Os(format!("libsystem_pthread at {load:#x}: {err}")))?;
    if identity.cpu_type != CPU_TYPE_ARM64.0 {
        return Err(BirthInstallError::Unsupported(format!(
            "libsystem_pthread is not an arm64 image (cputype {:#x}); new-thread suspension is not implemented for this \
             process",
            identity.cpu_type
        )));
    }
    if identity.uuid.is_none() {
        return Err(BirthInstallError::Os("libsystem_pthread has no LC_UUID".into()));
    }
    let file_bytes = fs::read(&image.path)
        .map_err(|err| BirthInstallError::Os(format!("reading {} failed: {err}", image.path.display())))?;
    let slice =
        image_slice(&image.path, &file_bytes, Some(&identity)).map_err(|err| BirthInstallError::Os(err.to_string()))?;
    sites_from_slice(task, slice, image.load_address.value())
}

fn sites_from_slice(task: mach_port_t, slice: &[u8], load: u64) -> Result<Vec<BirthSite>, BirthInstallError>
{
    let file =
        File::parse(slice).map_err(|err| BirthInstallError::Os(format!("parsing libsystem_pthread failed: {err}")))?;
    let base = file.relative_address_base();
    let slide = load
        .checked_sub(base)
        .ok_or_else(|| BirthInstallError::Os(format!("pthread load address {load:#x} is below its image base {base:#x}")))?;
    let mut sites = Vec::with_capacity(ENTRY_SYMBOLS.len());
    for name in ENTRY_SYMBOLS {
        let vm = defined_symbol(&file, name).map_err(BirthInstallError::Os)?;
        let runtime = vm
            .checked_add(slide)
            .ok_or_else(|| BirthInstallError::Os(format!("{name} overflows after the dyld slide")))?;
        let original = file_instruction(&file, vm)
            .ok_or_else(|| BirthInstallError::Os(format!("{name} has no mapped instruction bytes in libsystem_pthread")))?;
        let live = read_word(task, runtime).map_err(BirthInstallError::Os)?;
        let client_breakpoint = live == BRK;
        if live != original && !client_breakpoint {
            return Err(BirthInstallError::Os(format!(
                "{name} at {runtime:#x} is {live:02x?} in the process and {original:02x?} in the loaded slice"
            )));
        }
        sites.push(BirthSite {
            address: runtime,
            original,
            armed: false,
            client_breakpoint,
            entry: true,
        });
    }
    Ok(sites)
}

// ---- Image identity ----
/// The 64-bit Mach-O header and load commands mapped at `load`, or `None` when no
/// 64-bit Mach-O header starts there.
fn mapped_header(task: mach_port_t, load: u64) -> Result<Option<Vec<u8>>, String>
{
    let head = read_target(task, load, MACH_HEADER_SIZE)?;
    if MachHeader64::<Endianness>::parse(head.as_slice(), 0).is_err() {
        return Ok(None);
    }
    let size = header_size(&head).map_err(|err| format!("image at {load:#x}: {err}"))?;
    read_target(task, load, size).map(Some)
}

pub(super) fn defined_symbol(file: &File<'_>, name: &str) -> Result<u64, String>
{
    let mut found = None;
    for symbol in file.symbols() {
        let Ok(symbol_name) = symbol.name() else {
            continue;
        };
        if symbol_name != name || !symbol.is_definition() || symbol.address() == 0 {
            continue;
        }
        if found.is_some() {
            return Err(format!("libsystem_pthread defines {name} more than once"));
        }
        found = Some(symbol.address());
    }
    found.ok_or_else(|| format!("libsystem_pthread does not define {name}"))
}

pub(super) fn file_instruction(file: &File<'_>, vm: u64) -> Option<[u8; 4]>
{
    for section in file.sections() {
        let Ok(data) = section.data() else {
            continue;
        };
        let start = section.address();
        let Some(offset) = vm.checked_sub(start) else {
            continue;
        };
        let Ok(offset) = usize::try_from(offset) else {
            continue;
        };
        let Some(bytes) = data.get(offset..offset + 4) else {
            continue;
        };
        return bytes.try_into().ok();
    }
    None
}

pub(super) fn read_word(task: mach_port_t, address: u64) -> Result<[u8; 4], String>
{
    let bytes = read_target(task, address, 4)?;
    bytes.as_slice().try_into().map_err(|_| format!("short read at {address:#x}"))
}

fn read_target(task: mach_port_t, address: u64, len: usize) -> Result<Vec<u8>, String>
{
    let bytes = read_memory(task, Address::from(address), len)
        .map_err(|err| format!("reading {len} bytes at {address:#x} failed: {err}"))?;
    if bytes.len() == len {
        Ok(bytes)
    } else {
        Err(format!("reading {len} bytes at {address:#x} returned {}", bytes.len()))
    }
}
