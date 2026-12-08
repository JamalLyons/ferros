//! Where the birth traps go: the pthread entries in the loaded `libsystem_pthread`
//! slice, or the executable entry before dyld has published that library.
//!
//! Addresses come from the loaded image's own slice, matched by UUID, CPU type and CPU
//! subtype read from the image header in the target.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Constants ----`: the Mach-O header words, the pthread image name and its `ENTRY_SYMBOLS`.
//! - `---- Site resolution ----`: `pthread_load_in_notification`, `resolve_pthread_at`,
//!   `resolve_main_entry` (`main_entryoff` reads `LC_MAIN`), `resolve_sites`, `sites_from_slice`.
//! - `---- Image identity ----`: `image_identity`, `walk_uuid`, `matching_slice`, `macho_slices`, then
//!   `defined_symbol`, `file_instruction`, `read_word`, `read_target`.

use std::fs;

use ferros_core::backend::{ImageRole, LoadedImage};
use ferros_core::types::{Address, Arm64Register, ProcessId, RegisterId};
use libc::{mach_port_t, thread_act_t};
use object::read::macho::{FatArch, MachOFatFile32, MachOFatFile64};
use object::{File, FileKind, Object, ObjectSection, ObjectSymbol};

use super::{BRK, BirthInstallError, BirthSite};
use crate::memory::read_memory;

// ---- Constants ----
const MH_MAGIC_64: u32 = 0xfeed_facf;
const LC_UUID: u32 = 0x1b;
/// Capability bits live in the top byte of a Mach-O CPU subtype (`CPU_SUBTYPE_MASK`).
const CPU_SUBTYPE_MASK: u32 = 0xff00_0000;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
/// Load commands larger than this are rejected instead of being trusted from the target.
const MAX_COMMANDS: usize = 1 << 20;
const PTHREAD_FILE: &str = "libsystem_pthread.dylib";
pub(super) const ENTRY_SYMBOLS: [&str; 2] = ["_thread_start", "_start_wqthread"];

// ---- Site resolution ----
pub(super) fn pthread_load_in_notification(task: mach_port_t, thread: thread_act_t) -> Option<u64>
{
    let registers = crate::task::read_registers_for_port(ferros_core::types::Architecture::Arm64, thread).ok()?;
    let count = registers.get(RegisterId::Arm64(Arm64Register::X(1)))?;
    let infos = registers.get(RegisterId::Arm64(Arm64Register::X(2)))?;
    if count == 0 || count > 4096 || infos == 0 {
        return None;
    }
    for index in 0..count {
        let record = infos.checked_add(index.checked_mul(24)?)?;
        let bytes = read_target(task, record, 16).ok()?;
        if bytes.len() < 16 {
            return None;
        }
        let load = u64::from_le_bytes(bytes[..8].try_into().ok()?);
        let path = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        if path_ends_with_pthread(task, path) {
            return Some(load);
        }
    }
    None
}

fn path_ends_with_pthread(task: mach_port_t, address: u64) -> bool
{
    let Ok(bytes) = read_target(task, address, 128) else {
        return false;
    };
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    bytes[..end].ends_with(b"libsystem_pthread.dylib")
}

pub(super) fn resolve_pthread_at(task: mach_port_t, load: u64) -> Result<Vec<BirthSite>, BirthInstallError>
{
    let identity = image_identity(task, load).map_err(BirthInstallError::Os)?;
    if identity.cputype != CPU_TYPE_ARM64 {
        return Ok(Vec::new());
    }
    let file_bytes = fs::read("/usr/lib/system/libsystem_pthread.dylib")
        .map_err(|err| BirthInstallError::Os(format!("reading libsystem_pthread failed: {err}")))?;
    let slice = matching_slice(&file_bytes, &identity).map_err(BirthInstallError::Os)?;
    sites_from_slice(task, slice, load)
}

