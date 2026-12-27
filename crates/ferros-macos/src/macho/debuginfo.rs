//! Discovery of a Mach-O image's DWARF: embedded in the image, in an adjacent `.dSYM`
//! bundle, in a cache keyed by UUID and debug map, or linked from the image's debug map by `dsymutil`.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferros_core::error::{DebuggerError, Result};
use ferros_utils::session_files::{Claim, claim_unused, hold};
use object::read::macho::{FatArch, MachHeader, MachOFatFile32, MachOFatFile64, MachOFile, Nlist};
use object::{Object, ObjectSection, macho};

use super::object_record::ObjectRecord;
use crate::hash::Fnv1a;

/// Default maximum size (in bytes) of the on-disk debug-info cache (2 GiB).
pub const DEFAULT_MAX_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Locations and limits [`MachOFormat`](super::MachOFormat) uses when looking for
/// companion debug information.
///
/// Supplying these explicitly keeps callers and tests independent of the user's cache
/// and PATH. `dsymutil: None` disables generation, while still allowing cached DWARF.
#[derive(Clone, Debug)]
pub struct DebugInfoOptions
{
    /// Directory containing DWARF files keyed by UUID, architecture and debug map.
    pub cache_directory: PathBuf,
    /// Tool to link a debug map when no valid companion is present.
    pub dsymutil: Option<PathBuf>,
    /// Maximum wall time allowed for a single tool invocation.
    pub tool_timeout: Duration,
    /// Maximum total size (in bytes) of `.dwarf` files kept in `cache_directory`.
    /// Least-recently-used entries are evicted past this limit.
    pub max_cache_bytes: u64,
}

impl Default for DebugInfoOptions
{
    /// `dsymutil` from `PATH` with 30 seconds per run, a 2 GiB cache limit, and the cache in
    /// `debuginfo` under [`ferros_utils::cache_directory`], which is always an absolute path.
    fn default() -> Self
    {
        Self {
            cache_directory: ferros_utils::cache_directory().join("debuginfo"),
            dsymutil: Some(PathBuf::from("dsymutil")),
            tool_timeout: Duration::from_secs(30),
            max_cache_bytes: DEFAULT_MAX_CACHE_BYTES,
        }
    }
}

