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
//! 2. The copy loses any `com.apple.quarantine` attribute. An arm64e slice is rewritten to
//!    plain arm64, or dropped when the file already contains an arm64 slice. Apple system
//!    binaries are arm64e, and AMFI kills an ad-hoc-signed arm64e image on Apple Silicon, so
//!    the process is gone before `task_for_pid`. Loaded as arm64, those
//!    pointer-authentication instructions are no-ops. The copy is then ad-hoc signed with
//!    only `com.apple.security.get-task-allow` (`codesign --force --sign - --entitlements`).
//!    The new signature has no Hardened Runtime flag, so library validation is off too, and
//!    none of the original's other entitlements: a program that needs a restricted
//!    entitlement (a `com.apple.private.*` one, an app group, a keychain group) may fail or
//!    lose that capability in the copy.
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
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use std::{fs, io};

use crate::macho::MH_MAGIC_64;

/// Entitlement that lets a debugger take a process's task port even under the Hardened
/// Runtime. It is the only entitlement a re-signed copy carries.
pub const GET_TASK_ALLOW_ENTITLEMENT: &str = "com.apple.security.get-task-allow";

/// Name of the directory under the temporary directory that holds re-signed copies.
const CACHE_NAME: &str = "ferros-resign";

/// Bumped when the layout or the signing of a copy changes, so older copies are not reused.
///
/// Version 2 rewrites an arm64e slice to arm64 before signing.
const FORMAT_VERSION: u32 = 2;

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
/// an arm64e slice is not a 64-bit Mach-O, or `codesign` fails (its output is in the error).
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

    match source {
        Source::File(_) => demote_arm64e(&target)?,
        Source::Bundle { executable, .. } => demote_arm64e(&target.join(executable))?,
    }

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

/// `CPU_TYPE_ARM64` (`CPU_TYPE_ARM | CPU_ARCH_ABI64`).
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
/// `CPU_SUBTYPE_ARM64E`, ignoring the capability bits in [`CPU_SUBTYPE_MASK`].
const CPU_SUBTYPE_ARM64E: u32 = 2;
/// High byte of a CPU subtype (`CPU_SUBTYPE_MASK`), including the pointer-authentication bit.
const CPU_SUBTYPE_MASK: u32 = 0xff00_0000;
/// `CPU_SUBTYPE_PTRAUTH_ABI`: the image uses pointer authentication.
const CPU_SUBTYPE_PTRAUTH_ABI: u32 = 0x8000_0000;
/// `FAT_MAGIC`, stored big-endian.
const FAT_MAGIC: u32 = 0xcafe_babe;
/// `FAT_MAGIC_64`, stored big-endian.
const FAT_MAGIC_64: u32 = 0xcafe_babf;
/// `fat_arch` (32-bit universal header) is 20 bytes.
const FAT_ARCH_SIZE: usize = 20;
/// `fat_arch_64` is 32 bytes.
const FAT_ARCH_64_SIZE: usize = 32;
/// More slices than this is not a Mach-O this rewriter will edit.
const MAX_FAT_ARCH: u32 = 16;

/// Rewrite arm64e slices of `path` so an ad-hoc signature can run on Apple Silicon.
///
/// A system binary is arm64e. Replacing its signature with an ad-hoc one makes AMFI kill
/// the process on the way up, and `task_for_pid` then fails with `KERN_FAILURE` while the
/// pid still exists. Pointer-authentication instructions are no-ops when the same bytes
/// are loaded as arm64, so the slice's CPU subtype becomes `CPU_SUBTYPE_ARM64_ALL` (0).
/// When the file already has an arm64 slice, the arm64e slice is dropped from the fat
/// header instead, which leaves a single arm64 image for the kernel to choose.
fn demote_arm64e(path: &Path) -> io::Result<()>
{
    let mut bytes = fs::read(path).map_err(|error| with_path(path, error))?;
    let changed = demote_arm64e_image(&mut bytes).map_err(|error| with_path(path, error))?;
    if !changed {
        return Ok(());
    }
    // A dropped slice at the end of the file would be bytes no header describes, and
    // `codesign` fails strict validation on them.
    let end = slices_end(&bytes).map_err(|error| with_path(path, error))?;
    bytes.truncate(end);
    // A copy of `/bin/echo` keeps mode 0555. `codesign` replaces the inode, but this
    // rewrite needs a writable file. Add owner write and leave the other bits as copied.
    let mut permissions = fs::metadata(path).map_err(|error| with_path(path, error))?.permissions();
    permissions.set_mode(permissions.mode() | 0o200);
    fs::set_permissions(path, permissions).map_err(|error| with_path(path, error))?;
    fs::write(path, bytes).map_err(|error| with_path(path, error))
}

