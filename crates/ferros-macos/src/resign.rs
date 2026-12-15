//! A debuggable copy of a program macOS will not let a debugger control (`ferros launch
//! --resign`, issue #1024).
//!
//! With System Integrity Protection on, `task_for_pid` is refused for a process whose code
//! signature uses the Hardened Runtime without `com.apple.security.get-task-allow`, and for
//! Apple platform binaries (`/bin/zsh`, `/bin/echo`), even to a debugger holding
//! `com.apple.security.cs.debugger` and even to root. No entitlement ferros can hold changes
//! that, so [`resigned_copy`] makes a copy that the kernel does let a debugger control:
//!
//! 1. The program is copied into a cache directory (see [`default_cache_directory`]); the
//!    original is only read. For a plain executable, a `<program>.dSYM` next to it is copied
//!    too, so the copy keeps its debug information (code signing does not change the image's
//!    UUID). A bundle's dSYM is not copied; its DWARF comes from the UUID-keyed cache or
//!    `dsymutil` as for any image without a companion.
//! 2. The copy loses any `com.apple.quarantine` attribute and is ad-hoc signed with only
//!    `com.apple.security.get-task-allow` (`codesign --force --sign - --entitlements`). The
//!    new signature has no Hardened Runtime flag, so library validation is off too, and none
//!    of the original's other entitlements: a program that needs a restricted entitlement
//!    (a `com.apple.private.*` one, an app group, a keychain group) may fail or lose that
//!    capability in the copy.
//!
//! An executable inside an app bundle (`X.app/Contents/MacOS/x`, or the `X.app` directory
//! itself) is copied with its whole bundle (`ditto`, which clones files on APFS), so it still
//! finds its frameworks and resources, and the bundle is signed without `--deep`: nested
//! frameworks and helpers keep their own signatures, and with library validation off the
//! re-signed main executable loads them. Helper executables a bundle starts keep their
//! original signatures, so they stay impossible to control.
//!
//! The cache is keyed by the program's canonical path and file identity (device, inode,
//! size, modification time), so a second launch of an unchanged program reuses its copy and
//! a rebuilt program gets a new one. For a bundle only the main executable's identity counts:
//! a bundle whose frameworks or resources changed while its main executable did not reuses
//! the older copy until the cache entry is removed. A copy is published by renaming a fully prepared
//! staging directory, so concurrent callers never see a half-signed copy. Old copies are not
//! removed; the cache lives under the per-user temporary directory by default.

use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// Entitlement that lets a debugger take a process's task port even under the Hardened
/// Runtime. It is the only entitlement a re-signed copy carries.
pub const GET_TASK_ALLOW_ENTITLEMENT: &str = "com.apple.security.get-task-allow";

/// Name of the directory under the temporary directory that holds re-signed copies.
const CACHE_NAME: &str = "ferros-resign";

/// Bumped when the layout or the signing of a copy changes, so older copies are not reused.
const FORMAT_VERSION: u32 = 1;

/// Marker written into a staging directory once its copy is signed.
const COMPLETE: &str = ".complete";

/// Staging directories older than this are left over from a killed run and are removed.
const STALE_STAGING: Duration = Duration::from_secs(60 * 60);

const ENTITLEMENTS_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.security.get-task-allow</key>
    <true/>
</dict>
</plist>
"#;

/// Where [`resigned_copy`] keeps copies when the caller has no other choice:
/// `ferros-resign` under the per-user temporary directory (`$TMPDIR`).
#[must_use]
pub fn default_cache_directory() -> PathBuf
{
    std::env::temp_dir().join(CACHE_NAME)
}

/// What is copied: one executable, or the app bundle that holds it.
#[derive(Debug, PartialEq, Eq)]
enum Source
{
    /// A plain executable file.
    File(PathBuf),
    /// The bundle directory and the main executable's path relative to it.
    Bundle
    {
        root: PathBuf, executable: PathBuf
    },
}

