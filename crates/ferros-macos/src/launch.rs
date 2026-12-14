//! # macOS Process Launch
//!
//! Process launching using `posix_spawn` with suspended start.
//!
//! This module handles launching processes under debugger control using
//! `posix_spawn()` with the `POSIX_SPAWN_START_SUSPENDED` flag. This allows
//! the debugger to set breakpoints before the process begins execution.
//!
//! ## Mach APIs Used
//!
//! - **posix_spawn()**: Launch a new process
//! - **posix_spawnattr_setflags()**: Set spawn attributes (START_SUSPENDED)
//! - **posix_spawnattr_setsigdefault()** / **posix_spawnattr_setsigmask()**: Default signal actions, empty mask
//! - **posix_spawn_file_actions_addopen()**: Connect stdin/stdout/stderr to a path or `/dev/null`
//! - **posix_spawn_file_actions_adddup2()**: Duplicate a captured pipe descriptor onto stdout/stderr
//! - **posix_spawn_file_actions_addinherit_np()**: Keep an inherited stdin/stdout/stderr open
//! - **posix_spawn_file_actions_addchdir_np()**: Set the working directory
//!
//! ## Descriptor inheritance
//!
//! Every launch sets `POSIX_SPAWN_CLOEXEC_DEFAULT`: the child gets only descriptors 0, 1
//! and 2, each either opened by a file action (a path or `/dev/null`) or kept with
//! `addinherit_np` when it is inherited and open in the debugger. Every other debugger
//! descriptor is closed at exec, whether or not it is close-on-exec.
//!
//! This matters because `std::io::pipe()` (output capture) and other library calls on
//! macOS create a descriptor and set close-on-exec in a second, non-atomic step. Without
//! the flag, a launch on one thread in that window would leak another thread's pipe
//! write end into its child, and that pipe's reader would never see end of file. The
//! flag makes the child's descriptor set independent of every other thread, so no
//! process-wide lock around descriptor creation and spawn is needed.
//!
//! ## Signal state
//!
//! Every launch sets `POSIX_SPAWN_SETSIGDEF` with every signal and `POSIX_SPAWN_SETSIGMASK`
//! with an empty set. An ignored signal stays ignored across `exec`, and the signal mask
//! is inherited, so without them the program would inherit whatever the debugger's own
//! parent ignored or blocked. A program reading the terminal from its background group
//! with `SIGTTIN` ignored gets `EIO` instead of stopping (issue #530); under `nohup` it
//! would never see `SIGHUP`.
//!
//! ## References
//!
//! - [posix_spawn(3) man page](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man3/posix_spawn.3.html)

use std::ffi::{CString, OsString};
use std::io::{Error, ErrorKind};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::ptr;

use ferros_core::backend::{Environment, LaunchSpec, ProcessGroup, StdioSpec};
use ferros_core::error::{DebuggerError, Result};
use libc::c_int;

use crate::ffi;

/// Process launch functions for the macOS backend.
pub(crate) struct LaunchManager;

/// Owns an initialized `posix_spawnattr_t` and destroys it on drop.
struct SpawnAttr(libc::posix_spawnattr_t);

impl Drop for SpawnAttr
{
    fn drop(&mut self)
    {
        // SAFETY: `SpawnAttr` is only dropped after `posix_spawnattr_init` succeeded
        // (failed init calls `mem::forget`), so `self.0` is valid to destroy once.
        unsafe {
            let _ = ffi::posix_spawnattr_destroy(&raw mut self.0);
        }
    }
}

/// Owns an initialized `posix_spawn_file_actions_t` and destroys it on drop.
struct FileActions(libc::posix_spawn_file_actions_t);

impl Drop for FileActions
{
    fn drop(&mut self)
    {
        // SAFETY: `FileActions` is only dropped after `posix_spawn_file_actions_init`
        // succeeded (failed init calls `mem::forget`), so `self.0` is valid to destroy once.
        unsafe {
            let _ = libc::posix_spawn_file_actions_destroy(&raw mut self.0);
        }
    }
}

fn c_string(bytes: &[u8], what: &str) -> Result<CString>
{
    CString::new(bytes).map_err(|e| DebuggerError::InvalidArgument(format!("Invalid {what}: {e}")))
}

/// Turn a failed spawn-setup call (an errno value) into an error that keeps its kind.
fn spawn_error(desc: &str, errno: c_int) -> DebuggerError
{
    let err = Error::from_raw_os_error(errno);
    DebuggerError::Io(Error::new(err.kind(), format!("Failed to {desc}: {err}")))
}

