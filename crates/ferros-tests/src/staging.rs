//! Stable copies of fixture executables and their dSYMs (issue #84).
//!
//! Every Cargo command, even one with nothing to rebuild, removes and recreates each uplifted
//! `target/debug/ferros-fixture-*` file and its `.dSYM` link. A test that reads or launches the
//! uplifted path while another Cargo command runs can find it missing. So each test process
//! stages a fixture once into Cargo's per-target temporary directory, which Cargo never
//! rewrites, and uses that copy for the rest of the run.
//!
//! A copy lives in `<root>/ferros-fixtures/<binary>-<Mach-O UUID>-<DWARF hash>/`, next to
//! its dSYM under the original file name. Line-only rebuilds can keep the executable
//! UUID, so the DWARF content also identifies the build. Identical builds share a copy.
//!
//! Across test processes (such as nextest running each test in its own process), staging
//! avoids redundant copies via two fast paths before falling back to copy-then-publish:
//! 1. A per-fixture stat stamp (`.stamp-<binary>`) keyed on `(dev, ino, size, mtime)` of the
//!    built executable and its DWARF member returns the already-published copy without
//!    reading or copying either file.
//! 2. When the stamp is absent or stale, deriving `(UUID, DWARF hash)` from the built files
//!    returns an already-published copy without creating a staging directory or copying.
//! 3. Otherwise a private staging directory is populated, verified for a matching executable
//!    and DWARF UUID, and published by `fs::rename`. If `published` is a leftover non-empty
//!    partial directory missing its executable (for example after CI cache pruning), it is
//!    moved aside, removed, and the publish is retried once. Copies are removed by
//!    `cargo clean`.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use std::{fs, io, process, thread};

use object::Object;

/// How long a fixture may stay missing (or its dSYM from another build) before staging
/// fails. Cargo replaces the uplifted file within milliseconds; only a missing or
/// rebuilding fixture takes longer.
const MISSING_WAIT: Duration = Duration::from_secs(10);
const RETRY_INTERVAL: Duration = Duration::from_millis(10);

#[cfg(test)]
static COPY_COUNT: AtomicU64 = AtomicU64::new(0);

/// Returns the stable copy of `built` under `root`, making it on the first call for
/// `(built, root)` in this process.
///
/// # Panics
///
/// Panics when the copy cannot be made: `built` stays missing for [`MISSING_WAIT`], is not
/// a Mach-O file with a UUID, has no dSYM from the same build, or a file system operation
/// fails.
pub(crate) fn staged(built: &Path, root: &Path) -> PathBuf
{
    static STAGED: OnceLock<Mutex<HashMap<(PathBuf, PathBuf), PathBuf>>> = OnceLock::new();

    let key = (built.to_path_buf(), root.to_path_buf());
    let mut staged = STAGED
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(path) = staged.get(&key) {
        return path.clone();
    }
    let path =
        stage(built, root).unwrap_or_else(|error| panic!("stage a stable copy of fixture {}: {error}", built.display()));
    staged.insert(key, path.clone());
    path
}