impl Source
{
    /// The executable that is launched.
    fn executable(&self) -> PathBuf
    {
        match self {
            Self::File(path) => path.clone(),
            Self::Bundle { root, executable } => root.join(executable),
        }
    }

    /// The file or directory that is copied and signed.
    fn copied(&self) -> &Path
    {
        match self {
            Self::File(path) => path,
            Self::Bundle { root, .. } => root,
        }
    }
}

/// A copy of `program` that a debugger may control, signed as the module docs describe, in
/// `cache_directory` (created when missing). Returns the copy's executable path; `program`
/// itself is never written to.
///
/// `program` may be an executable or an app bundle directory (`X.app`), whose main executable
/// (`CFBundleExecutable`) is returned.
///
/// # Errors
///
/// `program` does not exist or is a directory that is not a bundle, the copy cannot be made,
/// or `codesign` fails (its output is in the error).
pub fn resigned_copy(program: &Path, cache_directory: &Path) -> io::Result<PathBuf>
{
    let source = locate(program)?;
    let executable = source.executable();
    let metadata = fs::metadata(&executable).map_err(|error| with_path(&executable, error))?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a file", executable.display()),
        ));
    }

    fs::create_dir_all(cache_directory).map_err(|error| with_path(cache_directory, error))?;
    sweep_stale_staging(cache_directory);
    let published = cache_directory.join(cache_key(&executable, &metadata));
    let copy = copy_path(&published, &source)?;
    if published.join(COMPLETE).is_file() && copy.is_file() {
        return Ok(copy);
    }

    let staging = create_staging(cache_directory)?;
    let prepared = prepare(&staging, &source);
    if let Err(error) = prepared {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    if let Err(error) = fs::rename(&staging, &published) {
        if published.join(COMPLETE).is_file() {
            // Another caller published the same copy first.
            let _ = fs::remove_dir_all(&staging);
        } else {
            // An unfinished directory from a killed run is in the way: replace it.
            let _ = fs::remove_dir_all(&published);
            let retried = fs::rename(&staging, &published);
            if retried.is_err() && !published.join(COMPLETE).is_file() {
                let _ = fs::remove_dir_all(&staging);
                return Err(with_path(&published, error));
            }
            let _ = fs::remove_dir_all(&staging);
        }
    }
    Ok(copy)
}

/// Where the copy of `source`'s executable is inside a published directory `root`.
fn copy_path(root: &Path, source: &Source) -> io::Result<PathBuf>
{
    let name = file_name(source.copied())?;
    Ok(match source {
        Source::File(_) => root.join(name),
        Source::Bundle { executable, .. } => root.join(name).join(executable),
    })
}

/// Copy, clean and sign `source` into `staging`, then mark it complete.
fn prepare(staging: &Path, source: &Source) -> io::Result<()>
{
    let name = file_name(source.copied())?;
    let target = staging.join(name);
    match source {
        Source::File(path) => {
            fs::copy(path, &target).map_err(|error| with_path(path, error))?;
            let dsym = sibling_dsym(path);
            if dsym.is_dir() {
                let mut copied = target.as_os_str().to_os_string();
                copied.push(".dSYM");
                run("/usr/bin/ditto", &[dsym.as_os_str(), &copied])?;
            }
        }
        Source::Bundle { root, .. } => run("/usr/bin/ditto", &[root.as_os_str(), target.as_os_str()])?,
    }
    // Quarantine on a copy would make Gatekeeper judge a binary that is now only ad-hoc
    // signed; the original keeps its attribute. A missing attribute is not an error.
    let _ = Command::new("/usr/bin/xattr")
        .args(["-d", "-r", "com.apple.quarantine"])
        .arg(&target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let entitlements = staging.join(".entitlements.plist");
    fs::write(&entitlements, ENTITLEMENTS_PLIST).map_err(|error| with_path(&entitlements, error))?;
    run(
        "/usr/bin/codesign",
        &[
            OsStr::new("--force"),
            OsStr::new("--sign"),
            OsStr::new("-"),
            OsStr::new("--entitlements"),
            entitlements.as_os_str(),
            target.as_os_str(),
        ],
    )?;
    fs::write(staging.join(COMPLETE), b"").map_err(|error| with_path(staging, error))
}

/// `program` resolved to what is copied: an app bundle when it is one or lies in one's
/// `Contents/MacOS`, otherwise the file itself.
fn locate(program: &Path) -> io::Result<Source>
{
    let path = fs::canonicalize(program).map_err(|error| with_path(program, error))?;
    if path.is_dir() {
        let plist = path.join("Contents/Info.plist");
        if !plist.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a directory, not an executable or an app bundle", path.display()),
            ));
        }
        let name = bundle_executable(&plist)?;
        return Ok(Source::Bundle {
            root: path,
            executable: Path::new("Contents/MacOS").join(name),
        });
    }
    Ok(bundle_of(&path).unwrap_or(Source::File(path)))
}

