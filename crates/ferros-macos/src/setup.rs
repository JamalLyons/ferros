//! `ferros setup`: sign the running `ferros` binary with the debugger entitlement (issue #1108).
//!
//! `cargo install ferros` leaves an executable with only the linker's ad-hoc signature, so
//! every `task_for_pid` is refused. The entitlements file is embedded here
//! ([`DEBUGGER_ENTITLEMENTS_PLIST`]), so [`sign_current_exe`] can write it to a temporary
//! file and run `codesign --force --sign - --entitlements <file>` on the binary itself. An
//! ad-hoc signature needs no certificate and no `sudo`; `codesign` ships with the Xcode
//! command-line tools that building Rust on macOS already needs.
//!
//! `codesign` writes the signed binary to a new file and renames it over the old one, so
//! the running process keeps its own (old) image and the next run gets the entitlement.
//!
//! Signing is idempotent: a binary whose valid signature already grants
//! [`DEBUGGER_ENTITLEMENT`] is left alone ([`SetupOutcome::AlreadySigned`]). A Homebrew
//! install or an unwritable binary is refused with the fix ([`SetupError`]).

use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{fmt, fs, io};

use crate::entitlement::{BREW_REINSTALL_FIX, DEBUGGER_ENTITLEMENT, is_homebrew_install};

/// The entitlements plist `ferros setup` signs with: `crates/ferros-macos/ferros.entitlements`,
/// granting [`DEBUGGER_ENTITLEMENT`].
pub const DEBUGGER_ENTITLEMENTS_PLIST: &str = include_str!("../ferros.entitlements");

/// `codesign` from the Xcode command-line tools.
const CODESIGN: &str = "/usr/bin/codesign";

/// What [`sign_current_exe`] or [`sign_binary`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupOutcome
{
    /// The binary's valid signature already grants [`DEBUGGER_ENTITLEMENT`]; nothing changed.
    AlreadySigned(PathBuf),
    /// The binary was re-signed ad hoc with [`DEBUGGER_ENTITLEMENTS_PLIST`].
    Signed(PathBuf),
}

/// Why [`sign_current_exe`] or [`sign_binary`] did not sign the binary.
#[derive(Debug)]
pub enum SetupError
{
    /// The path of the running executable could not be found.
    NoExecutable(io::Error),
    /// The binary is managed by Homebrew, whose formula signs it; `brew reinstall ferros` restores it.
    Homebrew(PathBuf),
    /// This user may not replace the binary (the file or its directory is not writable).
    NotWritable(PathBuf),
    /// The binary could not be resolved, the temporary entitlements file could not be
    /// written, or `codesign` could not run.
    Io(PathBuf, io::Error),
    /// `codesign` ran and failed; `detail` is its output.
    Codesign
    {
        /// The binary `codesign` was asked to sign.
        path: PathBuf,
        /// `codesign`'s stderr (or stdout), trimmed.
        detail: String,
    },
    /// `codesign` succeeded but the binary still does not grant [`DEBUGGER_ENTITLEMENT`].
    StillMissing(PathBuf),
}

impl fmt::Display for SetupError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::NoExecutable(error) => write!(f, "cannot find the ferros executable: {error}"),
            Self::Homebrew(path) => write!(
                f,
                "{} is managed by Homebrew; run `{BREW_REINSTALL_FIX}` to restore its signature instead",
                path.display()
            ),
            Self::NotWritable(path) => write!(
                f,
                "cannot re-sign {}: it or its directory is not writable by this user; reinstall ferros somewhere you own \
                 (such as with `cargo install ferros`), then run `ferros setup` again",
                path.display()
            ),
            Self::Io(path, error) => write!(f, "cannot sign {}: {error}", path.display()),
            Self::Codesign { path, detail } => {
                write!(f, "codesign failed for {}", path.display())?;
                if detail.is_empty() { Ok(()) } else { write!(f, ": {detail}") }
            }
            Self::StillMissing(path) => write!(
                f,
                "codesign succeeded, but {} still lacks {DEBUGGER_ENTITLEMENT}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SetupError
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)>
    {
        match self {
            Self::NoExecutable(error) | Self::Io(_, error) => Some(error),
            _ => None,
        }
    }
}

/// Sign the running executable (symlinks resolved) with [`DEBUGGER_ENTITLEMENT`], as
/// [`sign_binary`] does.
///
/// # Errors
///
/// [`SetupError::NoExecutable`] when its path is unknown; otherwise as [`sign_binary`].
pub fn sign_current_exe() -> Result<SetupOutcome, SetupError>
{
    let exe = std::env::current_exe().map_err(SetupError::NoExecutable)?;
    sign_binary(&exe)
}

