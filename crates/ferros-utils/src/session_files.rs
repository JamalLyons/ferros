//! Files on disk that belong to a running session, and where the cache is.
//!
//! A session keeps a shared advisory lock on each file or directory it still needs (its log,
//! the work directory of a running `dsymutil`) with [`hold`]. The operating system drops the
//! lock when the process ends, however it ends, so a lock left behind or a reused process id
//! cannot mislead [`claim_unused`], the one check to make before removing such a file.

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, io, thread};

/// How long [`hold`] waits for a claim to end. A lock that lasts longer is another program's.
const CLAIM_WAIT: Duration = Duration::from_secs(1);

/// Mark `path` as in use by this process for as long as the returned handle lives.
///
/// `open` opens (or creates) `path`; a file and a directory both work. `None` when `path` was
/// removed or replaced before the lock was taken: create it again and retry. Waits up to a
/// second while another process has [claimed](claim_unused) the path, which lasts as long as
/// removing it.
///
/// A child process shares the lock from the moment it is created until its own program starts,
/// so a path let go in between looks [in use](claim_unused) for that long.
///
/// # Errors
///
/// `open` failed, the file system has no locks, or another program kept the path locked.
pub fn hold(path: &Path, open: impl FnOnce() -> io::Result<File>) -> io::Result<Option<File>>
{
    let file = open()?;
    let started = Instant::now();
    loop {
        match file.try_lock_shared() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if started.elapsed() < CLAIM_WAIT => thread::sleep(Duration::from_millis(5)),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(is_at(&file, path)?.then_some(file))
}

/// Whether `path` still names `file`.
#[cfg(unix)]
fn is_at(file: &File, path: &Path) -> io::Result<bool>
{
    use std::os::unix::fs::MetadataExt as _;

    let held = file.metadata()?;
    match fs::metadata(path) {
        Ok(found) => Ok((held.dev(), held.ino()) == (found.dev(), found.ino())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether `path` still names `file`: only its existence can be checked here.
#[cfg(not(unix))]
fn is_at(_file: &File, path: &Path) -> io::Result<bool>
{
    fs::exists(path)
}

/// Whether a file or directory is needed by a running session ([`claim_unused`]).
#[derive(Debug)]
#[must_use = "dropping an unused path's claim lets a session take the path again"]
pub enum Claim
{
    /// A session that still runs, in this process or another, [holds](hold) the path.
    InUse,
    /// No session holds the path, and none can until this is dropped: remove it first.
    /// Holds nothing for a path that no session can hold (a socket, a dangling
    /// symlink, a file system without locks).
    Unused(Option<File>),
}

/// Check whether a running session needs the file or directory at `path`, and if none does,
/// keep it that way until the returned claim is dropped.
///
/// It looks at `path` itself, not at what a directory contains. A symlink is followed.
///
/// # Errors
///
/// `path` cannot be opened or locked, so the answer is not known. Do not remove it.
pub fn claim_unused(path: &Path) -> io::Result<Claim>
{
    // Opening a FIFO would wait for its other end.
    match fs::metadata(path) {
        Ok(found) if found.is_file() || found.is_dir() => {}
        Ok(_) => return Ok(Claim::Unused(None)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Claim::Unused(None)),
        Err(error) => return Err(error),
    }
    let file = File::open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Claim::Unused(Some(file))),
        Err(TryLockError::WouldBlock) => Ok(Claim::InUse),
        // Without locks no session can hold it either.
        Err(TryLockError::Error(error)) if error.kind() == io::ErrorKind::Unsupported => Ok(Claim::Unused(None)),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Orders the unit tests that start child processes and those that expect a lock to end with
/// its handle. `cargo test` runs them as threads of one process, where a child created by one
/// test briefly shares every lock the others hold ([`hold`]). Starting a child takes it shared;
/// a test of a lock's end takes it exclusively for its whole length.
#[cfg(test)]
pub(crate) static CHILD_STARTS: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// The directory that holds the ferros caches, always an absolute path.
///
/// `$XDG_CACHE_HOME/ferros`, else `$HOME/.cache/ferros`, else `ferros` in the OS temporary
/// directory. A variable that is empty or a relative path counts as unset: it would put the
/// cache in the working directory, which is usually the user's project.
#[must_use]
pub fn cache_directory() -> PathBuf
{
    cache_directory_from(env::var_os("XDG_CACHE_HOME"), env::var_os("HOME"))
}

fn cache_directory_from(xdg_cache_home: Option<OsString>, home: Option<OsString>) -> PathBuf
{
    let absolute = |value: Option<OsString>| value.map(PathBuf::from).filter(|path| path.is_absolute());
    absolute(xdg_cache_home)
        .or_else(|| absolute(home).map(|home| home.join(".cache")))
        .unwrap_or_else(|| absolute_directory(env::temp_dir()))
        .join("ferros")
}

/// Where an empty temporary-directory setting points.
#[cfg(unix)]
pub(crate) const EMPTY_TEMP_DIR: &str = "/tmp";
#[cfg(not(unix))]
pub(crate) const EMPTY_TEMP_DIR: &str = ".";

/// `directory` as an absolute path. `std::env::temp_dir` returns an empty path
/// for an empty `TMPDIR`, which a file opener would read as the working directory.
pub(crate) fn absolute_directory(directory: PathBuf) -> PathBuf
{
    if directory.is_absolute() {
        return directory;
    }
    let directory = if directory.as_os_str().is_empty() {
        PathBuf::from(EMPTY_TEMP_DIR)
    } else {
        directory
    };
    std::path::absolute(&directory).unwrap_or(directory)
}

#[cfg(test)]
mod tests
{
    use std::sync::PoisonError;

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch
    {
        fn new(name: &str) -> Self
        {
            let path = env::temp_dir().join(format!("ferros-session-files-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch
    {
        fn drop(&mut self)
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_empty_or_relative_variable_counts_as_unset()
    {
        let from = |xdg: Option<&str>, home: Option<&str>| cache_directory_from(xdg.map(Into::into), home.map(Into::into));
        assert_eq!(from(Some("/cache"), Some("/home")), Path::new("/cache/ferros"));
        for unset in [None, Some(""), Some("relative")] {
            assert_eq!(from(unset, Some("/home")), Path::new("/home/.cache/ferros"));
            assert_eq!(from(unset, unset), absolute_directory(env::temp_dir()).join("ferros"));
        }
    }

    #[test]
    fn a_held_file_or_directory_is_in_use_until_it_is_let_go()
    {
        let _no_child = CHILD_STARTS.write().unwrap_or_else(PoisonError::into_inner);
        let scratch = Scratch::new("held");
        let file = scratch.0.join("session.log");
        fs::write(&file, "").unwrap();
        for path in [&file, &scratch.0] {
            let held = hold(path, || File::open(path)).unwrap().expect("still at its path");
            assert!(matches!(claim_unused(path).unwrap(), Claim::InUse), "{}", path.display());
            drop(held);
            assert!(matches!(claim_unused(path).unwrap(), Claim::Unused(Some(_))));
        }
        assert!(matches!(
            claim_unused(&scratch.0.join("missing")).unwrap(),
            Claim::Unused(None)
        ));
    }

    /// Another program's lock on a chosen log file must not stop ferros from starting.
    #[test]
    fn a_lock_that_stays_is_an_error_and_not_a_hang()
    {
        let scratch = Scratch::new("foreign");
        let path = scratch.0.join("session.log");
        let foreign = File::create(&path).unwrap();
        foreign.lock().unwrap();
        let error = hold(&path, || File::open(&path)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_replaced_before_the_lock_is_not_held()
    {
        let scratch = Scratch::new("replaced");
        let path = scratch.0.join("session.log");
        let held = hold(&path, || {
            let file = File::create(&path)?;
            fs::remove_file(&path)?;
            Ok(file)
        });
        assert!(held.unwrap().is_none());
        let held = hold(&path, || {
            let file = File::create(&path)?;
            fs::remove_file(&path)?;
            fs::write(&path, "another file")?;
            Ok(file)
        });
        assert!(held.unwrap().is_none());
    }
}