/// The bundle whose `Contents/MacOS` holds `executable`, if any.
fn bundle_of(executable: &Path) -> Option<Source>
{
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let root = contents.parent()?;
    let is_bundle = macos.file_name() == Some(OsStr::new("MacOS"))
        && contents.file_name() == Some(OsStr::new("Contents"))
        && contents.join("Info.plist").is_file();
    if !is_bundle {
        return None;
    }
    Some(Source::Bundle {
        root: root.to_path_buf(),
        executable: executable.strip_prefix(root).ok()?.to_path_buf(),
    })
}

/// `CFBundleExecutable` from a bundle's `Info.plist`, read with `plutil` (binary or XML).
fn bundle_executable(plist: &Path) -> io::Result<String>
{
    let output = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleExecutable", "raw", "-o", "-"])
        .arg(plist)
        .stdin(Stdio::null())
        .output()?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || name.is_empty() || name.contains('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} names no CFBundleExecutable", plist.display()),
        ));
    }
    Ok(name)
}

/// `<path>.dSYM`.
fn sibling_dsym(path: &Path) -> PathBuf
{
    let mut dsym = path.as_os_str().to_os_string();
    dsym.push(".dSYM");
    PathBuf::from(dsym)
}

/// The cache entry name for `executable`: a hash of its canonical path and file identity.
///
/// The hash is 64-bit FNV-1a over a fixed little-endian encoding, so the same program maps
/// to the same entry in every ferros build (unlike `std`'s `DefaultHasher`, whose output
/// may change between Rust releases). [`FORMAT_VERSION`] is part of the input.
fn cache_key(executable: &Path, metadata: &fs::Metadata) -> String
{
    let mut hash = Fnv1a::default();
    hash.write(&FORMAT_VERSION.to_le_bytes());
    let path = executable.as_os_str().as_encoded_bytes();
    // Length first, so the path's end is unambiguous.
    hash.write(&(path.len() as u64).to_le_bytes());
    hash.write(path);
    hash.write(&metadata.dev().to_le_bytes());
    hash.write(&metadata.ino().to_le_bytes());
    hash.write(&metadata.size().to_le_bytes());
    hash.write(&metadata.mtime().to_le_bytes());
    hash.write(&metadata.mtime_nsec().to_le_bytes());
    format!("{:016x}", hash.0)
}

/// 64-bit FNV-1a (<http://www.isthe.com/chongo/tech/comp/fnv/>): a fixed, documented hash.
struct Fnv1a(u64);