impl LaunchManager
{
    /// Build the environment of the new process from `env`.
    ///
    /// Starts from the debugger's environment when `env.inherit` is true, or an empty
    /// one otherwise, then applies `env.vars` in order (a later entry overrides an
    /// earlier one with the same key). Returns `KEY=VALUE` strings for `posix_spawn`.
    fn build_environment(env: &Environment) -> Result<Vec<CString>>
    {
        let mut vars: Vec<(OsString, OsString)> = if env.inherit {
            std::env::vars_os().collect()
        } else {
            Vec::new()
        };
        for (key, value) in &env.vars {
            let key = OsString::from(key);
            let value = OsString::from(value);
            match vars.iter_mut().find(|(existing, _)| *existing == key) {
                Some(entry) => entry.1 = value,
                None => vars.push((key, value)),
            }
        }

        vars.into_iter()
            .map(|(key, value)| {
                let mut entry = key.into_vec();
                entry.push(b'=');
                entry.extend_from_slice(value.as_bytes());
                c_string(&entry, "environment variable")
            })
            .collect()
    }

    /// Add the file action that connects `fd` as described by `spec`.
    ///
    /// `Inherit` keeps the debugger's descriptor with `addinherit_np` when it is open
    /// (under `POSIX_SPAWN_CLOEXEC_DEFAULT` it would otherwise be closed), and adds
    /// nothing when it is closed, so the child sees it closed too. `Descriptor`
    /// duplicates an open debugger descriptor onto `fd` with `adddup2` (which clears
    /// close-on-exec on `fd` when the source differs from `fd`). `Null` opens
    /// `/dev/null`. `Path` opens the path, for writing (created if missing, appended to)
    /// on stdout and stderr and for reading on stdin.
    fn add_stdio(actions: &mut FileActions, fd: c_int, spec: &StdioSpec, name: &str) -> Result<()>
    {
        let path: &Path = match spec {
            StdioSpec::Inherit => {
                // SAFETY: F_GETFD only queries the descriptor table.
                if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
                    return Ok(());
                }
                // SAFETY: `actions` is initialized.
                let result = unsafe { ffi::posix_spawn_file_actions_addinherit_np(&raw mut actions.0, fd) };
                if result != 0 {
                    return Err(spawn_error(&format!("inherit {name}"), result));
                }
                return Ok(());
            }
            StdioSpec::Descriptor(source_fd) => {
                // SAFETY: `actions` is initialized. `adddup2` clears FD_CLOEXEC on `fd`
                // whenever `source_fd != fd`.
                let result = unsafe { libc::posix_spawn_file_actions_adddup2(&raw mut actions.0, *source_fd, fd) };
                if result != 0 {
                    return Err(spawn_error(&format!("duplicate {name}"), result));
                }
                return Ok(());
            }
            StdioSpec::Null => Path::new("/dev/null"),
            StdioSpec::Path(path) => path,
        };
        let flags = if fd == libc::STDIN_FILENO {
            libc::O_RDONLY
        } else {
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND
        };
        let path = c_string(path.as_os_str().as_bytes(), "stdio path")?;
        // SAFETY: `actions` is initialized and `path` is a NUL-terminated C string
        // (copied internally by `posix_spawn_file_actions_addopen`).
        let result = unsafe { libc::posix_spawn_file_actions_addopen(&raw mut actions.0, fd, path.as_ptr(), flags, 0o644) };
        if result != 0 {
            return Err(spawn_error(&format!("connect {name}"), result));
        }
        Ok(())
    }

    /// Launch a process under debugger control.
    ///
    /// This spawns `spec.program` using `posix_spawn()` with the
    /// `POSIX_SPAWN_START_SUSPENDED` flag, allowing breakpoints to be set
    /// before execution begins. `spec.program` is passed as argv\[0\], followed by
    /// `spec.args`; `spec.env`, `spec.cwd` and the three stdio specs are honoured.
    ///
    /// ## Returns
    ///
    /// The process ID of the launched process, which is suspended.
    ///
    /// ## Errors
    ///
    /// - `DebuggerError::Io` with kind `NotFound` if the program does not exist, or
    ///   `posix_spawn()` reports a missing working directory or stdio path
    /// - `DebuggerError::Io` with kind `PermissionDenied` if it may not be executed
    /// - `DebuggerError::InvalidArgument` if a string contains a NUL byte
    /// - `DebuggerError::Io` with the errno for any other spawn failure
    pub(crate) fn launch(spec: &LaunchSpec) -> Result<libc::pid_t>
    {
        use tracing::{debug, info, trace};

        info!("Launching process: {} with args: {:?}", spec.program.display(), spec.args);

        if spec.program.as_os_str().is_empty() {
            return Err(DebuggerError::InvalidArgument("Program path cannot be empty".to_string()));
        }
        // A relative path is resolved here, against the debugger's directory: with
        // `spec.cwd` set, posix_spawn would otherwise resolve it in the child after the
        // chdir action, against a different directory than the existence check.
        let program = std::path::absolute(&spec.program)?;
        if !program.exists() {
            return Err(DebuggerError::Io(Error::new(
                ErrorKind::NotFound,
                format!("Program '{}' does not exist", spec.program.display()),
            )));
        }

        // argv[0] stays as the caller wrote it; the spawn path is the absolute one.
        let program_cstr = c_string(spec.program.as_os_str().as_bytes(), "program path")?;
        let spawn_path_cstr = c_string(program.as_os_str().as_bytes(), "program path")?;

        // argv[0] is the program itself; spec.args excludes it.
        let mut arg_cstrs = vec![program_cstr];
        for arg in &spec.args {
            arg_cstrs.push(c_string(arg.as_bytes(), "argument")?);
        }
        let mut argv: Vec<*const libc::c_char> = arg_cstrs.iter().map(|s| s.as_ptr()).collect();
        argv.push(ptr::null());

        trace!("Building environment");
        let env_cstrings = Self::build_environment(&spec.env)?;
        let mut env_ptrs: Vec<*const libc::c_char> = env_cstrings.iter().map(|s| s.as_ptr()).collect();
        env_ptrs.push(ptr::null());

        // SAFETY: `attr` and `file_actions` are initialized before use and forgotten on
        // init failure so `Drop` only destroys initialized handles; `spawn_path_cstr`,
        // `arg_cstrs`, and `env_cstrings` outlive the `posix_spawn` call and `argv`/`env_ptrs`
        // are NULL-terminated.
        unsafe {
            debug!("Initializing posix_spawn attributes");
            let mut attr = SpawnAttr(std::mem::zeroed());
            let result = ffi::posix_spawnattr_init(&raw mut attr.0);
            if result != 0 {
                // Not initialized: do not run the destructor.
                #[allow(clippy::mem_forget, reason = "never initialized, so its destructor must not run")]
                std::mem::forget(attr);
                return Err(spawn_error("initialize spawn attributes", result));
            }

            debug!("Setting POSIX_SPAWN_START_SUSPENDED flag");
            // CLOEXEC_DEFAULT: the child gets only fds 0-2 (see "Descriptor inheritance").
            let mut flags = ffi::spawn_flags::POSIX_SPAWN_START_SUSPENDED | ffi::spawn_flags::POSIX_SPAWN_CLOEXEC_DEFAULT;
            match spec.process_group {
                Some(ProcessGroup::New) => {
                    // SAFETY: `attr` was initialized above; group 0 makes the child its own group leader.
                    let result = ffi::posix_spawnattr_setpgroup(&raw mut attr.0, 0);
                    if result != 0 {
                        return Err(spawn_error("set process group", result));
                    }
                    flags |= ffi::spawn_flags::POSIX_SPAWN_SETPGROUP;
                }
                // The child leads a new session and its group (`setsid`).
                Some(ProcessGroup::NewSession) => flags |= ffi::spawn_flags::POSIX_SPAWN_SETSID,
                None => {}
            }
            // The program starts with every signal at its default action and none blocked
            // (see "Signal state"), as it would from a shell.
            let mut every = std::mem::zeroed::<libc::sigset_t>();
            let mut none = std::mem::zeroed::<libc::sigset_t>();
            libc::sigfillset(&raw mut every);
            libc::sigemptyset(&raw mut none);
            let result = libc::posix_spawnattr_setsigdefault(&raw mut attr.0, &raw const every);
            if result != 0 {
                return Err(spawn_error("reset signal actions", result));
            }
            let result = libc::posix_spawnattr_setsigmask(&raw mut attr.0, &raw const none);
            if result != 0 {
                return Err(spawn_error("clear the signal mask", result));
            }
            flags |= ffi::spawn_flags::POSIX_SPAWN_SETSIGDEF | ffi::spawn_flags::POSIX_SPAWN_SETSIGMASK;
            let flags_result = ffi::posix_spawnattr_setflags(&raw mut attr.0, flags);
            if flags_result != 0 {
                return Err(spawn_error("set spawn flags", flags_result));
            }

            let mut actions = FileActions(std::mem::zeroed());
            let init_result = libc::posix_spawn_file_actions_init(&raw mut actions.0);
            if init_result != 0 {
                #[allow(clippy::mem_forget, reason = "never initialized, so its destructor must not run")]
                std::mem::forget(actions);
                return Err(spawn_error("initialize file actions", init_result));
            }

            Self::add_stdio(&mut actions, libc::STDIN_FILENO, &spec.stdin, "stdin")?;
            Self::add_stdio(&mut actions, libc::STDOUT_FILENO, &spec.stdout, "stdout")?;
            Self::add_stdio(&mut actions, libc::STDERR_FILENO, &spec.stderr, "stderr")?;

            if let Some(cwd) = &spec.cwd {
                let cwd_cstr = c_string(cwd.as_os_str().as_bytes(), "working directory")?;
                let result = ffi::posix_spawn_file_actions_addchdir_np(&raw mut actions.0, cwd_cstr.as_ptr());
                if result != 0 {
                    return Err(spawn_error("set the working directory", result));
                }
            }

            trace!("Calling posix_spawn");
            let mut pid: libc::pid_t = 0;
            let spawn_result = ffi::posix_spawn(
                &raw mut pid,
                spawn_path_cstr.as_ptr(),
                &raw const actions.0,
                &raw const attr.0, // Attributes with the START_SUSPENDED flag
                argv.as_ptr(),
                env_ptrs.as_ptr(),
            );

            if spawn_result != 0 {
                return Err(spawn_error(
                    &format!("spawn process '{}'", spec.program.display()),
                    spawn_result,
                ));
            }

            info!("Successfully spawned process with PID: {}", pid);
            Ok(pid)
        }
    }
}

