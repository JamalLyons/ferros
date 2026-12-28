//! Discovery of a Mach-O image's DWARF: embedded in the image, in an adjacent `.dSYM`
//! bundle, in a cache keyed by UUID and debug map, or linked from the image's debug map by `dsymutil`.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferros_core::error::{DebuggerError, Result};
use ferros_core::objfile::LinkerNames;
use ferros_utils::session_files::{Claim, claim_unused, hold};
use object::read::macho::{FatArch, MachHeader, MachOFatFile32, MachOFatFile64, MachOFile, Nlist};
use object::{Object, ObjectSection, ObjectSymbol, macho};

use super::object_record::ObjectRecord;
use super::symtab::strip_symbol_prefix;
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
    /// Those of `objects` that rustc wrote for the image's own crate: `<name>.rcgu.o`, not in
    /// an archive. A C object linked beside them says nothing about the Rust code.
    own_objects: Vec<PathBuf>,
    pub(crate) cache_path: PathBuf,
}

/// DWARF found for a [`CompanionSearch`].
#[derive(Debug)]
pub(crate) struct Companion
{
    /// The file `bytes` came from.
    pub(crate) path: PathBuf,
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
            own_objects: objects
                .iter()
                .filter(|(path, loose)| *loose && path.as_os_str().as_bytes().ends_with(b".rcgu.o"))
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
        let gone = self.has_own_objects() && self.own_objects.iter().all(|path| !present.has(path));
        gone.then(|| {
            "the object files that hold it are gone, as after a build with split-debuginfo = \"off\" or `cargo clean`, and \
             there is no matching dSYM. Rebuild with split-debuginfo = \"packed\" or \"unpacked\""
                .to_owned()
        })
    }

    /// Whether the debug map names object files of the image's own crate. The linker lists only
    /// those with debug information, so that crate was compiled with it.
    pub(crate) const fn has_own_objects(&self) -> bool
    {
        !self.own_objects.is_empty()
    }
}

/// The symbol table of the file at `path` that an image's DWARF was read from, read again
/// when first asked. Most programs never need it, and it can take tens of megabytes.
///
/// `dsymutil` copies the executable's table into the file it writes, so a companion made
/// before the executable was stripped still names its functions.
struct FileLinkerNames
{
    path: PathBuf,
    /// Identify the slice, and that the file is still the same build.
    uuid: [u8; 16],
    architecture: object::Architecture,
    names: OnceLock<NameTable>,
}

/// The names of a symbol table by address.
#[derive(Default)]
struct NameTable
{
    /// `(address, range of the name in text)`, sorted.
    symbols: Vec<(u64, Range<usize>)>,
    text: String,
}

impl NameTable
{
    fn read(file: &object::File<'_>) -> Self
    {
        let mut table = Self::default();
        for symbol in file.symbols().filter(ObjectSymbol::is_definition) {
            if let Ok(name) = symbol.name() {
                let start = table.text.len();
                table.text.push_str(strip_symbol_prefix(name));
                table.symbols.push((symbol.address(), start..table.text.len()));
            }
        }
        table.symbols.sort_unstable_by_key(|(address, name)| (*address, name.start));
        table
    }
}

impl LinkerNames for FileLinkerNames
{
    fn names_at(&self, address: u64) -> Vec<String>
    {
        let table = self.names.get_or_init(|| {
            let bytes = companion(&self.path, self.uuid, self.architecture);
            let Some(file) = bytes.as_deref().and_then(|bytes| object::File::parse(bytes).ok()) else {
                tracing::debug!(path = %self.path.display(), "no linker names: the file is gone or another build's");
                return NameTable::default();
            };
            NameTable::read(&file)
        });
        let first = table.symbols.partition_point(|&(at, _)| at < address);
        table.symbols[first..]
            .iter()
            .take_while(|&&(at, _)| at == address)
            .filter_map(|(_, name)| table.text.get(name.clone()).map(str::to_owned))
            .collect()
    }
}

impl CompanionSearch
{
    /// The linker's names in the companion at `path`.
    pub(crate) fn linker_names(&self, path: PathBuf) -> Option<Arc<dyn LinkerNames>>
    {
        Some(Arc::new(FileLinkerNames {
            path,
            uuid: self.uuid,
            architecture: self.architecture,
            names: OnceLock::new(),
        }))
    }
}

/// The linker's names in `file` itself, the image at `path` with DWARF of its own. `None`
/// without a UUID, which tells whether the file is still the same build.
pub(crate) fn embedded_linker_names(path: &Path, file: &object::File<'_>) -> Option<Arc<dyn LinkerNames>>
{
    Some(Arc::new(FileLinkerNames {
        path: path.to_path_buf(),
        uuid: file.mach_uuid().ok()??,
        architecture: file.architecture(),
        names: OnceLock::new(),
    }))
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
            let path = entry.path();
            if let Some(bytes) = companion(&path, uuid, architecture) {
                return Ok(Companion {
                    path,
                    bytes,
                    incomplete: None,
                });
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
                path: cache_path.clone(),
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
    Ok(Companion {
        path: cache_path.clone(),
        bytes,
        incomplete,
    })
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
mod tests;
