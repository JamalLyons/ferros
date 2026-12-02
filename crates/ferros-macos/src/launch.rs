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
//! - **posix_spawn_file_actions_addopen()**: Connect stdin/stdout/stderr to a path or `/dev/null`
//! - **posix_spawn_file_actions_addchdir_np()**: Set the working directory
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
        unsafe {
            let _ = ffi::posix_spawnattr_destroy(&mut self.0);
        }
    }
}

/// Owns an initialized `posix_spawn_file_actions_t` and destroys it on drop.
struct FileActions(libc::posix_spawn_file_actions_t);

impl Drop for FileActions
{
    fn drop(&mut self)
    {
        unsafe {
            let _ = libc::posix_spawn_file_actions_destroy(&mut self.0);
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
    /// `Inherit` adds nothing. `Null` opens `/dev/null`. `Path` opens the path, for
    /// writing (created if missing, appended to) on stdout and stderr and for reading on
    /// stdin.
    fn add_stdio(actions: &mut FileActions, fd: c_int, spec: &StdioSpec, name: &str) -> Result<()>
    {
        let path: &Path = match spec {
            StdioSpec::Inherit => return Ok(()),
            StdioSpec::Null => Path::new("/dev/null"),
            StdioSpec::Path(path) => path,
        };
        let flags = if fd == libc::STDIN_FILENO {
            libc::O_RDONLY
        } else {
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND
        };
        let path = c_string(path.as_os_str().as_bytes(), "stdio path")?;
        let result = unsafe { libc::posix_spawn_file_actions_addopen(&mut actions.0, fd, path.as_ptr(), flags, 0o644) };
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
        let mut arg_cstrs = vec![program_cstr.clone()];
        for arg in &spec.args {
            arg_cstrs.push(c_string(arg.as_bytes(), "argument")?);
        }
        let mut argv: Vec<*const libc::c_char> = arg_cstrs.iter().map(|s| s.as_ptr()).collect();
        argv.push(ptr::null());

        trace!("Building environment");
        let env_cstrings = Self::build_environment(&spec.env)?;
        let mut env_ptrs: Vec<*const libc::c_char> = env_cstrings.iter().map(|s| s.as_ptr()).collect();
        env_ptrs.push(ptr::null());

        unsafe {
            debug!("Initializing posix_spawn attributes");
            let mut attr = SpawnAttr(std::mem::zeroed());
            let result = ffi::posix_spawnattr_init(&mut attr.0);
            if result != 0 {
                // Not initialized: do not run the destructor.
                std::mem::forget(attr);
                return Err(spawn_error("initialize spawn attributes", result));
            }

            debug!("Setting POSIX_SPAWN_START_SUSPENDED flag");
            let mut flags = ffi::spawn_flags::POSIX_SPAWN_START_SUSPENDED;
            if spec.process_group == Some(ProcessGroup::New) {
                // SAFETY: `attr` was initialized above; group 0 makes the child its own group leader.
                let result = ffi::posix_spawnattr_setpgroup(&mut attr.0, 0);
                if result != 0 {
                    return Err(spawn_error("set process group", result));
                }
                flags |= ffi::spawn_flags::POSIX_SPAWN_SETPGROUP;
            }
            let flags_result = ffi::posix_spawnattr_setflags(&mut attr.0, flags);
            if flags_result != 0 {
                return Err(spawn_error("set spawn flags", flags_result));
            }

            let mut actions = FileActions(std::mem::zeroed());
            let init_result = libc::posix_spawn_file_actions_init(&mut actions.0);
            if init_result != 0 {
                std::mem::forget(actions);
                return Err(spawn_error("initialize file actions", init_result));
            }

            Self::add_stdio(&mut actions, libc::STDIN_FILENO, &spec.stdin, "stdin")?;
            Self::add_stdio(&mut actions, libc::STDOUT_FILENO, &spec.stdout, "stdout")?;
            Self::add_stdio(&mut actions, libc::STDERR_FILENO, &spec.stderr, "stderr")?;

            if let Some(cwd) = &spec.cwd {
                let cwd_cstr = c_string(cwd.as_os_str().as_bytes(), "working directory")?;
                let result = ffi::posix_spawn_file_actions_addchdir_np(&mut actions.0, cwd_cstr.as_ptr());
                if result != 0 {
                    return Err(spawn_error("set the working directory", result));
                }
            }

            trace!("Calling posix_spawn");
            let mut pid: libc::pid_t = 0;
            let spawn_result = ffi::posix_spawn(
                &mut pid,
                spawn_path_cstr.as_ptr(),
                &actions.0,
                &attr.0, // Attributes with the START_SUSPENDED flag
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
            let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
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
pub(crate) fn reap_child(pid: libc::pid_t, timeout: std::time::Duration) -> ferros_core::backend::BackendResult<()>
{
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let mut status = 0;
        // SAFETY: status is writable; WNOHANG only collects children of this process.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if result < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ECHILD) {
                return Ok(());
            }
            if err.raw_os_error() != Some(libc::EINTR) {
                return Err(crate::task::backend_error(err.into()));
            }
        }
        if std::time::Instant::now() >= deadline {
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

/// Look up a process's group ID using `getpgid`.
///
/// # Errors
/// Returns an OS error if `pid` does not name an accessible process.
pub fn process_group(pid: ferros_core::ProcessId) -> std::io::Result<ferros_core::ProcessId>
{
    let pid = libc::pid_t::try_from(pid.0).map_err(|_| Error::other("process ID out of range"))?;
    // SAFETY: getpgid takes a process ID and retains no pointers.
    let group = unsafe { libc::getpgid(pid) };
    u32::try_from(group)
        .map(ferros_core::ProcessId)
        .map_err(|_| Error::last_os_error())
}

/// Captures a launched program's stdout and stderr through two FIFOs
/// ([`ferros_core::controller::StdioCapture`]).
///
/// Each launch gets a fresh private directory (mode 0700) under the temporary directory
/// holding two FIFOs. The debugger opens the read end of each, and a write end it keeps
/// until the launch returned, so a reader cannot see end of file before the program has
/// opened its own end. The program's descriptors are opened by `posix_spawn` from the
/// paths ([`StdioSpec::Path`]); once it returned, the paths are removed and only the
/// open descriptors remain. Every descriptor the debugger opens is close-on-exec, so no
/// program inherits a writer that would hold a reader open.
#[derive(Debug, Default)]
pub struct FifoCapture;

impl FifoCapture
{
    /// A capture that makes FIFOs at each launch.
    #[must_use]
    pub fn new() -> Self
    {
        Self
    }
}

/// What a [`FifoCapture`] launch holds until the program has its ends: the write ends
/// and the directory, removed on drop.
struct FifoLaunch
{
    _writers: [std::fs::File; 2],
    directory: std::path::PathBuf,
}

impl Drop for FifoLaunch
{
    fn drop(&mut self)
    {
        if let Err(error) = std::fs::remove_dir_all(&self.directory) {
            tracing::warn!("removing {}: {error}", self.directory.display());
        }
    }
}

/// A fresh private directory under the temporary directory (`mkdtemp`).
fn private_directory() -> std::io::Result<std::path::PathBuf>
{
    let template = std::env::temp_dir().join("ferros-stdio-XXXXXX");
    let mut template = template.into_os_string().into_vec();
    template.push(0);
    // SAFETY: `template` is a NUL-terminated buffer that mkdtemp rewrites in place.
    let made = unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) };
    if made.is_null() {
        return Err(Error::last_os_error());
    }
    template.pop();
    Ok(std::path::PathBuf::from(OsString::from_vec(template)))
}

/// Make a FIFO at `path` (owner read and write only).
fn make_fifo(path: &Path) -> std::io::Result<()>
{
    let path = CString::new(path.as_os_str().as_bytes()).map_err(Error::other)?;
    // SAFETY: `path` is NUL-terminated and outlives the call.
    if unsafe { libc::mkfifo(path.as_ptr(), 0o600) } == 0 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

/// Open the FIFO at `path`: its read end (blocking, without waiting for a writer), then
/// a write end. Both are close-on-exec (as every `std::fs` open is).
fn open_fifo(path: &Path) -> std::io::Result<(std::fs::File, std::fs::File)>
{
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    // Without O_NONBLOCK, opening the read end waits for a writer.
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let fd = reader.as_raw_fd();
    // SAFETY: `fd` is the open descriptor of `reader`; fcntl reads and sets its flags.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) < 0 {
            return Err(Error::last_os_error());
        }
    }
    let writer = std::fs::OpenOptions::new().write(true).open(path)?;
    Ok((reader, writer))
}

/// The [`StreamProbe`](ferros_core::controller::StreamProbe) of a FIFO: a duplicate of
/// its read descriptor, asked with `ioctl(FIONREAD)` and `poll`. It never reads.
///
/// `poll` (and kqueue) on a FIFO can miss the wakeup for bytes that arrive while it
/// waits, notably while the writer is blocked in a write larger than the buffer; the
/// check made when `poll` is called is reliable. So [`wait_readable`] polls in slices of
/// [`FIFO_POLL_SLICE_MS`] and checks `FIONREAD` between them: a lost wakeup costs at most
/// one slice. Measured on macOS 27 (`FIONREAD` reported 8192 unread while a blocking
/// `poll` timed out).
///
/// [`wait_readable`]: ferros_core::controller::StreamProbe::wait_readable
struct FifoProbe(std::os::fd::OwnedFd);

/// Longest single `poll` of [`FifoProbe::wait_readable`](ferros_core::controller::StreamProbe::wait_readable).
const FIFO_POLL_SLICE_MS: c_int = 10;

impl FifoProbe
{
    fn of(reader: &std::fs::File) -> std::io::Result<Self>
    {
        use std::os::fd::AsFd as _;

        // `try_clone_to_owned` duplicates close-on-exec (F_DUPFD_CLOEXEC).
        Ok(Self(reader.as_fd().try_clone_to_owned()?))
    }
}

impl ferros_core::controller::StreamProbe for FifoProbe
{
    fn unread(&self) -> std::io::Result<usize>
    {
        use std::os::fd::AsRawFd as _;

        let mut unread: c_int = 0;
        // SAFETY: the descriptor is open for the probe's lifetime; FIONREAD stores an
        // int through the pointer, which points at `unread`.
        if unsafe { libc::ioctl(self.0.as_raw_fd(), libc::FIONREAD, &raw mut unread) } < 0 {
            return Err(Error::last_os_error());
        }
        Ok(usize::try_from(unread).unwrap_or(0))
    }

    fn wait_readable(&self) -> std::io::Result<()>
    {
        use std::os::fd::AsRawFd as _;

        let mut entry = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            if self.unread()? > 0 {
                return Ok(());
            }
            entry.revents = 0;
            // SAFETY: `entry` is one valid pollfd for the descriptor the probe owns.
            match unsafe { libc::poll(&raw mut entry, 1, FIFO_POLL_SLICE_MS) } {
                // Readable, hung up (every writer closed) or an error: a read returns.
                ready if ready > 0 => return Ok(()),
                // The slice ended: look again (a wakeup may have been lost).
                0 => {}
                _ => {
                    let error = Error::last_os_error();
                    if error.kind() != ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
    }
}

impl ferros_core::controller::StdioCapture for FifoCapture
{
    fn open(&mut self) -> std::io::Result<ferros_core::controller::CaptureEndpoints>
    {
        use ferros_core::controller::{CaptureEndpoints, CapturedStream};

        let directory = private_directory()?;
        let stdout_path = directory.join("stdout");
        let stderr_path = directory.join("stderr");
        let opened = make_fifo(&stdout_path)
            .and_then(|()| make_fifo(&stderr_path))
            .and_then(|()| Ok((open_fifo(&stdout_path)?, open_fifo(&stderr_path)?)));
        let ((stdout, stdout_writer), (stderr, stderr_writer)) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&directory);
                return Err(error);
            }
        };
        let probes = FifoProbe::of(&stdout).and_then(|out| Ok((out, FifoProbe::of(&stderr)?)));
        let (stdout_probe, stderr_probe) = match probes {
            Ok(probes) => probes,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&directory);
                return Err(error);
            }
        };
        Ok(CaptureEndpoints {
            stdout: CapturedStream {
                spec: StdioSpec::Path(stdout_path),
                reader: Box::new(stdout),
                probe: Some(Box::new(stdout_probe)),
            },
            stderr: CapturedStream {
                spec: StdioSpec::Path(stderr_path),
                reader: Box::new(stderr),
                probe: Some(Box::new(stderr_probe)),
            },
            launch_guard: Box::new(FifoLaunch {
                _writers: [stdout_writer, stderr_writer],
                directory,
            }),
        })
    }
}

#[cfg(test)]
mod fifo_tests
{
    use std::io::{Read as _, Write as _};

    use ferros_core::backend::StdioSpec;
    use ferros_core::controller::StdioCapture as _;

    use super::FifoCapture;

    #[test]
    fn a_fifo_reader_sees_what_is_written_then_end_of_file()
    {
        let mut endpoints = FifoCapture::new().open().expect("open");
        let StdioSpec::Path(path) = &endpoints.stdout.spec else {
            panic!("a path spec: {:?}", endpoints.stdout.spec);
        };
        let directory = path.parent().expect("directory").to_path_buf();
        let mut program_end = std::fs::OpenOptions::new().write(true).open(path).expect("writer");
        drop(endpoints.launch_guard);
        assert!(!directory.exists(), "the FIFO directory outlived the launch");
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
        assert!(!child.clone().reap().expect("clone shares consumption"));
    }
}