/// Why one staging attempt did not produce a copy.
enum Failure
{
    /// The uplifted files are being replaced; a later attempt can succeed.
    Transient(String),
    /// Retrying cannot help.
    Fatal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp
{
    dev: u64,
    ino: u64,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
}

impl FileStamp
{
    fn from_path(path: &Path) -> io::Result<Self>
    {
        let meta = fs::metadata(path)?;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        })
    }

    fn write_line(self, text: &mut String)
    {
        let _ = write!(text, "{} {}", self.dev, self.ino);
        let _ = write!(text, " {} {}", self.size, self.mtime_sec);
        let _ = writeln!(text, " {}", self.mtime_nsec);
    }

    fn decode(line: &str) -> Option<Self>
    {
        let mut parts = line.split_ascii_whitespace();
        let stamp = Self {
            dev: parts.next()?.parse().ok()?,
            ino: parts.next()?.parse().ok()?,
            size: parts.next()?.parse().ok()?,
            mtime_sec: parts.next()?.parse().ok()?,
            mtime_nsec: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(stamp)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct StampRecord
{
    exe: FileStamp,
    dwarf: FileStamp,
    dwarf_name: String,
    published_name: String,
}

impl StampRecord
{
    fn encode(&self) -> String
    {
        let mut text = String::new();
        let _ = writeln!(text, "v1");
        self.exe.write_line(&mut text);
        self.dwarf.write_line(&mut text);
        let _ = writeln!(text, "{}", self.dwarf_name);
        let _ = writeln!(text, "{}", self.published_name);
        text
    }

    fn decode(text: &str) -> Option<Self>
    {
        let mut lines = text.lines();
        if lines.next()? != "v1" {
            return None;
        }
        let exe = FileStamp::decode(lines.next()?)?;
        let dwarf = FileStamp::decode(lines.next()?)?;
        let dwarf_name = lines.next()?;
        let published_name = lines.next()?;
        if lines.next().is_some() || !is_single_component(dwarf_name) || !is_single_component(published_name) {
            return None;
        }
        Some(Self {
            exe,
            dwarf,
            dwarf_name: dwarf_name.to_owned(),
            published_name: published_name.to_owned(),
        })
    }
}

fn is_single_component(name: &str) -> bool
{
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

struct DwarfFingerprint
{
    member_name: OsString,
    hash: u64,
    stamp: Option<FileStamp>,
}

fn stage(built: &Path, root: &Path) -> Result<PathBuf, String>
{
    let file_name = built
        .file_name()
        .ok_or_else(|| format!("{} has no file name", built.display()))?;
    let directory = root.join("ferros-fixtures");
    fs::create_dir_all(&directory).map_err(|error| format!("create {}: {error}", directory.display()))?;
    // Loader-reported image paths are compared with `Fixture::path`, so use no symlinks.
    let directory = fs::canonicalize(&directory).map_err(|error| format!("resolve {}: {error}", directory.display()))?;

    let deadline = Instant::now() + MISSING_WAIT;
    loop {
        match attempt(built, file_name, &directory) {
            Ok(path) => return Ok(path),
            Err(Failure::Fatal(error)) => return Err(error),
            Err(Failure::Transient(error)) if Instant::now() >= deadline => {
                return Err(format!("{error} (still after {MISSING_WAIT:?})"));
            }
            Err(Failure::Transient(_)) => thread::sleep(RETRY_INTERVAL),
        }
    }
}

fn attempt(built: &Path, file_name: &OsStr, directory: &Path) -> Result<PathBuf, Failure>
{
    let built_dsym = with_suffix(built, ".dSYM");

    if let Some(published) = fast_path_stamp(built, &built_dsym, file_name, directory)? {
        return Ok(published);
    }

    if let Some(published) = fast_path_content(built, &built_dsym, file_name, directory)? {
        return Ok(published);
    }

    publish_from_staging(built, &built_dsym, file_name, directory)
}

/// Fast path 1: validate the cached `(dev, ino, size, mtime)` stamp against the built
/// executable and its DWARF member. Performs no file reads of the fixture and no copies.
fn fast_path_stamp(built: &Path, built_dsym: &Path, file_name: &OsStr, directory: &Path)
-> Result<Option<PathBuf>, Failure>
{
    let exe_stamp = FileStamp::from_path(built).map_err(|error| io_failure("inspect", built, &error))?;
    let Ok(text) = fs::read_to_string(stamp_path(directory, file_name)) else {
        return Ok(None);
    };
    let Some(record) = StampRecord::decode(&text) else {
        return Ok(None);
    };
    if record.exe != exe_stamp {
        return Ok(None);
    }
    let dwarf_path = built_dsym.join("Contents/Resources/DWARF").join(&record.dwarf_name);
    let Ok(dwarf_stamp) = FileStamp::from_path(&dwarf_path) else {
        return Ok(None);
    };
    if record.dwarf != dwarf_stamp {
        return Ok(None);
    }
    let published = directory.join(&record.published_name);
    if is_published(&published, file_name) {
        return Ok(Some(published.join(file_name)));
    }
    Ok(None)
}

/// Fast path 2: derive `(uuid, dwarf_hash)` directly from the built executable and DWARF
/// member and reuse an already-published copy without creating a staging directory.
fn fast_path_content(
    built: &Path,
    built_dsym: &Path,
    file_name: &OsStr,
    directory: &Path,
) -> Result<Option<PathBuf>, Failure>
{
    let exe_before = FileStamp::from_path(built).ok();
    let bytes = fs::read(built).map_err(|error| io_failure("read", built, &error))?;
    let Ok(uuid) = mach_uuid(&bytes) else {
        // Fall through to the slow path: if the file was half-written it will be retried or
        // reported as fatal there.
        return Ok(None);
    };
    let Some(dwarf) = dwarf_fingerprint(built_dsym, uuid)? else {
        return Err(Failure::Transient(format!(
            "{} has no DWARF member for UUID {}",
            built_dsym.display(),
            hex(uuid)
        )));
    };
    let published_name = published_dir_name(file_name, uuid, dwarf.hash);
    let published = directory.join(&published_name);
    if !is_published(&published, file_name) {
        return Ok(None);
    }

    // Best-effort stamp update when the built files did not change during the read.
    if let (Some(exe_stamp), Some(dwarf_stamp)) = (exe_before, dwarf.stamp) {
        let dwarf_path = built_dsym.join("Contents/Resources/DWARF").join(&dwarf.member_name);
        if FileStamp::from_path(built).ok() == Some(exe_stamp) && FileStamp::from_path(&dwarf_path).ok() == Some(dwarf_stamp)
        {
            record_stamp(
                directory,
                file_name,
                exe_stamp,
                dwarf_stamp,
                &dwarf.member_name,
                &published_name,
            );
        }
    }

    Ok(Some(published.join(file_name)))
}

/// Slow path: copy the built executable and `.dSYM` into a private staging directory, verify
/// their UUIDs match, and publish atomically (evicting a leftover partial directory once if
/// needed).
fn publish_from_staging(built: &Path, built_dsym: &Path, file_name: &OsStr, directory: &Path) -> Result<PathBuf, Failure>
{
    #[cfg(test)]
    COPY_COUNT.fetch_add(1, Ordering::Relaxed);

    let exe_before = FileStamp::from_path(built).ok();
    let dwarf_stamps_before = snapshot_dwarf_stamps(built_dsym);

    let staging = Staging::create(directory)?;
    let executable = staging.0.join(file_name);
    fs::copy(built, &executable).map_err(|error| io_failure("copy", built, &error))?;
    let bytes = fs::read(&executable).map_err(|error| io_failure("read", &executable, &error))?;
    let uuid = mach_uuid(&bytes).map_err(|error| Failure::Fatal(format!("{}: {error}", built.display())))?;
    let staged_dsym = with_suffix(&executable, ".dSYM");
    copy_tree(built_dsym, &staged_dsym)?;
    let Some(dwarf) = dwarf_fingerprint(&staged_dsym, uuid)? else {
        // Cargo rebuilt the fixture between the two copies.
        return Err(Failure::Transient(format!(
            "{} has no DWARF member for UUID {}",
            built_dsym.display(),
            hex(uuid)
        )));
    };
    let published_name = published_dir_name(file_name, uuid, dwarf.hash);
    let published = directory.join(&published_name);
    if !is_published(&published, file_name) {
        match fs::rename(&staging.0, &published) {
            Ok(()) => staging.disarm(),
            // Another test process published the same build first; its copy is identical.
            Err(_) if is_published(&published, file_name) => {}
            Err(error) if is_dir_not_empty(&error) && !is_published(&published, file_name) => {
                // `published` is a leftover non-empty directory missing its executable (for
                // example after CI rust-cache pruning). Move it aside, remove it, and retry
                // publishing once.
                evict_partial(directory, &published, file_name)?;
                match fs::rename(&staging.0, &published) {
                    Ok(()) => staging.disarm(),
                    Err(_) if is_published(&published, file_name) => {}
                    Err(error) => return Err(io_failure("publish", &published, &error)),
                }
            }
            Err(error) => return Err(io_failure("publish", &published, &error)),
        }
    }

    // Write the stat stamp only if the built files were unchanged across the copy.
    if let (Some(exe_stamp), Some(dwarf_stamp)) = (exe_before, dwarf_stamps_before.get(&dwarf.member_name).copied()) {
        let dwarf_path = built_dsym.join("Contents/Resources/DWARF").join(&dwarf.member_name);
        if FileStamp::from_path(built).ok() == Some(exe_stamp) && FileStamp::from_path(&dwarf_path).ok() == Some(dwarf_stamp)
        {
            record_stamp(
                directory,
                file_name,
                exe_stamp,
                dwarf_stamp,
                &dwarf.member_name,
                &published_name,
            );
        }
    }

    Ok(published.join(file_name))
}

fn is_published(published: &Path, file_name: &OsStr) -> bool
{
    let executable = published.join(file_name);
    executable.is_file() && with_suffix(&executable, ".dSYM").join("Contents/Resources/DWARF").is_dir()
}

fn is_dir_not_empty(error: &io::Error) -> bool
{
    matches!(error.kind(), ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists)
}

fn evict_partial(directory: &Path, published: &Path, file_name: &OsStr) -> Result<(), Failure>
{
    if is_published(published, file_name) {
        return Ok(());
    }
    let stale = unique_temp_path(directory, ".stale");
    match fs::rename(published, &stale) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&stale);
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_failure("evict partial", published, &error)),
    }
}