pub(super) fn resolve_main_entry(task: mach_port_t, pid: ProcessId) -> Result<Option<BirthSite>, BirthInstallError>
{
    let images = crate::images::loaded_images(task, pid).map_err(|err| {
        BirthInstallError::Os(format!(
            "dyld image list is unreadable ({err}); new threads cannot be suspended"
        ))
    })?;
    let load = main_executable(&images).load_address.value();
    let header = read_target(task, load, 32).map_err(BirthInstallError::Os)?;
    if header.len() < 32 || u32::from_le_bytes(header[..4].try_into().expect("magic")) != MH_MAGIC_64 {
        return Ok(None);
    }
    let ncmds = u32::from_le_bytes(header[16..20].try_into().expect("ncmds")) as usize;
    let sizeofcmds = u32::from_le_bytes(header[20..24].try_into().expect("sizeofcmds")) as usize;
    if sizeofcmds > MAX_COMMANDS {
        return Err(BirthInstallError::Os(format!(
            "executable load commands are {sizeofcmds} bytes"
        )));
    }
    let bytes = read_target(task, load, 32 + sizeofcmds).map_err(BirthInstallError::Os)?;
    let entryoff = main_entryoff(&bytes, ncmds, sizeofcmds).map_err(BirthInstallError::Os)?;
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

const LC_MAIN: u32 = 0x8000_0028;

fn main_entryoff(bytes: &[u8], ncmds: usize, sizeofcmds: usize) -> Result<u64, String>
{
    let end = 32 + sizeofcmds;
    if bytes.len() < end {
        return Err("truncated executable load commands".into());
    }
    let mut offset = 32;
    for _ in 0..ncmds {
        if offset + 8 > end {
            return Err("truncated Mach-O load command".into());
        }
        let cmd = u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("cmd"));
        let cmdsize = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().expect("cmdsize")) as usize;
        if cmdsize < 8 || offset + cmdsize > end {
            return Err("Mach-O load command exceeds the header".into());
        }
        if cmd == LC_MAIN {
            if cmdsize < 16 {
                return Err("LC_MAIN is truncated".into());
            }
            return Ok(u64::from_le_bytes(
                bytes[offset + 8..offset + 16].try_into().expect("entryoff"),
            ));
        }
        offset += cmdsize;
    }
    Err("executable has no LC_MAIN".into())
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
    let identity = image_identity(task, image.load_address.value()).map_err(BirthInstallError::Os)?;
    if identity.cputype != CPU_TYPE_ARM64 {
        return Err(BirthInstallError::Unsupported(format!(
            "libsystem_pthread is not an arm64 image (cputype {:#x}); new-thread suspension is not implemented for this \
             process",
            identity.cputype
        )));
    }
    let file_bytes = fs::read(&image.path)
        .map_err(|err| BirthInstallError::Os(format!("reading {} failed: {err}", image.path.display())))?;
    let slice = matching_slice(&file_bytes, &identity).map_err(BirthInstallError::Os)?;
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
struct ImageIdentity
{
    cputype: u32,
    cpusubtype: u32,
    uuid: [u8; 16],
}

fn image_identity(task: mach_port_t, load_address: u64) -> Result<ImageIdentity, String>
{
    let header = read_target(task, load_address, 32)?;
    if header.len() < 32 || u32::from_le_bytes(header[..4].try_into().expect("32 bytes")) != MH_MAGIC_64 {
        return Err(format!("libsystem_pthread at {load_address:#x} has no 64-bit Mach-O header"));
    }
    let cputype = u32::from_le_bytes(header[4..8].try_into().expect("cputype"));
    let cpusubtype = u32::from_le_bytes(header[8..12].try_into().expect("cpusubtype"));
    let ncmds = u32::from_le_bytes(header[16..20].try_into().expect("ncmds")) as usize;
    let sizeofcmds = u32::from_le_bytes(header[20..24].try_into().expect("sizeofcmds")) as usize;
    if sizeofcmds > MAX_COMMANDS {
        return Err(format!("libsystem_pthread load commands are {sizeofcmds} bytes"));
    }
    let bytes = read_target(task, load_address, 32 + sizeofcmds)?;
    let uuid = walk_uuid(&bytes, ncmds, sizeofcmds)?;
    Ok(ImageIdentity {
        cputype,
        cpusubtype: cpusubtype & !CPU_SUBTYPE_MASK,
        uuid,
    })
}