impl Default for Fnv1a
{
    fn default() -> Self
    {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv1a
{
    fn write(&mut self, bytes: &[u8])
    {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// A new, empty `.staging-*` directory in `cache_directory`.
fn create_staging(cache_directory: &Path) -> io::Result<PathBuf>
{
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let count = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = cache_directory.join(format!(".staging-{}-{count}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(with_path(&path, error)),
        }
    }
}

/// Remove staging directories a killed run left behind.
fn sweep_stale_staging(cache_directory: &Path)
{
    let Ok(entries) = fs::read_dir(cache_directory) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with(".staging-")
            && entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| now.duration_since(modified).is_ok_and(|age| age > STALE_STAGING));
        if stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn file_name(path: &Path) -> io::Result<&OsStr>
{
    path.file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{} has no file name", path.display())))
}

/// Run `program` with `args`; a failure is an error carrying its output.
fn run(program: &str, args: &[&OsStr]) -> io::Result<()>
{
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| io::Error::new(error.kind(), format!("cannot run {program}: {error}")))?;
    if output.status.success() {
        return Ok(());
    }
    let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if detail.is_empty() {
        detail = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    }
    let tool = Path::new(program)
        .file_name()
        .map_or_else(|| program.into(), OsStr::to_string_lossy);
    Err(io::Error::other(format!("{tool} failed ({}): {detail}", output.status)))
}

fn with_path(path: &Path, error: io::Error) -> io::Error
{
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn scratch(name: &str) -> PathBuf
    {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ferros-resign-unit-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch directory");
        fs::canonicalize(&dir).expect("canonical scratch")
    }

    #[test]
    fn an_executable_in_contents_macos_is_copied_with_its_bundle()
    {
        let dir = scratch("bundle");
        let macos = dir.join("Thing.app/Contents/MacOS");
        fs::create_dir_all(&macos).expect("bundle");
        fs::write(dir.join("Thing.app/Contents/Info.plist"), "").expect("plist");
        fs::write(macos.join("thing"), "").expect("executable");

        let source = locate(&macos.join("thing")).expect("locate");
        assert_eq!(
            source,
            Source::Bundle {
                root: dir.join("Thing.app"),
                executable: PathBuf::from("Contents/MacOS/thing"),
            }
        );
        assert_eq!(
            copy_path(Path::new("/cache/key"), &source).expect("copy path"),
            Path::new("/cache/key/Thing.app/Contents/MacOS/thing")
        );

        fs::write(dir.join("plain"), "").expect("plain");
        assert_eq!(locate(&dir.join("plain")).expect("locate"), Source::File(dir.join("plain")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_that_is_not_a_bundle_is_refused()
    {
        let dir = scratch("dir");
        let error = locate(&dir).expect_err("a plain directory");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("not an executable or an app bundle"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// An unfinished cache entry a killed run left behind is replaced, not reported.
    #[test]
    fn an_unfinished_cache_entry_is_replaced()
    {
        let dir = scratch("unfinished");
        let program = dir.join("true");
        fs::copy("/usr/bin/true", &program).expect("copy /usr/bin/true");
        let cache = dir.join("cache");
        let key = cache_key(&program, &fs::metadata(&program).expect("metadata"));
        let leftover = cache.join(&key);
        fs::create_dir_all(&leftover).expect("leftover entry");
        fs::write(leftover.join("junk"), "").expect("junk");

        let copy = resigned_copy(&program, &cache).expect("re-signed copy");
        assert_eq!(copy, leftover.join("true"));
        assert!(copy.is_file());
        assert!(leftover.join(COMPLETE).is_file());
        assert!(!leftover.join("junk").exists());
        // A second call reuses the published entry.
        assert_eq!(resigned_copy(&program, &cache).expect("reuse"), copy);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The published FNV-1a 64 test vectors: the key is the same in every build.
    #[test]
    fn fnv1a_matches_its_reference_values()
    {
        let digest = |bytes: &[u8]| {
            let mut hash = Fnv1a::default();
            hash.write(bytes);
            hash.0
        };
        assert_eq!(digest(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(digest(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(digest(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn the_cache_key_changes_with_the_file()
    {
        let dir = scratch("key");
        let file = dir.join("program");
        fs::write(&file, "one").expect("write");
        let first = cache_key(&file, &fs::metadata(&file).expect("metadata"));
        assert_eq!(first, cache_key(&file, &fs::metadata(&file).expect("metadata")));
        fs::write(&file, "longer").expect("rewrite");
        assert_ne!(first, cache_key(&file, &fs::metadata(&file).expect("metadata")));
        let _ = fs::remove_dir_all(&dir);
    }
}
