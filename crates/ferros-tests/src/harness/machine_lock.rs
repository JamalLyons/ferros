//! A lock shared by every test run of one macOS user, across worktrees and nextest runs.
//!
//! Several agents test in parallel worktrees on one Mac. Nextest test groups and
//! `threads-required` (`.config/nextest.toml`) bound the CPU load inside one run; this lock
//! bounds it across runs. A test that asserts a wall-clock window takes it exclusively
//! ([`exclusive_timing`]); a test whose fixture keeps several cores busy takes it shared
//! ([`spinner_load`]). A window test therefore never runs while another heavy spinner test
//! (or another window test) runs anywhere on the Mac, while spinner tests of different runs
//! still overlap. Inside one run the nextest `timing` group runs these tests one at a time,
//! so none waits on its slots for a lock its own run holds. `flock` does not favour a waiting
//! exclusive holder: steady shared holders can delay it, bounded by how few spinner tests
//! there are and by nextest's `slow-timeout`.
//!
//! The lock is `flock(2)` on an open file, `~/Library/Caches/ferros/timing.lock`. The kernel
//! drops it when the descriptor closes: when the [`MachineLock`] is dropped (a normal return
//! or a panic unwinding), or when the process exits or is killed. Nothing is ever killed or
//! removed to take it, and it needs no privileges.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Path of the lock file under the user's home directory.
const LOCK_PATH: &str = "Library/Caches/ferros/timing.lock";

/// Held while a test runs with the machine-wide timing lock; dropping it releases the lock.
///
/// Take it before [`run`](super::run), so waiting for the lock does not count against the
/// body's deadline:
///
/// ```ignore
/// let _timing = harness::exclusive_timing();
/// harness::run(|t| { /* measures a wall-clock window */ });
/// ```
#[derive(Debug)]
#[must_use = "the lock is released as soon as the guard is dropped"]
pub struct MachineLock
{
    _file: File,
}

/// How a [`MachineLock`] holds the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode
{
    /// Only one holder: a test that asserts a wall-clock window.
    Exclusive,
    /// Any number of holders, none exclusive: a test that keeps several cores busy.
    Shared,
}

/// Take the timing lock exclusively, waiting for every other holder on this Mac.
///
/// For a test that asserts a wall-clock window (a bound on both sides of an elapsed time,
/// or a count of events inside a measured interval), which fails when the machine is
/// saturated.
///
/// # Panics
///
/// Panics if `HOME` is unset or the lock file cannot be created or locked.
pub fn exclusive_timing() -> MachineLock
{
    acquire(&lock_path(), Mode::Exclusive).unwrap_or_else(|err| panic!("exclusive timing lock: {err}"))
}

/// Take the timing lock shared, waiting only for an exclusive holder.
///
/// For a test whose fixture spins several threads (such as `hot_loop` with 4 or more), so
/// that [`exclusive_timing`] tests on this Mac do not measure while it runs.
///
/// # Panics
///
/// Panics if `HOME` is unset or the lock file cannot be created or locked.
pub fn spinner_load() -> MachineLock
{
    acquire(&lock_path(), Mode::Shared).unwrap_or_else(|err| panic!("shared timing lock: {err}"))
}

/// `~/Library/Caches/ferros/timing.lock`: one per user, outside every worktree.
fn lock_path() -> PathBuf
{
    let home = std::env::var_os("HOME").expect("HOME is set");
    PathBuf::from(home).join(LOCK_PATH)
}

/// Open (creating it and its directory) and lock `path`, blocking until it is granted.
/// Says on stderr when it has to wait, so a slow test shows why.
pub(crate) fn acquire(path: &Path, mode: Mode) -> io::Result<MachineLock>
{
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let attempt = match mode {
        Mode::Exclusive => file.try_lock(),
        Mode::Shared => file.try_lock_shared(),
    };
    match attempt {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!("waiting for the {mode:?} timing lock at {}", path.display());
            let began = Instant::now();
            match mode {
                Mode::Exclusive => file.lock()?,
                Mode::Shared => file.lock_shared()?,
            }
            eprintln!("took the {mode:?} timing lock after {:?}", began.elapsed());
        }
        Err(TryLockError::Error(err)) => return Err(err),
    }
    Ok(MachineLock { _file: file })
}