/// Reaping ownership for one launched child. A PID alone never grants a wait.
///
/// The backend owns it while tracing, and detach transfers it to harness cleanup.
/// Clones share the same state; a terminal parent wait consumes it exactly once.
#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct ChildCleanup(std::sync::Arc<std::sync::Mutex<ChildState>>);

#[derive(Debug, Default)]
struct ChildState
{
    pid: Option<libc::pid_t>,
    detached: bool,
    remaining: usize,
}

impl ChildCleanup
{
    pub(crate) fn launched(&self, pid: libc::pid_t)
    {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = ChildState {
            pid: Some(pid),
            detached: false,
            remaining: 1,
        };
    }

    pub(crate) fn traced(&self)
    {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remaining = 2;
    }

    /// Called by the sole watcher after each terminal wait. The first wait hands a
    /// traced child back to its parent; the second consumes the launch parent's claim.
    pub(crate) fn terminal_wait(&self) -> bool
    {
        let mut child = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        child.remaining = child.remaining.saturating_sub(1);
        if child.remaining == 0 {
            child.pid = None;
            true
        } else {
            false
        }
    }

    pub(crate) fn reaped(&self)
    {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pid = None;
    }

    pub(crate) fn detach(&self, still_traced: bool)
    {
        let mut child = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        child.detached = true;
        if !still_traced {
            // PT_DETACH removes the tracer claim; only the parent's wait remains.
            child.remaining = 1;
        }
    }