/// The byte rewrite behind [`demote_arm64e`]. `Ok(false)` is a file this does not change
/// (not a Mach-O, or no arm64e slice).
fn demote_arm64e_image(bytes: &mut [u8]) -> io::Result<bool>
{
    if bytes.len() < 4 {
        return Ok(false);
    }
    if read_word(bytes, 0, false)? == MH_MAGIC_64 {
        return demote_mach_header(bytes, 0);
    }
    let magic = read_word(bytes, 0, true)?;
    if magic == FAT_MAGIC {
        return demote_fat(bytes, false);
    }
    if magic == FAT_MAGIC_64 {
        return demote_fat(bytes, true);
    }
    Ok(false)
}

fn demote_fat(bytes: &mut [u8], wide: bool) -> io::Result<bool>
{
    let arch_size = if wide { FAT_ARCH_64_SIZE } else { FAT_ARCH_SIZE };
    let count = read_word(bytes, 4, true)?;
    if count == 0 || count > MAX_FAT_ARCH {
        return Err(image_error("universal binary has an implausible number of slices"));
    }
    let Ok(count) = usize::try_from(count) else {
        return Err(image_error("universal binary has an implausible number of slices"));
    };
    let table = 8 + count * arch_size;
    if table > bytes.len() {
        return Err(image_error("truncated Mach-O"));
    }

    let mut arm64e = Vec::new();
    let mut plain_arm64 = false;
    for index in 0..count {
        let at = 8 + index * arch_size;
        let cpu = read_word(bytes, at, true)?;
        let subtype = read_word(bytes, at + 4, true)?;
        if is_arm64e(cpu, subtype) {
            arm64e.push(index);
        } else if cpu == CPU_TYPE_ARM64 {
            plain_arm64 = true;
        }
    }
    if arm64e.is_empty() {
        return Ok(false);
    }
    if plain_arm64 {
        drop_fat_arches(bytes, arch_size, count, &arm64e)?;
        return Ok(true);
    }

    // One arm64 slice. Further arm64e slices would become a second arm64 slice, which
    // `codesign` rejects, so they are removed after the first is rewritten.
    let first = arm64e[0];
    rewrite_fat_slice(bytes, 8 + first * arch_size, wide, table)?;
    if arm64e.len() > 1 {
        drop_fat_arches(bytes, arch_size, count, &arm64e[1..])?;
    }
    Ok(true)
}

/// Set this fat entry's subtype to arm64 and the same field in its Mach-O header.
fn rewrite_fat_slice(bytes: &mut [u8], at: usize, wide: bool, table_end: usize) -> io::Result<()>
{
    let offset = if wide {
        read_be_u64(bytes, at + 8)?
    } else {
        u64::from(read_word(bytes, at + 8, true)?)
    };
    let slice = usize::try_from(offset).map_err(|_| image_error("slice offset does not fit"))?;
    if slice < table_end {
        return Err(image_error("slice overlaps the universal header"));
    }
    write_word(bytes, at + 4, 0, true)?;
    if !demote_mach_header(bytes, slice)? {
        return Err(image_error("arm64e slice is not an arm64e Mach-O"));
    }
    Ok(())
}