#[cfg(test)]
mod tests
{
    use std::fs::{self, File, TryLockError};
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use std::{panic, thread};

    use super::{Mode, acquire};
    use crate::scratch;

    /// A scratch directory removed when the test ends, even by a panic.
    struct Scratch(PathBuf);
    impl Drop for Scratch
    {
        fn drop(&mut self)
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Whether another open of `path` can take the lock exclusively right now.
    fn exclusive_is_free(path: &Path) -> bool
    {
        let file = File::open(path).expect("open the lock file");
        match file.try_lock() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(err)) => panic!("try_lock: {err}"),
        }
    }

    #[test]
    fn exclusive_excludes_and_shared_shares()
    {
        let dir = Scratch(scratch::create_dir("machine-lock-modes"));
        let path = dir.0.join("nested").join("timing.lock");
        let first = acquire(&path, Mode::Shared).expect("first shared");
        let second = acquire(&path, Mode::Shared).expect("second shared while the first is held");
        assert!(
            !exclusive_is_free(&path),
            "an exclusive lock was granted beside shared holders"
        );
        drop((first, second));
        let held = acquire(&path, Mode::Exclusive).expect("exclusive");
        assert!(!exclusive_is_free(&path), "two exclusive holders at once");
        drop(held);
        assert!(exclusive_is_free(&path), "dropping the guard did not release the lock");
    }

    /// A test that panics while holding the lock releases it as it unwinds.
    #[test]
    fn a_panicking_holder_releases_the_lock()
    {
        let dir = Scratch(scratch::create_dir("machine-lock-panic"));
        let path = dir.0.join("timing.lock");
        let holder = path.clone();
        let result = thread::spawn(move || {
            let _timing = acquire(&holder, Mode::Exclusive).expect("exclusive");
            panic!("a failing timing test");
        })
        .join();
        assert!(result.is_err(), "the holder did not panic");
        assert!(exclusive_is_free(&path), "the panicked holder kept the lock");
        // `catch_unwind` on this thread, as libtest does around a test body.
        let caught = panic::catch_unwind(|| {
            let _timing = acquire(&path, Mode::Exclusive).expect("exclusive");
            panic!("a failing timing test");
        });
        assert!(caught.is_err(), "the holder did not panic");
        assert!(exclusive_is_free(&path), "the unwound holder kept the lock");
    }

    /// A killed holder releases the lock: the kernel closes its descriptors. The holder is
    /// `lockf(1)` (an `flock` on the same file) running a shell in its own process group;
    /// SIGKILL to that group ends both without unwinding anything.
    #[test]
    fn a_killed_holder_releases_the_lock()
    {
        let dir = Scratch(scratch::create_dir("machine-lock-kill"));
        let path = dir.0.join("timing.lock");
        File::create(&path).expect("create the lock file");
        let mut child = Command::new("/usr/bin/lockf")
            .arg(&path)
            .args(["/bin/sh", "-c", "echo locked; exec /bin/sleep 60"])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lockf");
        let group = child.id();
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("child stdout"))
            .read_line(&mut line)
            .expect("read the holder's line");
        assert_eq!(line.trim(), "locked", "the holder did not take the lock");
        assert!(!exclusive_is_free(&path), "the holder's lock is not visible");
        let killed = Command::new("/bin/kill")
            .args(["-KILL", &format!("-{group}")])
            .status()
            .expect("run kill");
        assert!(killed.success(), "kill of the holder's group failed: {killed}");
        child.wait().expect("reap the holder");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !exclusive_is_free(&path) {
            assert!(Instant::now() < deadline, "the killed holder kept the lock");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