    /// Reap only if detach transferred an unreaped child to this handle. Returns
    /// false without calling waitpid when the backend owns it or already reaped it.
    ///
    /// # Errors
    /// Returns an OS error if waiting fails or the child does not exit within two seconds.
    pub fn reap(&self) -> ferros_core::backend::BackendResult<bool>
    {
        let mut child = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pid) = child.pid.filter(|_| child.detached) else {
            return Ok(false);
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let mut status = 0;
            // SAFETY: detach transferred this child's unreaped parent claim to us.
            let result = unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) };
            if result == pid && (libc::WIFEXITED(status) || libc::WIFSIGNALED(status)) {
                child.remaining -= 1;
                if child.remaining == 0 {
                    child.pid = None;
                    return Ok(true);
                }
            }
            if result < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ECHILD) {
                    child.pid = None;
                    return Ok(true);
                }
                if err.raw_os_error() != Some(libc::EINTR) {
                    return Err(crate::task::backend_error(err.into()));
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(ferros_core::backend::BackendError::Os {
                    code: i64::from(libc::ETIMEDOUT),
                    message: format!("timed out reaping detached child {pid}"),
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

/// Collect all tracer/parent statuses, ignoring intermediate ptrace stops. A successful
/// wait does not necessarily mean reaped: Darwin can return the same child to its parent.
/// A `timeout` too long to add to now (`Duration::MAX`) has no deadline.
pub(crate) fn reap_child(pid: libc::pid_t, timeout: std::time::Duration) -> ferros_core::backend::BackendResult<()>
{
    let deadline = std::time::Instant::now().checked_add(timeout);
    loop {
        let mut status = 0;
        // SAFETY: status is writable; WNOHANG only collects children of this process.
        let result = unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) };
        if result < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ECHILD) {
                return Ok(());
            }
            if err.raw_os_error() != Some(libc::EINTR) {
                return Err(crate::task::backend_error(err.into()));
            }
        }
        if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            return Err(ferros_core::backend::BackendError::Os {
                code: i64::from(libc::ETIMEDOUT),
                message: format!("timed out reaping child {pid}"),
            });
        }
        if result <= 0 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Look up a process's group ID using `getpgid`.
///
/// # Errors
/// Returns an OS error if `pid` does not name an accessible process.
pub fn process_group(pid: ferros_core::ProcessId) -> std::io::Result<ferros_core::ProcessId>
{
    let pid = libc::pid_t::try_from(pid.raw()).map_err(|_| Error::other("process ID out of range"))?;
    // SAFETY: getpgid takes a process ID and retains no pointers.
    let group = unsafe { libc::getpgid(pid) };
    u32::try_from(group)
        .map(ferros_core::ProcessId::new)
        .map_err(|_| Error::last_os_error())
}