/// Remove `drop` from the fat-arch table. Slice bytes stay in the file; nothing in the
/// header points at an arm64e slice afterwards.
fn drop_fat_arches(bytes: &mut [u8], arch_size: usize, count: usize, drop: &[usize]) -> io::Result<()>
{
    let mut kept = Vec::new();
    for index in 0..count {
        if drop.contains(&index) {
            continue;
        }
        let start = 8 + index * arch_size;
        let arch = bytes
            .get(start..start + arch_size)
            .ok_or_else(|| image_error("truncated Mach-O"))?;
        kept.extend_from_slice(arch);
    }
    if kept.is_empty() {
        return Err(image_error("removing arm64e would leave no slice"));
    }
    let table_end = 8 + count * arch_size;
    {
        let Some(table) = bytes.get_mut(8..table_end) else {
            return Err(image_error("truncated Mach-O"));
        };
        table.fill(0);
    }
    let Some(dest) = bytes.get_mut(8..8 + kept.len()) else {
        return Err(image_error("truncated Mach-O"));
    };
    dest.copy_from_slice(&kept);
    let new_count = u32::try_from(kept.len() / arch_size).map_err(|_| image_error("too many slices"))?;
    write_word(bytes, 4, new_count, true)
}

/// Where the last slice a universal header lists ends (the file's length for a thin image
/// or when a slice runs past the end).
fn slices_end(bytes: &[u8]) -> io::Result<usize>
{
    let wide = match read_word(bytes, 0, true)? {
        FAT_MAGIC => false,
        FAT_MAGIC_64 => true,
        _ => return Ok(bytes.len()),
    };
    let arch_size = if wide { FAT_ARCH_64_SIZE } else { FAT_ARCH_SIZE };
    let count = usize::try_from(read_word(bytes, 4, true)?).map_err(|_| image_error("too many slices"))?;
    let mut end = 0u64;
    for index in 0..count {
        let at = 8 + index * arch_size;
        let (offset, size) = if wide {
            (read_be_u64(bytes, at + 8)?, read_be_u64(bytes, at + 16)?)
        } else {
            (
                u64::from(read_word(bytes, at + 8, true)?),
                u64::from(read_word(bytes, at + 12, true)?),
            )
        };
        end = end.max(offset.saturating_add(size));
    }
    Ok(usize::try_from(end).map_or(bytes.len(), |end| end.min(bytes.len())))
}

/// Rewrite a 64-bit Mach-O header at `at` from arm64e to arm64. `Ok(false)` when the
/// header is arm64 (or another architecture) already.
fn demote_mach_header(bytes: &mut [u8], at: usize) -> io::Result<bool>
{
    let end = at.checked_add(12).ok_or_else(|| image_error("truncated Mach-O"))?;
    if end > bytes.len() {
        return Err(image_error("truncated Mach-O"));
    }
    if read_word(bytes, at, false)? != MH_MAGIC_64 {
        return Err(image_error("arm64e slice is not a 64-bit Mach-O"));
    }
    let cpu = read_word(bytes, at + 4, false)?;
    let subtype = read_word(bytes, at + 8, false)?;
    if !is_arm64e(cpu, subtype) {
        return Ok(false);
    }
    write_word(bytes, at + 8, 0, false)?;
    Ok(true)
}

/// An arm64e slice, or a later pointer-authentication variant of it (`arm64e.x1` in
/// `/usr/bin/true` on macOS 27, subtype `0x8000000c`), which an ad-hoc signature cannot run either.
fn is_arm64e(cpu: u32, subtype: u32) -> bool
{
    cpu == CPU_TYPE_ARM64 && ((subtype & !CPU_SUBTYPE_MASK) == CPU_SUBTYPE_ARM64E || subtype & CPU_SUBTYPE_PTRAUTH_ABI != 0)
}

fn read_word(bytes: &[u8], at: usize, big_endian: bool) -> io::Result<u32>
{
    let mut buf = [0; 4];
    buf.copy_from_slice(word(bytes, at, 4)?);
    Ok(if big_endian {
        u32::from_be_bytes(buf)
    } else {
        u32::from_le_bytes(buf)
    })
}

fn read_be_u64(bytes: &[u8], at: usize) -> io::Result<u64>
{
    let mut buf = [0; 8];
    buf.copy_from_slice(word(bytes, at, 8)?);
    Ok(u64::from_be_bytes(buf))
}

fn write_word(bytes: &mut [u8], at: usize, value: u32, big_endian: bool) -> io::Result<()>
{
    let encoded = if big_endian {
        value.to_be_bytes()
    } else {
        value.to_le_bytes()
    };
    word_mut(bytes, at, 4)?.copy_from_slice(&encoded);
    Ok(())
}