/// Re-sign the binary at `path` ad hoc with [`DEBUGGER_ENTITLEMENTS_PLIST`], unless its
/// valid signature already grants [`DEBUGGER_ENTITLEMENT`].
///
/// `path` is canonicalized first, so a symlink is followed to the file it names.
///
/// # Errors
///
/// [`SetupError::Homebrew`] for a Homebrew-managed binary, [`SetupError::NotWritable`]
/// when the file or its directory is not writable, [`SetupError::Io`] or
/// [`SetupError::Codesign`] when signing fails, and [`SetupError::StillMissing`] when the
/// signed binary does not grant the entitlement.
pub fn sign_binary(path: &Path) -> Result<SetupOutcome, SetupError>
{
    let path = fs::canonicalize(path).map_err(|error| SetupError::Io(path.to_path_buf(), error))?;
    if grants_debugger_entitlement(&path) {
        return Ok(SetupOutcome::AlreadySigned(path));
    }
    if is_homebrew_install(&path) {
        return Err(SetupError::Homebrew(path));
    }
    let directory = path.parent().unwrap_or_else(|| Path::new("/"));
    if !is_writable(&path) || !is_writable(directory) {
        return Err(SetupError::NotWritable(path));
    }

    let plist = std::env::temp_dir().join(format!("ferros-setup-{}.entitlements", std::process::id()));
    fs::write(&plist, DEBUGGER_ENTITLEMENTS_PLIST).map_err(|error| SetupError::Io(path.clone(), error))?;
    let output = Command::new(CODESIGN)
        .args([
            OsStr::new("--force"),
            OsStr::new("--sign"),
            OsStr::new("-"),
            OsStr::new("--entitlements"),
        ])
        .arg(&plist)
        .arg(&path)
        .stdin(Stdio::null())
        .output();
    let _ = fs::remove_file(&plist);
    let output = output.map_err(|error| SetupError::Io(path.clone(), error))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = if stderr.trim().is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        } else {
            stderr.trim().to_owned()
        };
        return Err(SetupError::Codesign { path, detail });
    }
    if !grants_debugger_entitlement(&path) {
        return Err(SetupError::StillMissing(path));
    }
    Ok(SetupOutcome::Signed(path))
}

/// Whether the binary at `path` has a valid signature whose entitlements grant
/// [`DEBUGGER_ENTITLEMENT`]. `false` when `codesign` cannot run or reports otherwise.
#[must_use]
pub fn grants_debugger_entitlement(path: &Path) -> bool
{
    let verified = Command::new(CODESIGN)
        .arg("--verify")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !verified {
        return false;
    }
    Command::new(CODESIGN)
        .args(["-d", "--entitlements", "-", "--xml"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success() && plist_grants_debugger(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether an entitlements plist (XML) sets [`DEBUGGER_ENTITLEMENT`] to `true`.
fn plist_grants_debugger(plist: &str) -> bool
{
    let key = format!("<key>{DEBUGGER_ENTITLEMENT}</key>");
    plist
        .split_once(&key)
        .is_some_and(|(_, after)| after.trim_start().starts_with("<true/>"))
}

/// Whether this user may write `path` (`access(2)` with `W_OK`).
fn is_writable(path: &Path) -> bool
{
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a NUL-terminated string that outlives the call; `access` only reads it.
    unsafe { libc::access(c_path.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(test)]
mod tests
{
    use std::path::{Path, PathBuf};

    use super::{DEBUGGER_ENTITLEMENTS_PLIST, SetupError, plist_grants_debugger};

    #[test]
    fn embedded_plist_grants_the_debugger_entitlement()
    {
        assert!(plist_grants_debugger(DEBUGGER_ENTITLEMENTS_PLIST));
    }

    #[test]
    fn plist_parser_reads_codesign_xml_and_rejects_false_or_absent()
    {
        let granted = r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>com.apple.security.cs.debugger</key><true/></dict></plist>"#;
        assert!(plist_grants_debugger(granted));
        let denied = "<plist><dict><key>com.apple.security.cs.debugger</key><false/></dict></plist>";
        assert!(!plist_grants_debugger(denied));
        let other = "<plist><dict><key>com.apple.security.get-task-allow</key><true/></dict></plist>";
        assert!(!plist_grants_debugger(other));
        assert!(!plist_grants_debugger(""));
    }

    #[test]
    fn errors_name_their_fix()
    {
        let brew = SetupError::Homebrew(PathBuf::from("/opt/homebrew/Cellar/ferros/0.1.0/bin/ferros"));
        assert!(brew.to_string().contains("`brew reinstall ferros`"), "{brew}");
        let locked = SetupError::NotWritable(Path::new("/usr/local/bin/ferros").to_path_buf());
        let text = locked.to_string();
        assert!(text.contains("/usr/local/bin/ferros"), "{text}");
        assert!(text.contains("not writable"), "{text}");
        assert!(!text.contains("sudo"), "{text}");
    }
}