/// Captures a launched program's stdout and stderr through two anonymous pipes
/// ([`ferros_core::backend::StdioCapture`]).
///
/// Each launch opens two OS pipes (`std::io::pipe`). Their descriptors become
/// close-on-exec only in a second step after `pipe()`; the launch's
/// `POSIX_SPAWN_CLOEXEC_DEFAULT` (module docs, "Descriptor inheritance") keeps a
/// concurrent launch on another thread from inheriting them in that window. Both read
/// and write ends (and the probe duplicates) are moved above descriptor 2 so a closed
/// standard descriptor in the debugger stays closed (and is not inherited by `Inherit`)
/// and so `adddup2` in the child always has `source_fd != target_fd`. The debugger keeps
/// the write ends alive in `launch_guard` until `posix_spawn` returns so a reader cannot
/// see end of file before the child duplicates them. The child's descriptors are
/// connected by `posix_spawn` via `adddup2` ([`StdioSpec::Descriptor`]) before `exec`
/// closes every other inherited descriptor; dropping `launch_guard` then leaves the child
/// as the sole writer.
///
/// When the debugger detaches the program, its [`OutputHandoff`](ferros_core::backend::OutputHandoff)
/// hands each pipe to a `/bin/cat` that outlives the debugger (`PipeHandoff`), so the
/// program's writes do not fail with `SIGPIPE` once the debugger exits.
///
/// Unlike macOS named FIFOs—where `poll` and `kqueue` `EVFILT_READ` can miss wakeups
/// while a writer is blocked in a large write—anonymous pipes wake `poll` reliably, so no
/// polling timer is needed (0 Hz idle wakeup rate).
#[derive(Debug, Default)]
pub struct PipeCapture
{
    wakeups: ProbeWakeups,
}

impl PipeCapture
{
    /// A capture that makes pipes at each launch.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// The counter of this capture's probe wakeups. Test support.
    #[doc(hidden)]
    #[must_use]
    pub fn wakeups(&self) -> ProbeWakeups
    {
        self.wakeups.clone()
    }
}