pub(crate) fn has_dwarf(file: &object::File<'_>) -> bool
{
    [
        [".debug_info", "__debug_info"],
        [".debug_abbrev", "__debug_abbrev"],
        [".debug_line", "__debug_line"],
    ]
    .iter()
    .all(|names| {
        names
            .iter()
            .any(|name| file.section_by_name(name).is_some_and(|section| section.size() != 0))
    })
}

// Mach-O's <mach-o/stab.h> defines N_LIB alongside N_OSO.
const N_LIB: macho::SymbolStab = macho::SymbolStab(0x68);

pub(crate) fn has_debug_map(file: &object::File<'_>) -> bool
{
    fn is_debug_map_entry(entry: &impl Nlist) -> bool
    {
        matches!(entry.stab(), Some(macho::N_OSO | N_LIB))
    }

    match file {
        object::File::MachO32(file) => file.macho_symbol_table().iter().any(is_debug_map_entry),
        object::File::MachO64(file) => file.macho_symbol_table().iter().any(is_debug_map_entry),
        _ => false,
    }
}

/// A hash of the debug map: which sources and object files the image was linked from, and
/// the modification times it records for them. `None` without a debug map.
///
/// The linker leaves all of this out of `LC_UUID`, so builds of the same code in two
/// directories can share a UUID while their DWARF names different source files (#1369).
/// Rust builds record a time of 0, so this does not separate two builds in one directory
/// whose edit moved lines without changing the code or the object files' names. The
/// entry's [`ObjectRecord`] does (#1371).
fn debug_map_hash(file: &object::File<'_>) -> Option<u64>
{
    fn hash<'data, Mach: MachHeader>(file: &MachOFile<'data, Mach>) -> u64
    {
        let endian = file.endian();
        let symbols = file.macho_symbol_table();
        let mut hash = Fnv1a::default();
        for entry in symbols.iter() {
            let Some(stab @ (macho::N_SO | macho::N_OSO | N_LIB)) = entry.stab() else {
                continue;
            };
            // An unreadable name hashes as empty: the entry still counts.
            let name = entry.name(endian, symbols.strings()).unwrap_or_default();
            hash.write(&[stab.0]);
            // Length first, so the name's end is unambiguous.
            hash.write(&(name.len() as u64).to_le_bytes());
            hash.write(name);
            // The object file's modification time in an `N_OSO`, 0 in Rust builds.
            let value: u64 = entry.n_value(endian).into();
            hash.write(&value.to_le_bytes());
        }
        hash.finish()
    }

    if !has_debug_map(file) {
        return None;
    }
    match file {
        object::File::MachO32(file) => Some(hash(file)),
        object::File::MachO64(file) => Some(hash(file)),
        _ => None,
    }
}

/// The files the debug map says hold the image's DWARF, each once, in map order: object
/// files, and for an `archive(member)` entry the archive. The flag is whether it is an
/// object file of its own.
fn debug_map_objects(file: &object::File<'_>) -> Vec<(PathBuf, bool)>
{
    fn collect<'data, Mach: MachHeader>(file: &MachOFile<'data, Mach>) -> Vec<(PathBuf, bool)>
    {
        let symbols = file.macho_symbol_table();
        let mut seen = HashSet::new();
        symbols
            .iter()
            .filter(|entry| entry.stab() == Some(macho::N_OSO))
            .filter_map(|entry| entry.name(file.endian(), symbols.strings()).ok())
            .map(|name| {
                name.strip_suffix(b")")
                    .and_then(|name| Some((&name[..name.iter().rposition(|&byte| byte == b'(')?], false)))
                    .unwrap_or((name, true))
            })
            .filter(|(name, _)| seen.insert(*name))
            .map(|(name, loose)| (PathBuf::from(OsStr::from_bytes(name)), loose))
            .collect()
    }

    match file {
        object::File::MachO32(file) => collect(file),
        object::File::MachO64(file) => collect(file),
        _ => Vec::new(),
    }
}

/// Missing debug information for the image at `path`, with how to provide it.
pub(crate) fn no_debug_info(path: &Path, detail: impl Into<String>) -> DebuggerError
{
    DebuggerError::NoDebugInfo {
        path: path.to_path_buf(),
        detail: format!(
            "{}. Build with debug symbols and split-debuginfo = \"packed\", or install/run dsymutil to generate a matching \
             dSYM",
            detail.into()
        ),
    }
}

fn valid_slice(bytes: &[u8], uuid: [u8; 16], architecture: object::Architecture) -> Option<&[u8]>
{
    let file = object::File::parse(bytes).ok()?;
    (file.architecture() == architecture && file.mach_uuid().ok()? == Some(uuid) && has_dwarf(&file)).then_some(bytes)
}

/// One architecture's Mach-O in a universal (fat) file.
pub(crate) struct UniversalSlice<'data>
{
    /// `cputype` from the slice's fat header entry.
    pub(crate) cpu_type: u32,
    /// `cpusubtype` from the slice's fat header entry, capability bits included.
    pub(crate) cpu_subtype: u32,
    pub(crate) architecture: object::Architecture,
    /// The slice's bytes, or why its range in the file is malformed. Kept per slice, so a
    /// damaged slice of another architecture does not hide an intact one.
    pub(crate) data: object::Result<&'data [u8]>,
}

/// The slices of a universal Mach-O file, in file order. `None` when `bytes` is not a
/// universal file (a single image, or not a Mach-O at all); an error when its fat header
/// is malformed.
pub(crate) fn universal_slices(bytes: &[u8]) -> Option<object::Result<Vec<UniversalSlice<'_>>>>
{
    fn collect<'data, Arch: FatArch>(bytes: &'data [u8], arches: &[Arch]) -> Vec<UniversalSlice<'data>>
    {
        arches
            .iter()
            .map(|arch| UniversalSlice {
                cpu_type: arch.cputype().0,
                cpu_subtype: arch.cpusubtype().0,
                architecture: arch.architecture(),
                data: arch.data(bytes),
            })
            .collect()
    }
    match object::FileKind::parse(bytes).ok()? {
        object::FileKind::MachOFat32 => Some(MachOFatFile32::parse(bytes).map(|fat| collect(bytes, fat.arches()))),
        object::FileKind::MachOFat64 => Some(MachOFatFile64::parse(bytes).map(|fat| collect(bytes, fat.arches()))),
        _ => None,
    }
}

/// Architecture variants can share object::Architecture, so test UUID on every slice.
fn matching_slice(bytes: &[u8], uuid: [u8; 16], architecture: object::Architecture) -> Option<&[u8]>
{
    match universal_slices(bytes) {
        Some(slices) => slices
            .ok()?
            .into_iter()
            .filter(|slice| slice.architecture == architecture)
            .find_map(|slice| valid_slice(slice.data.ok()?, uuid, architecture)),
        None => valid_slice(bytes, uuid, architecture),
    }
}

fn companion_from_bytes(bytes: Vec<u8>, uuid: [u8; 16], architecture: object::Architecture) -> Option<Vec<u8>>
{
    let slice = matching_slice(&bytes, uuid, architecture)?;
    if std::ptr::eq(slice.as_ptr(), bytes.as_ptr()) && slice.len() == bytes.len() {
        Some(bytes)
    } else {
        Some(slice.to_vec())
    }
}

fn companion(path: &Path, uuid: [u8; 16], architecture: object::Architecture) -> Option<Vec<u8>>
{
    let bytes = fs::read(path).ok()?;
    companion_from_bytes(bytes, uuid, architecture)
}

/// Identity and cache path for the validated executable slice's companion.
pub(crate) struct CompanionSearch
{
    uuid: [u8; 16],
    architecture: object::Architecture,
    /// The debug map's object files, whose state decides whether a cache entry is current.
    objects: Vec<PathBuf>,
    /// Those of `objects` that are object files of their own, not archives.
    loose_objects: Vec<PathBuf>,
    pub(crate) cache_path: PathBuf,
}

/// DWARF found for a [`CompanionSearch`].
#[derive(Debug)]
pub(crate) struct Companion
{
    pub(crate) bytes: Vec<u8>,
    /// Why it leaves out some of the image's code, for
    /// [`DebugSections::incomplete`](ferros_core::objfile::DebugSections::incomplete).
    pub(crate) incomplete: Option<String>,
}

impl CompanionSearch
{
    /// Embedded DWARF takes precedence over a companion.
    pub(crate) fn for_executable(path: &Path, file: &object::File<'_>, options: &DebugInfoOptions) -> Result<Option<Self>>
    {
        if has_dwarf(file) {
            return Ok(None);
        }
        let uuid = file
            .mach_uuid()
            .map_err(|error| no_debug_info(path, format!("cannot read executable UUID: {error}")))?
            .ok_or_else(|| no_debug_info(path, "executable has no Mach-O UUID for companion lookup"))?;
        let architecture = file.architecture();
        let uuid_key: String = uuid.iter().map(|byte| format!("{byte:02x}")).collect();
        let map_key = debug_map_hash(file).map_or_else(String::new, |hash| format!("-{hash:016x}"));
        let cache_path = options
            .cache_directory
            .join(format!("{uuid_key}-{architecture:?}{map_key}.dwarf"));
        let objects = debug_map_objects(file);
        Ok(Some(Self {
            uuid,
            architecture,
            loose_objects: objects
                .iter()
                .filter(|(_, loose)| *loose)
                .map(|(path, _)| path.clone())
                .collect(),
            objects: objects.into_iter().map(|(path, _)| path).collect(),
            cache_path,
        }))
    }

    /// What is wrong when `present`, the object files that DWARF was linked from, has none of
    /// the image's own: rustc deleted them, as it does with split-debuginfo "off", or a
    /// clean did (issue #1402). `None` when one was there or there never were any. A crate in
    /// an archive (a dependency) can have DWARF all the same.
    ///
    /// All, not some: a build can delete an object file without debug information that it
    /// links.
    fn objects_gone(&self, present: &ObjectRecord) -> Option<String>
    {
        let gone = self.has_own_objects() && self.loose_objects.iter().all(|path| !present.has(path));
        gone.then(|| {
            "the object files that hold it are gone, as after a build with split-debuginfo = \"off\" or `cargo clean`, and \
             there is no matching dSYM. Rebuild with split-debuginfo = \"packed\" or \"unpacked\""
                .to_owned()
        })
    }

    /// Whether the debug map names object files outside archives. The linker lists only those
    /// with debug information, so the image's own code was compiled with it.
    pub(crate) const fn has_own_objects(&self) -> bool
    {
        !self.loose_objects.is_empty()
    }
}

/// What the cache holds for a [`CompanionSearch`].
enum CacheEntry
{
    /// The DWARF, and the object files it was generated from.
    Current(Vec<u8>, ObjectRecord),
    /// Generated from object files that have since been rebuilt, or by a ferros that did
    /// not record them.
    Outdated,
    Missing,
}

fn cache_entry(path: &Path, search: &CompanionSearch, objects: &ObjectRecord) -> CacheEntry
{
    let Ok(mut bytes) = fs::read(&search.cache_path) else {
        return CacheEntry::Missing;
    };
    let recorded = ObjectRecord::split_from(&mut bytes).unwrap_or_default();
    match companion_from_bytes(bytes, search.uuid, search.architecture) {
        None => CacheEntry::Missing,
        Some(_) if !recorded.allows(objects, path) => CacheEntry::Outdated,
        Some(bytes) => CacheEntry::Current(bytes, recorded),
    }
}

/// Find the matching companion. The executable's debug map is needed only to
/// decide whether generation is possible after both companion lookups miss.
pub(crate) fn discover_companion(
    path: &Path,
    search: &CompanionSearch,
    options: &DebugInfoOptions,
    has_map: impl FnOnce() -> bool,
) -> Result<Companion>
{
    let CompanionSearch {
        uuid,
        architecture,
        ref objects,
        ref cache_path,
        ..
    } = *search;

    if let Ok(entries) = fs::read_dir(dwarf_directory(path)) {
        // UUID and architecture, not the DWARF member's name, establish identity.
        for entry in entries.flatten() {
            if let Some(bytes) = companion(&entry.path(), uuid, architecture) {
                return Ok(Companion { bytes, incomplete: None });
            }
        }
    }

    // Read before dsymutil runs: an object file rebuilt meanwhile then differs from the
    // record, and the next lookup generates the entry again.
    let objects = ObjectRecord::read(objects);
    let missing = match cache_entry(path, search, &objects) {
        CacheEntry::Current(bytes, recorded) => {
            touch_modified(cache_path);
            sweep_stale_workspaces(&options.cache_directory);
            return Ok(Companion {
                bytes,
                incomplete: search.objects_gone(&recorded),
            });
        }
        CacheEntry::Outdated => "the cached DWARF does not match the current object files",
        CacheEntry::Missing => "no matching dSYM or cached DWARF",
    };
    if !has_map() {
        return Err(DebuggerError::NoDebugInfo {
            path: path.to_path_buf(),
            detail: "it was built without debug information, or stripped (it has no debug map either). If Cargo built it, \
                     set `debug = 2` and no `strip` in its profile (such as [profile.release]) and rebuild"
                .into(),
        });
    }
    let tool = options
        .dsymutil
        .as_ref()
        .ok_or_else(|| no_debug_info(path, format!("{missing}; dsymutil generation is disabled")))?;
    fs::create_dir_all(&options.cache_directory)
        .map_err(|error| no_debug_info(path, format!("cannot create debug cache: {error}")))?;
    sweep_stale_workspaces(&options.cache_directory);
    let workspace = Workspace::create(&options.cache_directory)
        .map_err(|error| no_debug_info(path, format!("cannot create temporary debug cache: {error}")))?;
    let output = workspace.path.join("symbols.dwarf");
    let stderr_path = workspace.path.join("stderr");
    let stderr = File::create(&stderr_path).map_err(|error| no_debug_info(path, error.to_string()))?;
    let mut child = Command::new(tool)
        .arg("--flat")
        .arg("--out")
        .arg(&output)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .map_err(|error| no_debug_info(path, format!("cannot run {}: {error}", tool.display())))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let mut detail = String::new();
                    if let Ok(stderr) = File::open(&stderr_path) {
                        let _ = stderr.take(4096).read_to_string(&mut detail);
                    }
                    return Err(no_debug_info(path, format!("dsymutil failed ({status}): {}", detail.trim())));
                }
                break;
            }
            Ok(None) if started.elapsed() < options.tool_timeout => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(no_debug_info(
                    path,
                    match result {
                        Err(error) => format!("cannot wait for dsymutil: {error}"),
                        _ => format!("dsymutil timed out after {:?}", options.tool_timeout),
                    },
                ));
            }
        }
    }
    let incomplete = search.objects_gone(&objects);
    let Some(bytes) = companion(&output, uuid, architecture) else {
        return Err(match incomplete {
            Some(detail) => DebuggerError::NoDebugInfo {
                path: path.to_path_buf(),
                detail,
            },
            None => no_debug_info(
                path,
                "dsymutil produced no usable DWARF with the executable's UUID and architecture",
            ),
        });
    };
    // The temporary file is on the same filesystem. Readers see either the previous
    // entry or a fully generated and validated file, including concurrent generation.
    let published = File::options()
        .append(true)
        .open(&output)
        .and_then(|mut file| file.write_all(&objects.to_bytes()))
        .and_then(|()| fs::rename(&output, cache_path));
    if let Err(error) = published
        && !matches!(cache_entry(path, search, &objects), CacheEntry::Current(..))
    {
        return Err(no_debug_info(path, format!("cannot publish debug cache: {error}")));
    }
    prune_cache(&options.cache_directory, options.max_cache_bytes, Some(cache_path));
    Ok(Companion { bytes, incomplete })
}