pub(super) fn walk_uuid(bytes: &[u8], ncmds: usize, sizeofcmds: usize) -> Result<[u8; 16], String>
{
    let end = 32 + sizeofcmds;
    if bytes.len() < end {
        return Err("truncated libsystem_pthread load commands".into());
    }
    let mut offset = 32;
    for _ in 0..ncmds {
        if offset + 8 > end {
            return Err("truncated Mach-O load command".into());
        }
        let cmd = u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("cmd"));
        let cmdsize = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().expect("cmdsize")) as usize;
        if cmdsize < 8 || offset + cmdsize > end {
            return Err("Mach-O load command exceeds the header".into());
        }
        if cmd == LC_UUID {
            if cmdsize < 24 {
                return Err("LC_UUID is truncated".into());
            }
            let mut uuid = [0; 16];
            uuid.copy_from_slice(&bytes[offset + 8..offset + 24]);
            return Ok(uuid);
        }
        offset += cmdsize;
    }
    Err("libsystem_pthread has no LC_UUID".into())
}

fn matching_slice<'a>(bytes: &'a [u8], identity: &ImageIdentity) -> Result<&'a [u8], String>
{
    let mut found = None;
    for slice in macho_slices(bytes)? {
        let file = File::parse(slice).map_err(|err| format!("parsing a libsystem_pthread slice failed: {err}"))?;
        let Some(uuid) = file
            .mach_uuid()
            .map_err(|err| format!("reading a slice UUID failed: {err}"))?
        else {
            continue;
        };
        if uuid != identity.uuid {
            continue;
        }
        let header = slice.get(..12).ok_or("slice is shorter than a Mach-O header")?;
        let cputype = u32::from_le_bytes(header[4..8].try_into().expect("cputype"));
        let cpusubtype = u32::from_le_bytes(header[8..12].try_into().expect("cpusubtype")) & !CPU_SUBTYPE_MASK;
        if cputype != identity.cputype || cpusubtype != identity.cpusubtype {
            return Err(format!(
                "libsystem_pthread UUID matches a slice whose CPU type {cputype:#x} subtype {cpusubtype:#x} is not the \
                 loaded image"
            ));
        }
        if found.is_some() {
            return Err("libsystem_pthread UUID matched more than one slice".into());
        }
        found = Some(slice);
    }
    found.ok_or_else(|| "no libsystem_pthread slice matches the loaded image UUID".into())
}

pub(super) fn macho_slices(bytes: &[u8]) -> Result<Vec<&[u8]>, String>
{
    match FileKind::parse(bytes).map_err(|err| format!("unrecognized libsystem_pthread file: {err}"))? {
        FileKind::MachOFat32 => {
            let fat = MachOFatFile32::parse(bytes).map_err(|err| format!("parsing the 32-bit fat header failed: {err}"))?;
            fat.arches()
                .iter()
                .map(|arch| arch.data(bytes).map_err(|err| format!("reading a fat slice failed: {err}")))
                .collect()
        }
        FileKind::MachOFat64 => {
            let fat = MachOFatFile64::parse(bytes).map_err(|err| format!("parsing the 64-bit fat header failed: {err}"))?;
            fat.arches()
                .iter()
                .map(|arch| arch.data(bytes).map_err(|err| format!("reading a fat slice failed: {err}")))
                .collect()
        }
        _ => Ok(vec![bytes]),
    }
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