/// The [`StreamProbe`](ferros_core::backend::StreamProbe) of a pipe: a duplicate of
/// its read descriptor, asked with `ioctl(FIONREAD)` and a blocking `poll`. It never
/// reads. A pty master uses it too, asked with `ioctl(TIOCOUTQ)` ([`crate::pty`]).
///
/// [`wait_readable`] blocks in `poll` with an infinite timeout (`-1`), so an idle stream
/// has a 0 Hz wakeup rate (waking only on `POLLIN`, `POLLHUP`, or `EINTR`).
///
/// [`wait_readable`]: ferros_core::backend::StreamProbe::wait_readable
pub(crate) struct PipeProbe
{
    fd: std::os::fd::OwnedFd,
    /// The `ioctl` that counts unread bytes: `FIONREAD` on a pipe, `TIOCOUTQ` on a pty
    /// master (whose `FIONREAD` counts the program's unread input instead).
    unread_request: libc::c_ulong,
    /// How many times `poll` has returned in [`wait_readable`](ferros_core::backend::StreamProbe::wait_readable).
    wakeups: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl PipeProbe
{
    /// A probe of `fd` that counts unread bytes with `unread_request`.
    pub(crate) fn with_request(
        fd: &impl std::os::fd::AsRawFd,
        unread_request: libc::c_ulong,
        wakeups: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> std::io::Result<Self>
    {
        Ok(Self {
            fd: duplicate_above_stdio(fd)?,
            unread_request,
            wakeups,
        })
    }
}

/// A close-on-exec duplicate of `fd`, above descriptor 2, so a closed standard
/// descriptor in the debugger stays closed and is not inherited by a launched child.
pub(crate) fn duplicate_above_stdio(fd: &impl std::os::fd::AsRawFd) -> std::io::Result<std::os::fd::OwnedFd>
{
    use std::os::fd::{FromRawFd as _, OwnedFd};

    // SAFETY: F_DUPFD_CLOEXEC duplicates an open descriptor the caller holds; the result is new.
    let duplicate = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, libc::STDERR_FILENO + 1) };
    if duplicate < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: `duplicate` is a freshly duplicated descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

/// Program that reads a detached launch's captured stream once the debugger is gone.
const DRAINER: &str = "/bin/cat";

/// The [`OutputHandoff`](ferros_core::backend::OutputHandoff) of a [`PipeCapture`]
/// launch: duplicates of both pipes' read ends.
///
/// [`hand_off`](ferros_core::backend::OutputHandoff::hand_off) spawns one `/bin/cat` per
/// pipe with that read end as its stdin and `/dev/null` as stdout and stderr, in a
/// process group of its own. Each reads and discards until every writer has closed (the
/// detached program and its descendants), then exits, so the program's writes never
/// meet a pipe without a reader, whether or not the debugger still runs (issue #749). A
/// thread reaps each drainer while the debugger runs; after it exits, launchd does.
struct PipeHandoff
{
    readers: [std::os::fd::OwnedFd; 2],
}

impl ferros_core::backend::OutputHandoff for PipeHandoff
{
    fn hand_off(self: Box<Self>) -> std::io::Result<()>
    {
        for reader in &self.readers {
            drain_in_background(reader)?;
        }
        // Dropping `self` closes the debugger's duplicates; the drainers hold their own.
        Ok(())
    }
}

/// Start a [`DRAINER`] reading `reader` until every writer closed, and a thread that reaps
/// it while the debugger runs (see [`PipeHandoff`]).
pub(crate) fn drain_in_background(reader: &std::os::fd::OwnedFd) -> std::io::Result<()>
{
    let pid = spawn_drainer(reader)?;
    let reaper = std::thread::Builder::new()
        .name("ferros-drainer-reap".to_owned())
        .spawn(move || {
            let mut status = 0;
            // SAFETY: `pid` is this process's own child, waited for only here.
            while unsafe { libc::waitpid(pid, &raw mut status, 0) } < 0
                && Error::last_os_error().kind() == ErrorKind::Interrupted
            {}
        });
    if let Err(error) = reaper {
        // The drainer still runs; it stays a zombie until the debugger exits.
        tracing::warn!("cannot start the thread that reaps output drainer {pid}: {error}");
    }
    Ok(())
}

/// Start [`DRAINER`] reading `reader` (see [`PipeHandoff`]); returns its pid.
fn spawn_drainer(reader: &std::os::fd::OwnedFd) -> std::io::Result<libc::pid_t>
{
    use std::os::fd::AsRawFd as _;

    let path = CString::new(DRAINER).map_err(Error::other)?;
    let null = CString::new("/dev/null").map_err(Error::other)?;
    let argv = [path.as_ptr(), ptr::null()];
    let envp = [ptr::null()];
    let failure = |what: &str, result: c_int| {
        let error = Error::from_raw_os_error(result);
        Error::new(error.kind(), format!("output drainer: {what}: {error}"))
    };
    let check = |what: &str, result: c_int| if result == 0 { Ok(()) } else { Err(failure(what, result)) };
    // SAFETY: `attr` and `actions` are initialized before use and forgotten on init
    // failure, so `Drop` only destroys initialized handles; `path`, `null`, `argv` and
    // `envp` outlive the `posix_spawn` call, and `argv` and `envp` are NULL-terminated.
    unsafe {
        let mut attr = SpawnAttr(std::mem::zeroed());
        let result = ffi::posix_spawnattr_init(&raw mut attr.0);
        if result != 0 {
            #[allow(clippy::mem_forget, reason = "never initialized, so its destructor must not run")]
            std::mem::forget(attr);
            return Err(failure("initialize spawn attributes", result));
        }
        // Only fds 0-2, a group of its own (not stopped or hung up with the debugger's),
        // default signal actions and an empty mask.
        let mut every = std::mem::zeroed::<libc::sigset_t>();
        let mut none = std::mem::zeroed::<libc::sigset_t>();
        libc::sigfillset(&raw mut every);
        libc::sigemptyset(&raw mut none);
        check(
            "reset signal actions",
            libc::posix_spawnattr_setsigdefault(&raw mut attr.0, &raw const every),
        )?;
        check(
            "clear the signal mask",
            libc::posix_spawnattr_setsigmask(&raw mut attr.0, &raw const none),
        )?;
        check("set process group", ffi::posix_spawnattr_setpgroup(&raw mut attr.0, 0))?;
        let flags = ffi::spawn_flags::POSIX_SPAWN_CLOEXEC_DEFAULT
            | ffi::spawn_flags::POSIX_SPAWN_SETPGROUP
            | ffi::spawn_flags::POSIX_SPAWN_SETSIGDEF
            | ffi::spawn_flags::POSIX_SPAWN_SETSIGMASK;
        check("set spawn flags", ffi::posix_spawnattr_setflags(&raw mut attr.0, flags))?;

        let mut actions = FileActions(std::mem::zeroed());
        let result = libc::posix_spawn_file_actions_init(&raw mut actions.0);
        if result != 0 {
            #[allow(clippy::mem_forget, reason = "never initialized, so its destructor must not run")]
            std::mem::forget(actions);
            return Err(failure("initialize file actions", result));
        }
        // `reader` is above 2, so `adddup2` always clears close-on-exec on stdin.
        check(
            "connect stdin",
            libc::posix_spawn_file_actions_adddup2(&raw mut actions.0, reader.as_raw_fd(), libc::STDIN_FILENO),
        )?;
        for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            check(
                "connect /dev/null",
                libc::posix_spawn_file_actions_addopen(&raw mut actions.0, fd, null.as_ptr(), libc::O_WRONLY, 0),
            )?;
        }
        let mut pid: libc::pid_t = 0;
        check(
            "spawn /bin/cat",
            ffi::posix_spawn(
                &raw mut pid,
                path.as_ptr(),
                &raw const actions.0,
                &raw const attr.0,
                argv.as_ptr(),
                envp.as_ptr(),
            ),
        )?;
        Ok(pid)
    }
}

/// Counts how often a [`PipeCapture`] stream's probe returned from `poll`, to show that an
/// idle stream does not wake on a timer. Test support, not a stable interface.
#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct ProbeWakeups(pub(crate) std::sync::Arc<std::sync::atomic::AtomicU64>);