fn published_dir_name(file_name: &OsStr, uuid: [u8; 16], dwarf_hash: u64) -> OsString
{
    let mut name = file_name.to_os_string();
    name.push(format!("-{}-{dwarf_hash:016x}", hex(uuid)));
    name
}

fn stamp_path(directory: &Path, file_name: &OsStr) -> PathBuf
{
    let mut name = OsString::from(".stamp-");
    name.push(file_name);
    directory.join(name)
}

fn record_stamp(
    directory: &Path,
    file_name: &OsStr,
    exe: FileStamp,
    dwarf: FileStamp,
    dwarf_name: &OsStr,
    published_name: &OsStr,
)
{
    let (Some(dwarf_name), Some(published_name)) = (dwarf_name.to_str(), published_name.to_str()) else {
        return;
    };
    if !is_single_component(dwarf_name) || !is_single_component(published_name) {
        return;
    }
    let record = StampRecord {
        exe,
        dwarf,
        dwarf_name: dwarf_name.to_owned(),
        published_name: published_name.to_owned(),
    };
    let tmp = unique_temp_path(directory, ".stamp-tmp");
    if fs::write(&tmp, record.encode()).is_ok() {
        if fs::rename(&tmp, stamp_path(directory, file_name)).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

fn snapshot_dwarf_stamps(dsym: &Path) -> HashMap<OsString, FileStamp>
{
    let mut stamps = HashMap::new();
    let members = dsym.join("Contents/Resources/DWARF");
    let Ok(entries) = fs::read_dir(members) else {
        return stamps;
    };
    for entry in entries.flatten() {
        if let Ok(stamp) = FileStamp::from_path(&entry.path()) {
            stamps.insert(entry.file_name(), stamp);
        }
    }
    stamps
}

fn unique_temp_path(directory: &Path, prefix: &str) -> PathBuf
{
    static NEXT: AtomicU64 = AtomicU64::new(0);
    directory.join(format!("{prefix}-{}-{}", process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// A private directory that is removed unless it was published.
struct Staging(PathBuf);

impl Staging
{
    fn create(directory: &Path) -> Result<Self, Failure>
    {
        loop {
            let path = unique_temp_path(directory, ".staging");
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(Failure::Fatal(format!("create {}: {error}", path.display()))),
            }
        }
    }

    #[allow(clippy::mem_forget, reason = "disarming skips the cleanup `Drop` would run")]
    fn disarm(self)
    {
        std::mem::forget(self);
    }
}

impl Drop for Staging
{
    fn drop(&mut self)
    {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A missing source is Cargo replacing it; anything else is fatal.
fn io_failure(action: &str, path: &Path, error: &io::Error) -> Failure
{
    let message = format!("{action} {}: {error}", path.display());
    if error.kind() == ErrorKind::NotFound {
        Failure::Transient(message)
    } else {
        Failure::Fatal(message)
    }
}

/// Copies the directory `source` (following symlinks, as the uplifted `.dSYM` is one).
fn copy_tree(source: &Path, destination: &Path) -> Result<(), Failure>
{
    fs::create_dir(destination).map_err(|error| io_failure("create", destination, &error))?;
    let entries = fs::read_dir(source).map_err(|error| io_failure("list", source, &error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_failure("list", source, &error))?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let metadata = fs::metadata(&from).map_err(|error| io_failure("inspect", &from, &error))?;
        if metadata.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|error| io_failure("copy", &from, &error))?;
        }
    }
    Ok(())
}

fn dwarf_fingerprint(dsym: &Path, uuid: [u8; 16]) -> Result<Option<DwarfFingerprint>, Failure>
{
    let members = dsym.join("Contents/Resources/DWARF");
    let entries = fs::read_dir(&members).map_err(|error| io_failure("list", &members, &error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_failure("list", &members, &error))?;
        let path = entry.path();
        let stamp = FileStamp::from_path(&path).ok();
        let bytes = fs::read(&path).map_err(|error| io_failure("read", &path, &error))?;
        if mach_uuid(&bytes).is_ok_and(|member| member == uuid) {
            let mut hash = DefaultHasher::new();
            bytes.hash(&mut hash);
            return Ok(Some(DwarfFingerprint {
                member_name: entry.file_name(),
                hash: hash.finish(),
                stamp,
            }));
        }
    }
    Ok(None)
}

fn mach_uuid(bytes: &[u8]) -> Result<[u8; 16], String>
{
    let file = object::File::parse(bytes).map_err(|error| format!("parse: {error}"))?;
    file.mach_uuid()
        .map_err(|error| format!("read UUID: {error}"))?
        .ok_or_else(|| "no Mach-O UUID".to_owned())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf
{
    let mut path = path.as_os_str().to_os_string();
    path.push(suffix);
    PathBuf::from(path)
}

fn hex(bytes: [u8; 16]) -> String
{
    bytes.iter().fold(String::with_capacity(32), |mut text, byte| {
        write!(text, "{byte:02x}").expect("write to a String");
        text
    })
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn stamp_record_round_trips_and_rejects_traversal()
    {
        let record = StampRecord {
            exe: FileStamp {
                dev: 1,
                ino: 2,
                size: 3,
                mtime_sec: 4,
                mtime_nsec: 5,
            },
            dwarf: FileStamp {
                dev: 6,
                ino: 7,
                size: 8,
                mtime_sec: 9,
                mtime_nsec: 10,
            },
            dwarf_name: "ferros-fixture-hello".to_owned(),
            published_name: "ferros-fixture-hello-deadbeef-0123456789abcdef".to_owned(),
        };
        assert_eq!(StampRecord::decode(&record.encode()), Some(record));

        let bad = "v1\n1 2 3 4 5\n6 7 8 9 10\n../evil\npublished\n";
        assert_eq!(StampRecord::decode(bad), None);
    }

    #[test]
    fn second_stage_call_performs_no_file_copy()
    {
        // Build a tiny valid Mach-O with a LC_UUID load command so we can exercise `stage`
        // directly (bypassing the in-process `STAGED` cache) and assert via `COPY_COUNT`.
        let macho = minimal_macho_with_uuid([0x11; 16]);
        let scratch = crate::scratch::create_dir("ferros-staging-unit");
        let built = scratch.join("built");
        let root = scratch.join("tmp");
        let dwarf_dir = built.join("fake-fixture.dSYM/Contents/Resources/DWARF");
        fs::create_dir_all(&dwarf_dir).expect("create fake dSYM");
        let exe = built.join("fake-fixture");
        fs::write(&exe, &macho).expect("write fake executable");
        fs::write(dwarf_dir.join("fake-fixture"), &macho).expect("write fake DWARF");

        let before = COPY_COUNT.load(Ordering::Relaxed);
        let first = stage(&exe, &root).expect("first stage");
        let after_first = COPY_COUNT.load(Ordering::Relaxed);
        assert_eq!(after_first - before, 1, "first stage must copy once");

        let second = stage(&exe, &root).expect("second stage (stamp fast path)");
        let after_second = COPY_COUNT.load(Ordering::Relaxed);
        assert_eq!(second, first);
        assert_eq!(after_second - after_first, 0, "second stage must not copy");

        // Remove the stamp file so the third call exercises the content-identity fast path.
        fs::remove_file(root.join("ferros-fixtures/.stamp-fake-fixture")).expect("remove stamp");
        let third = stage(&exe, &root).expect("third stage (content fast path)");
        let after_third = COPY_COUNT.load(Ordering::Relaxed);
        assert_eq!(third, first);
        assert_eq!(after_third - after_second, 0, "content fast path must not copy");

        let _ = fs::remove_dir_all(&scratch);
    }

    /// Constructs a minimal 64-bit little-endian Mach-O header with a single `LC_UUID`
    /// load command (56 bytes total), accepted by `object::File::parse`.
    fn minimal_macho_with_uuid(uuid: [u8; 16]) -> Vec<u8>
    {
        let mut buf = Vec::with_capacity(56);
        // mach_header_64 (32 bytes)
        buf.extend_from_slice(&0xfeed_facf_u32.to_le_bytes()); // MH_MAGIC_64
        buf.extend_from_slice(&0x0100_000c_u32.to_le_bytes()); // CPU_TYPE_ARM64
        buf.extend_from_slice(&0_u32.to_le_bytes()); // CPU_SUBTYPE_ARM64_ALL
        buf.extend_from_slice(&2_u32.to_le_bytes()); // MH_EXECUTE
        buf.extend_from_slice(&1_u32.to_le_bytes()); // ncmds = 1
        buf.extend_from_slice(&24_u32.to_le_bytes()); // sizeofcmds = 24
        buf.extend_from_slice(&0_u32.to_le_bytes()); // flags
        buf.extend_from_slice(&0_u32.to_le_bytes()); // reserved
        // uuid_command (24 bytes)
        buf.extend_from_slice(&0x1b_u32.to_le_bytes()); // LC_UUID
        buf.extend_from_slice(&24_u32.to_le_bytes()); // cmdsize
        buf.extend_from_slice(&uuid);
        buf
    }
}