/// Update `path`'s modification time so LRU eviction treats a cache hit as recently used.
fn touch_modified(path: &Path)
{
    if let Ok(file) = File::open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Remove `.build-*` directories in `cache_dir` left behind by killed `dsymutil` runs.
///
/// Directories held by a running session's [`Workspace`] are skipped, and removal errors
/// are ignored so cleanup never fails a session.
fn sweep_stale_workspaces(cache_dir: &Path)
{
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.as_bytes().starts_with(b".build-") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let Ok(Claim::Unused(_claim)) = claim_unused(&path) else {
            continue;
        };
        let _ = fs::remove_dir_all(&path);
    }
}

/// Evict the least-recently-used unused `.dwarf` entries in `cache_dir` until the total
/// size is at most `max_bytes`, and sweep stale `.build-*` workspaces.
///
/// `keep` (the entry just published) and any entry held by a running session are never
/// removed, and failed removals are ignored so pruning never fails a session.
fn prune_cache(cache_dir: &Path, max_bytes: u64, keep: Option<&Path>)
{
    sweep_stale_workspaces(cache_dir);
    let Ok(read_dir) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut entries = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name();
        if !name.as_bytes().ends_with(b".dwarf") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        entries.push((modified, name, path, meta.len()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut total_bytes: u64 = entries.iter().map(|entry| entry.3).sum();
    for (_, _, path, len) in entries {
        if total_bytes <= max_bytes {
            break;
        }
        if keep.is_some_and(|kept| kept == path) {
            continue;
        }
        let Ok(Claim::Unused(_claim)) = claim_unused(&path) else {
            continue;
        };
        match fs::remove_file(&path) {
            Ok(()) => total_bytes = total_bytes.saturating_sub(len),
            Err(error) if error.kind() == ErrorKind::NotFound => total_bytes = total_bytes.saturating_sub(len),
            Err(_) => {}
        }
    }
}

/// Inputs known before opening the image: the image and its adjacent DWARF directory
/// and members. The search adds the cache entry after it has the slice identity.
/// The cache directory itself changes even when a tool workspace is created and removed
/// without publishing an entry.
pub(crate) fn load_inputs(path: &Path) -> Vec<PathBuf>
{
    let dwarf_directory = dwarf_directory(path);
    let mut members: Vec<_> = fs::read_dir(&dwarf_directory)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    members.sort();
    let mut inputs = vec![path.to_path_buf(), dwarf_directory];
    inputs.extend(members);
    inputs
}

/// The directory of DWARF members in the `.dSYM` bundle next to `path`.
fn dwarf_directory(path: &Path) -> PathBuf
{
    let mut bundle = path.as_os_str().to_os_string();
    bundle.push(".dSYM");
    PathBuf::from(bundle).join("Contents/Resources/DWARF")
}

/// The directory one `dsymutil` run writes to, marked as in use so `ferros clean` keeps it.
struct Workspace
{
    path: PathBuf,
    /// `None` where the lock cannot be had.
    _held: Option<File>,
}

impl Workspace
{
    fn create(root: &Path) -> std::io::Result<Self>
    {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = root.join(format!(
                ".build-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            // Each `continue` but the first: `ferros clean` removed the root or the new
            // directory before it was held.
            fs::create_dir_all(root)?;
            match fs::create_dir(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
            let held = match hold(&path, || File::open(&path)) {
                Ok(Some(held)) => Some(held),
                Ok(None) => continue,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => None,
            };
            return Ok(Self { path, _held: held });
        }
    }
}

impl Drop for Workspace
{
    fn drop(&mut self)
    {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests
{
    use object::macho;

    use super::*;

    // A minimal little-endian arm64 Mach-O, sufficient to exercise portable discovery
    // without executing a tool or requiring a native compiler.
    fn image(uuid: [u8; 16], debug: bool) -> Vec<u8>
    {
        let names = ["__debug_info", "__debug_abbrev", "__debug_line"];
        let commands_size = 24 + if debug { 72 + 80 * names.len() } else { 0 };
        let mut bytes = vec![0; 32 + commands_size + usize::from(debug) * 3];
        let word = |bytes: &mut [u8], offset, value: u32| bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        word(&mut bytes, 0, 0xfeed_facf);
        word(&mut bytes, 4, 0x0100_000c);
        word(&mut bytes, 12, 2);
        word(&mut bytes, 16, if debug { 2 } else { 1 });
        word(&mut bytes, 20, u32::try_from(commands_size).unwrap());
        word(&mut bytes, 32, 0x1b);
        word(&mut bytes, 36, 24);
        bytes[40..56].copy_from_slice(&uuid);
        if debug {
            let segment = 56;
            word(&mut bytes, segment, 0x19);
            word(&mut bytes, segment + 4, 72 + 80 * 3);
            bytes[segment + 8..segment + 15].copy_from_slice(b"__DWARF");
            word(&mut bytes, segment + 64, 3);
            for (index, name) in names.iter().enumerate() {
                let section = segment + 72 + 80 * index;
                bytes[section..section + name.len()].copy_from_slice(name.as_bytes());
                bytes[section + 16..section + 23].copy_from_slice(b"__DWARF");
                bytes[section + 40..section + 48].copy_from_slice(&1_u64.to_le_bytes());
                word(&mut bytes, section + 48, u32::try_from(32 + commands_size + index).unwrap());
            }
        }
        bytes
    }

    fn image_with_symbol(n_type: u8) -> Vec<u8>
    {
        image_with_named_symbol(n_type, "fixture.o", 0)
    }

    fn image_with_named_symbol(n_type: u8, name: &str, value: u64) -> Vec<u8>
    {
        let mut bytes = image([1; 16], false);
        let command_size = 24;
        let symbols_offset = u32::try_from(bytes.len()).unwrap() + command_size;
        let strings_offset = symbols_offset + 16;
        let strings = format!("\0{name}\0");
        bytes[16..20].copy_from_slice(&2_u32.to_le_bytes()); // Command count.
        bytes[20..24].copy_from_slice(&(2 * command_size).to_le_bytes());
        for field in [
            macho::LC_SYMTAB.0,
            command_size,
            symbols_offset,
            1,
            strings_offset,
            u32::try_from(strings.len()).unwrap(),
        ] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        bytes.extend_from_slice(&1_u32.to_le_bytes()); // Symbol name offset.
        bytes.extend_from_slice(&[n_type, 0, 0, 0]); // Type, section, description.
        bytes.extend_from_slice(&value.to_le_bytes()); // Symbol value.
        bytes.extend_from_slice(strings.as_bytes());
        bytes
    }

    fn options(root: &Path) -> DebugInfoOptions
    {
        DebugInfoOptions {
            cache_directory: root.join("cache"),
            dsymutil: None,
            tool_timeout: Duration::from_secs(1),
            ..DebugInfoOptions::default()
        }
    }

    fn discover(path: &Path, executable: &[u8], options: &DebugInfoOptions) -> Result<Vec<u8>>
    {
        let file = object::File::parse(executable).unwrap();
        match CompanionSearch::for_executable(path, &file, options)? {
            None => Ok(executable.to_vec()),
            Some(search) => discover_companion(path, &search, options, || has_debug_map(&file)).map(|found| found.bytes),
        }
    }

    /// Set in the child process of [`an_empty_cache_variable_counts_as_unset`].
    const PRINT_CACHE: &str = "FERROS_TEST_PRINT_CACHE_DIRECTORY";

    /// Prints the default cache directory for the test below, which sets the environment.
    #[test]
    fn print_default_cache_directory()
    {
        if std::env::var_os(PRINT_CACHE).is_none() {
            return;
        }
        println!("cache={}", DebugInfoOptions::default().cache_directory.display());
    }

    #[test]
    fn an_empty_cache_variable_counts_as_unset()
    {
        let cache = |xdg: &str, home: &str| {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "macho::debuginfo::tests::print_default_cache_directory"])
                .arg("--nocapture")
                .env(PRINT_CACHE, "1")
                .env("XDG_CACHE_HOME", xdg)
                .env("HOME", home)
                .env("TMPDIR", "/temporary")
                .output()
                .unwrap();
            let stdout = String::from_utf8(output.stdout).unwrap();
            let (_, after) = stdout.split_once("cache=").expect("the child printed the directory");
            PathBuf::from(after.lines().next().unwrap())
        };
        assert_eq!(cache("/xdg", "/home"), Path::new("/xdg/ferros/debuginfo"));
        assert_eq!(cache("", "/home"), Path::new("/home/.cache/ferros/debuginfo"));
        assert_eq!(cache("", ""), Path::new("/temporary/ferros/debuginfo"));
    }

    #[test]
    fn embedded_dwarf_needs_neither_uuid_lookup_nor_tool()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let bytes = image([1; 16], true);
        assert_eq!(
            discover(&workspace.path.join("program"), &bytes, &options(&workspace.path)).unwrap(),
            bytes
        );
    }

    #[test]
    fn adjacent_companion_must_match_uuid_and_architecture()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let executable = workspace.path.join("program");
        let dwarf = workspace.path.join("program.dSYM/Contents/Resources/DWARF");
        fs::create_dir_all(&dwarf).unwrap();
        let member = dwarf.join("arbitrary-member-name");
        fs::write(&member, image([2; 16], true)).unwrap();
        assert!(matches!(
            discover(&executable, &image([1; 16], false), &options(&workspace.path)),
            Err(DebuggerError::NoDebugInfo { .. })
        ));
        let matching = image([1; 16], true);
        fs::write(&member, &matching).unwrap();
        assert_eq!(
            discover(&executable, &image([1; 16], false), &options(&workspace.path)).unwrap(),
            matching
        );
        let mut wrong_architecture = matching;
        wrong_architecture[4..8].copy_from_slice(&0x0100_0007_u32.to_le_bytes());
        fs::write(member, wrong_architecture).unwrap();
        assert!(matches!(
            discover(&executable, &image([1; 16], false), &options(&workspace.path)),
            Err(DebuggerError::NoDebugInfo { .. })
        ));
    }

    #[test]
    fn universal_companion_searches_later_same_architecture_slices()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let wrong = image([2; 16], true);
        let mut matching = image([1; 16], true);
        matching[8..12].copy_from_slice(&2_u32.to_le_bytes()); // arm64e subtype
        let offsets = [256, (256 + wrong.len()).next_multiple_of(8)];
        let mut fat = vec![0; offsets[1] + matching.len()];
        fat[..4].copy_from_slice(&0xcafe_babe_u32.to_be_bytes());
        fat[4..8].copy_from_slice(&2_u32.to_be_bytes());
        for (index, data) in [wrong, matching.clone()].iter().enumerate() {
            let header = 8 + index * 20;
            for (offset, value) in [
                (0, 0x0100_000c),
                (4, if index == 0 { 0 } else { 2 }),
                (8, u32::try_from(offsets[index]).expect("small offset")),
                (12, u32::try_from(data.len()).expect("small image")),
                (16, 3),
            ] {
                fat[header + offset..header + offset + 4].copy_from_slice(&value.to_be_bytes());
            }
            fat[offsets[index]..offsets[index] + data.len()].copy_from_slice(data);
        }
        let path = workspace.path.join("universal.dwarf");
        fs::write(&path, fat).unwrap();
        assert_eq!(companion(&path, [1; 16], object::Architecture::Aarch64), Some(matching));
    }

    #[test]
    fn single_arch_companion_reuses_input_buffer_without_copying()
    {
        let bytes = image([1; 16], true);
        let original_ptr = bytes.as_ptr();
        let original_len = bytes.len();
        let loaded = companion_from_bytes(bytes, [1; 16], object::Architecture::Aarch64).unwrap();
        assert_eq!(loaded.as_ptr(), original_ptr);
        assert_eq!(loaded.len(), original_len);
    }

    /// A universal companion whose x86_64 member's range lies outside the file still
    /// yields its intact arm64 member (#169).
    #[test]
    fn universal_companion_skips_a_damaged_member_of_another_architecture()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let matching = image([1; 16], true);
        let offset = 256;
        let mut fat = vec![0; offset + matching.len()];
        fat[..4].copy_from_slice(&0xcafe_babe_u32.to_be_bytes());
        fat[4..8].copy_from_slice(&2_u32.to_be_bytes());
        let entries = [
            (0x0100_0007, 3, 0x7fff_0000, 0x1000),
            (
                0x0100_000c,
                0,
                u32::try_from(offset).expect("small offset"),
                u32::try_from(matching.len()).expect("small image"),
            ),
        ];
        for (index, (cpu_type, cpu_subtype, start, size)) in entries.into_iter().enumerate() {
            let header = 8 + index * 20;
            for (field, value) in [(0, cpu_type), (4, cpu_subtype), (8, start), (12, size), (16, 3)] {
                fat[header + field..header + field + 4].copy_from_slice(&value.to_be_bytes());
            }
        }
        fat[offset..].copy_from_slice(&matching);
        let path = workspace.path.join("damaged.dwarf");
        fs::write(&path, fat).unwrap();
        assert_eq!(companion(&path, [1; 16], object::Architecture::Aarch64), Some(matching));
    }

    #[test]
    fn cache_is_validated_and_can_be_used_without_a_tool()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let options = options(&workspace.path);
        fs::create_dir_all(&options.cache_directory).unwrap();
        let cache = options.cache_directory.join(format!("{}-Aarch64.dwarf", "01".repeat(16)));
        fs::write(&cache, image([2; 16], true)).unwrap();
        assert!(discover(&workspace.path.join("program"), &image([1; 16], false), &options).is_err());
        let matching = image([1; 16], true);
        fs::write(cache, &matching).unwrap();
        assert_eq!(
            discover(&workspace.path.join("program"), &image([1; 16], false), &options).unwrap(),
            matching
        );
    }

    /// Images with one UUID share a cache entry only when their debug maps name the same
    /// object files with the same recorded times (#1369).
    #[test]
    fn cache_entry_belongs_to_one_debug_map()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let options = options(&workspace.path);
        fs::create_dir_all(&options.cache_directory).unwrap();
        let program = workspace.path.join("program");
        let built = |name, modified| image_with_named_symbol(macho::N_OSO.0, name, modified);
        let first = built("/one/main.o", 1);
        let search = CompanionSearch::for_executable(&program, &object::File::parse(&*first).unwrap(), &options)
            .unwrap()
            .unwrap();
        let matching = image([1; 16], true);
        fs::write(search.cache_path, &matching).unwrap();

        assert_eq!(discover(&program, &first, &options).unwrap(), matching);
        for other in [built("/two/main.o", 1), built("/one/main.o", 2), image([1; 16], false)] {
            assert!(matches!(
                discover(&program, &other, &options),
                Err(DebuggerError::NoDebugInfo { .. })
            ));
        }
    }

    /// An archive member is looked up as its archive; parentheses elsewhere are the path's.
    #[test]
    fn debug_map_objects_are_files_on_disk()
    {
        for (name, expected, loose) in [
            ("/out/main.o", "/out/main.o", true),
            ("/out/lib(1).rlib(core.o)", "/out/lib(1).rlib", false),
            ("/out(1)/main.o", "/out(1)/main.o", true),
            ("/out/odd)", "/out/odd)", true),
        ] {
            let bytes = image_with_named_symbol(macho::N_OSO.0, name, 0);
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(debug_map_objects(&file), [(PathBuf::from(expected), loose)]);
        }
        let bytes = image_with_named_symbol(macho::N_SO.0, "/src/main.rs", 0);
        assert!(debug_map_objects(&object::File::parse(bytes.as_slice()).unwrap()).is_empty());
    }

    /// Only object-file and library stabs establish a debug map (#174).
    #[test]
    fn debug_map_requires_object_file_or_library_stabs()
    {
        for (bytes, expected) in [
            (image([1; 16], false), false),
            (image_with_symbol(macho::N_SECT.0), false),
            (image_with_symbol(macho::N_SO.0), false),
            (image_with_symbol(macho::N_OSO.0), true),
            (image_with_symbol(N_LIB.0), true),
        ] {
            assert_eq!(has_debug_map(&object::File::parse(bytes.as_slice()).unwrap()), expected);
        }
    }

    #[test]
    fn unavailable_tool_yields_typed_actionable_error_and_cleans_workspace()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let mut options = options(&workspace.path);
        options.dsymutil = Some(workspace.path.join("missing-dsymutil"));
        let error = discover(&workspace.path.join("program"), &image_with_symbol(macho::N_OSO.0), &options).unwrap_err();
        assert!(matches!(error, DebuggerError::NoDebugInfo { .. }));
        assert!(error.to_string().contains("split-debuginfo"));
        assert!(error.to_string().contains("dsymutil"));
        assert_eq!(fs::read_dir(options.cache_directory).unwrap().count(), 0);
    }

    #[test]
    fn prune_cache_evicts_least_recently_used_and_keeps_held_and_fresh_entries()
    {
        let workspace = Workspace::create(&std::env::temp_dir()).unwrap();
        let cache = workspace.path.join("cache");
        fs::create_dir_all(&cache).unwrap();

        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let write_entry = |name: &str, size: usize, offset_secs: u64| {
            let path = cache.join(name);
            let mut file = File::create(&path).unwrap();
            file.write_all(&vec![0xAB; size]).unwrap();
            file.set_modified(base + Duration::from_secs(offset_secs)).unwrap();
            path
        };

        let touched_oldest = write_entry("aaa.dwarf", 100, 10);
        let held_entry = write_entry("bbb.dwarf", 100, 20);
        let lru_entry = write_entry("ccc.dwarf", 100, 30);
        let kept_entry = write_entry("ddd.dwarf", 100, 40);

        // Touch `aaa.dwarf` so it becomes the most recently used, leaving `ccc.dwarf` as the LRU unused entry.
        touch_modified(&touched_oldest);
        let _held = hold(&held_entry, || File::open(&held_entry)).unwrap().unwrap();

        // Cap at 300 bytes: 400 bytes present -> must evict `ccc.dwarf` (100 bytes), keeping `aaa`, `bbb` (held), `ddd` (kept).
        prune_cache(&cache, 300, Some(&kept_entry));
        assert!(touched_oldest.exists(), "recently touched entry must stay");
        assert!(held_entry.exists(), "held entry must never be evicted");
        assert!(!lru_entry.exists(), "least-recently-used entry should be evicted");
        assert!(kept_entry.exists(), "just-published entry must stay");

        // Cap at 50 bytes: `aaa` goes, while `bbb` (held) and `ddd` (explicitly kept) stay.
        prune_cache(&cache, 50, Some(&kept_entry));
        assert!(!touched_oldest.exists());
        assert!(held_entry.exists(), "held entry must stay even past byte cap");
        assert!(kept_entry.exists(), "kept entry must stay even past byte cap");
    }

    #[test]
    fn sweep_stale_workspaces_removes_dead_builds_and_keeps_live_ones()
    {
        let root = Workspace::create(&std::env::temp_dir()).unwrap();
        let cache = root.path.join("cache");
        fs::create_dir_all(&cache).unwrap();

        let dead = cache.join(".build-999999-0");
        fs::create_dir_all(&dead).unwrap();
        fs::write(dead.join("symbols.dwarf"), b"partial").unwrap();

        let live = Workspace::create(&cache).unwrap();
        fs::write(live.path.join("symbols.dwarf"), b"in progress").unwrap();

        sweep_stale_workspaces(&cache);
        assert!(!dead.exists(), "dead .build-* workspace should be swept");
        assert!(live.path.exists(), "live .build-* workspace must never be swept");
    }

    #[test]
    fn prune_cache_ignores_removal_errors()
    {
        use std::os::unix::fs::PermissionsExt as _;

        let root = Workspace::create(&std::env::temp_dir()).unwrap();
        let cache = root.path.join("cache");
        fs::create_dir_all(&cache).unwrap();
        let entry = cache.join("readonly.dwarf");
        fs::write(&entry, vec![0u8; 128]).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o555)).unwrap();

        // Must not panic or fail when unlinking is denied.
        prune_cache(&cache, 0, None);

        fs::set_permissions(&cache, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(entry.exists());
    }
}