impl ProbeWakeups
{
    /// Returns from `poll` so far, across both streams of every capture opened with it.
    #[must_use]
    pub fn count(&self) -> u64
    {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Move a pipe descriptor above 2 (close-on-exec), closing the low original if moved.
///
/// Keeping pipe ends above 2 prevents `Inherit` stdin/stdout/stderr from seeing a
/// newly allocated pipe end at a closed standard descriptor, and guarantees `adddup2`
/// in the child always has `source_fd != target_fd`.
fn above_stdio<T>(stream: T) -> std::io::Result<T>
where
    T: std::os::fd::AsRawFd + From<std::os::fd::OwnedFd>,
{
    use std::os::fd::{FromRawFd as _, OwnedFd};

    if stream.as_raw_fd() > libc::STDERR_FILENO {
        return Ok(stream);
    }
    // SAFETY: F_DUPFD_CLOEXEC duplicates an open descriptor we own; the result is new.
    let fd = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_DUPFD_CLOEXEC, libc::STDERR_FILENO + 1) };
    if fd < 0 {
        return Err(Error::last_os_error());
    }
    // Dropping `stream` closes the low original descriptor.
    // SAFETY: `fd` is a freshly duplicated descriptor that nothing else owns.
    Ok(T::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

impl ferros_core::backend::StreamProbe for PipeProbe
{
    fn unread(&self) -> std::io::Result<usize>
    {
        use std::os::fd::AsRawFd as _;

        let mut unread: c_int = 0;
        // SAFETY: the descriptor is open for the probe's lifetime; FIONREAD and TIOCOUTQ
        // store an int through the pointer, which points at `unread`.
        if unsafe { libc::ioctl(self.fd.as_raw_fd(), self.unread_request, &raw mut unread) } < 0 {
            return Err(Error::last_os_error());
        }
        Ok(usize::try_from(unread).unwrap_or(0))
    }

    fn wait_readable(&self) -> std::io::Result<()>
    {
        use std::os::fd::AsRawFd as _;

        let mut entry = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            entry.revents = 0;
            // SAFETY: `entry` is one valid pollfd for the descriptor the probe owns.
            let ready = unsafe { libc::poll(&raw mut entry, 1, -1) };
            let error = Error::last_os_error();
            self.wakeups.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // With an infinite timeout `poll` never returns 0.
            if ready > 0 {
                // Readable, hung up (every writer closed) or an error: a read returns.
                return Ok(());
            }
            if error.kind() != ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

impl ferros_core::backend::StdioCapture for PipeCapture
{
    fn open(&mut self) -> std::io::Result<ferros_core::backend::CaptureEndpoints>
    {
        use std::os::fd::AsRawFd as _;

        use ferros_core::backend::{CaptureEndpoints, CapturedStream};

        let (stdout_reader, stdout_writer) = std::io::pipe()?;
        let (stderr_reader, stderr_writer) = std::io::pipe()?;
        let stdout_reader = above_stdio(stdout_reader)?;
        let stdout_writer = above_stdio(stdout_writer)?;
        let stderr_reader = above_stdio(stderr_reader)?;
        let stderr_writer = above_stdio(stderr_writer)?;
        let stdout_probe = PipeProbe::with_request(&stdout_reader, libc::FIONREAD, self.wakeups.0.clone())?;
        let stderr_probe = PipeProbe::with_request(&stderr_reader, libc::FIONREAD, self.wakeups.0.clone())?;
        let handoff = PipeHandoff {
            readers: [duplicate_above_stdio(&stdout_reader)?, duplicate_above_stdio(&stderr_reader)?],
        };
        let stdout_spec = StdioSpec::Descriptor(stdout_writer.as_raw_fd());
        let stderr_spec = StdioSpec::Descriptor(stderr_writer.as_raw_fd());
        Ok(CaptureEndpoints {
            stdout: CapturedStream {
                spec: stdout_spec,
                reader: Box::new(stdout_reader),
                probe: Some(Box::new(stdout_probe)),
            },
            stderr: CapturedStream {
                spec: stderr_spec,
                reader: Box::new(stderr_reader),
                probe: Some(Box::new(stderr_probe)),
            },
            stdin: None,
            launch_guard: Box::new([stdout_writer, stderr_writer]),
            handoff: Some(Box::new(handoff)),
        })
    }
}

#[cfg(test)]
mod pipe_tests
{
    use std::io::{Read as _, Write as _};

    use ferros_core::backend::{StdioCapture as _, StdioSpec};

    use super::PipeCapture;

    #[test]
    fn a_pipe_reader_sees_what_is_written_then_end_of_file()
    {
        let mut endpoints = PipeCapture::new().open().expect("open");
        let StdioSpec::Descriptor(fd) = endpoints.stdout.spec else {
            panic!("a descriptor spec: {:?}", endpoints.stdout.spec);
        };
        let mut program_end = std::fs::OpenOptions::new()
            .write(true)
            .open(format!("/dev/fd/{fd}"))
            .expect("writer");
        drop(endpoints.launch_guard);
        program_end.write_all(b"hello").expect("write");
        drop(program_end);
        let mut text = String::new();
        endpoints.stdout.reader.read_to_string(&mut text).expect("read");
        assert_eq!(text, "hello");
        // Nobody opened stderr's write end: end of file once the guard is gone.
        let mut nothing = Vec::new();
        endpoints.stderr.reader.read_to_end(&mut nothing).expect("read stderr");
        assert!(nothing.is_empty());
    }

    /// Set in the child process that runs [`closed_stdio_body`].
    const CLOSED_STDIO_CHILD: &str = "FERROS_CLOSED_STDIO_CHILD";

    /// Closing fds 0-2 is process-wide state: under plain `cargo test` it would race the
    /// other tests of this binary on their threads. So the test re-runs itself, alone and
    /// single-threaded, in a child process, and only that child closes them.
    #[test]
    fn closed_stdio_fds_stay_closed_and_captured_streams_survive_exec()
    {
        if std::env::var_os(CLOSED_STDIO_CHILD).is_some() {
            closed_stdio_body();
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "launch::pipe_tests::closed_stdio_fds_stay_closed_and_captured_streams_survive_exec",
                "--exact",
                "--test-threads=1",
            ])
            .env(CLOSED_STDIO_CHILD, "1")
            .output()
            .expect("run the test in a child process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "child run failed: {}\nstdout:\n{stdout}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn closed_stdio_body()
    {
        use ferros_core::backend::LaunchSpec;

        struct RestoreStdio([Option<libc::c_int>; 3]);
        impl Drop for RestoreStdio
        {
            fn drop(&mut self)
            {
                for (target, saved) in self.0.iter().enumerate() {
                    if let Some(fd) = saved {
                        // SAFETY: `fd` is a valid duplicate of the original standard fd.
                        unsafe {
                            let _ = libc::dup2(*fd, target as libc::c_int);
                            let _ = libc::close(*fd);
                        }
                    }
                }
            }
        }

        let mut saved = [None; 3];
        for (target, slot) in saved.iter_mut().enumerate() {
            // SAFETY: F_DUPFD_CLOEXEC duplicates an open descriptor; EBADF if already closed.
            let dup = unsafe { libc::fcntl(target as libc::c_int, libc::F_DUPFD_CLOEXEC, libc::STDERR_FILENO + 1) };
            if dup >= 0 {
                *slot = Some(dup);
            }
            // SAFETY: closing standard fds for the duration of this test.
            unsafe {
                let _ = libc::close(target as libc::c_int);
            }
        }
        let _restore = RestoreStdio(saved);

        let mut endpoints = PipeCapture::new().open().expect("open");

        // All three standard descriptors must remain closed after opening pipes and probes.
        for fd in 0..=2 {
            // SAFETY: F_GETFD only queries the descriptor table.
            let res = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(res < 0, "fd {fd} was unexpectedly occupied after PipeCapture::open");
        }
        assert!(matches!(endpoints.stdout.spec, StdioSpec::Descriptor(fd) if fd > 2));
        assert!(matches!(endpoints.stderr.spec, StdioSpec::Descriptor(fd) if fd > 2));

        let spec = LaunchSpec::new("/bin/sh")
            .arg("-c")
            .arg("read line <&0 2>/dev/null; echo \"stdin:$?\"; echo out; echo err >&2")
            .stdin(StdioSpec::Inherit)
            .stdout(endpoints.stdout.spec)
            .stderr(endpoints.stderr.spec);
        let pid = super::LaunchManager::launch(&spec).expect("launch");
        drop(endpoints.launch_guard);

        // SAFETY: `pid` is a suspended child we just spawned; SIGCONT resumes it.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
        let mut status: libc::c_int = 0;
        // SAFETY: `pid` is our direct child.
        let waited = unsafe { libc::waitpid(pid, &raw mut status, 0) };
        assert_eq!(waited, pid);
        assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, "status={status}");

        let mut out = String::new();
        endpoints.stdout.reader.read_to_string(&mut out).expect("read stdout");
        let mut err = String::new();
        endpoints.stderr.reader.read_to_string(&mut err).expect("read stderr");

        assert!(
            out.starts_with("stdin:") && !out.starts_with("stdin:0\n") && out.ends_with("\nout\n"),
            "unexpected stdout: {out:?}"
        );
        assert_eq!(err, "err\n");
    }
}

#[cfg(test)]
mod cleanup_tests
{
    use super::ChildCleanup;

    #[test]
    fn only_detach_transfers_an_unreaped_child()
    {
        let child = ChildCleanup::default();
        assert!(!child.reap().expect("empty handle"));
        child.launched(123);
        child.traced();
        assert!(!child.reap().expect("backend owns child"));
        assert!(!child.terminal_wait());
        assert!(child.terminal_wait());
        child.detach(false);
        // Even after detach, a reaped child cannot authorize a wait on its old pid.
        assert!(!child.reap().expect("already reaped"));
        assert!(!child.reap().expect("clone shares consumption"));
    }
}