fn word(bytes: &[u8], at: usize, len: usize) -> io::Result<&[u8]>
{
    let end = at.checked_add(len).ok_or_else(|| image_error("truncated Mach-O"))?;
    bytes.get(at..end).ok_or_else(|| image_error("truncated Mach-O"))
}

fn word_mut(bytes: &mut [u8], at: usize, len: usize) -> io::Result<&mut [u8]>
{
    let end = at.checked_add(len).ok_or_else(|| image_error("truncated Mach-O"))?;
    bytes.get_mut(at..end).ok_or_else(|| image_error("truncated Mach-O"))
}

fn image_error(message: &str) -> io::Error
{
    io::Error::new(io::ErrorKind::InvalidData, message)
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

    const X86_64: u32 = 0x0100_0007;
    const ARM64E: u32 = 0x8000_0002;

    fn thin(cpu: u32, subtype: u32) -> Vec<u8>
    {
        let mut bytes = vec![0; 32];
        bytes[0..4].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
        bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
        bytes[8..12].copy_from_slice(&subtype.to_le_bytes());
        bytes
    }

    /// A universal image whose slices sit just after the fat header.
    fn fat(arches: &[(u32, u32)]) -> Vec<u8>
    {
        let header = 8 + arches.len() * FAT_ARCH_SIZE;
        let mut bytes = vec![0; header + arches.len() * 32];
        bytes[0..4].copy_from_slice(&FAT_MAGIC.to_be_bytes());
        bytes[4..8].copy_from_slice(&u32::try_from(arches.len()).unwrap().to_be_bytes());
        for (index, &(cpu, subtype)) in arches.iter().enumerate() {
            let at = 8 + index * FAT_ARCH_SIZE;
            let offset = u32::try_from(header + index * 32).unwrap();
            bytes[at..at + 4].copy_from_slice(&cpu.to_be_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&subtype.to_be_bytes());
            bytes[at + 8..at + 12].copy_from_slice(&offset.to_be_bytes());
            bytes[at + 12..at + 16].copy_from_slice(&32u32.to_be_bytes());
            let slice = offset as usize;
            bytes[slice..slice + 4].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
            bytes[slice + 4..slice + 8].copy_from_slice(&cpu.to_le_bytes());
            bytes[slice + 8..slice + 12].copy_from_slice(&subtype.to_le_bytes());
        }
        bytes
    }

    fn be_at(bytes: &[u8], at: usize) -> u32
    {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    fn le_at(bytes: &[u8], at: usize) -> u32
    {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn an_arm64e_image_becomes_arm64()
    {
        let mut bytes = thin(CPU_TYPE_ARM64, ARM64E);
        assert!(demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(le_at(&bytes, 8), 0);
        assert!(!demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(le_at(&bytes, 8), 0);
    }

    #[test]
    fn an_arm64_image_is_left_alone()
    {
        let original = thin(CPU_TYPE_ARM64, 0);
        let mut bytes = original.clone();
        assert!(!demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(bytes, original);
        assert!(!demote_arm64e_image(&mut b"#!/bin/sh\n".to_vec()).unwrap());
        assert!(!demote_arm64e_image(&mut Vec::new()).unwrap());
    }

    #[test]
    fn a_universal_arm64e_slice_becomes_arm64_beside_x86_64()
    {
        let mut bytes = fat(&[(X86_64, 3), (CPU_TYPE_ARM64, ARM64E)]);
        assert!(demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(be_at(&bytes, 4), 2);
        assert_eq!(be_at(&bytes, 8), X86_64);
        assert_eq!(be_at(&bytes, 12), 3);
        assert_eq!(be_at(&bytes, 28), CPU_TYPE_ARM64);
        assert_eq!(be_at(&bytes, 32), 0);
        let slice = u32::from_be_bytes(bytes[36..40].try_into().unwrap()) as usize;
        assert_eq!(le_at(&bytes, slice + 8), 0);
        assert_eq!(le_at(&bytes, 48 + 8), 3);
    }

    #[test]
    fn an_arm64e_slice_is_dropped_when_arm64_is_already_present()
    {
        let mut bytes = fat(&[(CPU_TYPE_ARM64, 0), (CPU_TYPE_ARM64, ARM64E)]);
        assert!(demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(be_at(&bytes, 4), 1);
        assert_eq!(be_at(&bytes, 8), CPU_TYPE_ARM64);
        assert_eq!(be_at(&bytes, 12), 0);
        assert_eq!(&bytes[28..48], &[0; 20]);
    }

    #[test]
    fn a_second_arm64e_slice_is_dropped_after_the_first_is_rewritten()
    {
        let mut bytes = fat(&[(CPU_TYPE_ARM64, ARM64E), (CPU_TYPE_ARM64, ARM64E)]);
        assert!(demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(be_at(&bytes, 4), 1);
        assert_eq!(be_at(&bytes, 12), 0);
        let slice = u32::from_be_bytes(bytes[16..20].try_into().unwrap()) as usize;
        assert_eq!(le_at(&bytes, slice + 8), 0);
    }

    /// A pointer-authentication variant slice (`arm64e.x1`) is not plain arm64: the real
    /// arm64e slice becomes arm64 and the variant is dropped.
    #[test]
    fn an_arm64e_variant_slice_is_dropped_not_kept_as_arm64()
    {
        const ARM64E_X1: u32 = 0x8000_000c;
        let mut bytes = fat(&[(CPU_TYPE_ARM64, ARM64E), (CPU_TYPE_ARM64, ARM64E_X1)]);
        assert!(demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(be_at(&bytes, 4), 1);
        assert_eq!(be_at(&bytes, 12), 0);
        let slice = u32::from_be_bytes(bytes[16..20].try_into().unwrap()) as usize;
        assert_eq!(le_at(&bytes, slice + 8), 0);
    }

    /// The dropped slice was last in the file; its bytes are cut so `codesign` sees no
    /// data the header does not describe.
    #[test]
    fn a_dropped_trailing_slice_is_cut_from_the_file()
    {
        let mut bytes = fat(&[(CPU_TYPE_ARM64, ARM64E), (CPU_TYPE_ARM64, ARM64E)]);
        let before = bytes.len();
        assert_eq!(slices_end(&bytes).unwrap(), before);
        assert!(demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(slices_end(&bytes).unwrap(), before - 32);
        assert_eq!(slices_end(&thin(CPU_TYPE_ARM64, ARM64E)).unwrap(), 32);
    }

    #[test]
    fn a_fat64_arm64e_slice_becomes_arm64()
    {
        let mut bytes = vec![0; 72];
        bytes[0..4].copy_from_slice(&FAT_MAGIC_64.to_be_bytes());
        bytes[4..8].copy_from_slice(&1u32.to_be_bytes());
        bytes[8..12].copy_from_slice(&CPU_TYPE_ARM64.to_be_bytes());
        bytes[12..16].copy_from_slice(&ARM64E.to_be_bytes());
        bytes[16..24].copy_from_slice(&40u64.to_be_bytes());
        bytes[24..32].copy_from_slice(&32u64.to_be_bytes());
        bytes[40..44].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
        bytes[44..48].copy_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
        bytes[48..52].copy_from_slice(&ARM64E.to_le_bytes());
        assert!(demote_arm64e_image(&mut bytes).unwrap());
        assert_eq!(be_at(&bytes, 12), 0);
        assert_eq!(le_at(&bytes, 48), 0);
    }

    #[test]
    fn a_truncated_or_mismatched_arm64e_slice_is_an_error()
    {
        let mut magic_only = MH_MAGIC_64.to_le_bytes().to_vec();
        assert!(demote_arm64e_image(&mut magic_only).is_err());

        let mut bytes = fat(&[(CPU_TYPE_ARM64, ARM64E)]);
        let slice = u32::from_be_bytes(bytes[16..20].try_into().unwrap()) as usize;
        bytes[slice] = 0;
        let error = demote_arm64e_image(&mut bytes).expect_err("mismatched slice");
        assert!(error.to_string().contains("not a 64-bit Mach-O"), "{error}");

        let mut huge = FAT_MAGIC.to_be_bytes().to_vec();
        huge.extend_from_slice(&100u32.to_be_bytes());
        assert!(demote_arm64e_image(&mut huge).is_err());
    }
}
