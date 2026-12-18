//! # Controlling terminal of a launch
//!
//! A program that leads a new session ([`ProcessGroup::NewSession`]) with a terminal as
//! its stdin path ([`StdioSpec::Path`], as [`PtyCapture`](crate::PtyCapture) launches it)
//! gets that terminal as its controlling terminal: `/dev/tty` opens, and the terminal's
//! signal keys (`^C`, `^Z`, `^\`) signal its foreground group. `posix_spawn` cannot do
//! this itself: it applies its file actions before `POSIX_SPAWN_SETSID`, and has no
//! action for `TIOCSCTTY`. So that launch forks, and the child (which allocates nothing
//! and makes only system calls: async-signal-safe ones, and Darwin's `posix_spawn`, a
//! thin wrapper of its system call) blocks every signal, calls `setsid`, opens the terminal
//! (`O_NOCTTY`), takes it with `TIOCSCTTY`, closes it, and then `posix_spawn`s the
//! program over itself with `POSIX_SPAWN_SETEXEC` and the same attributes and file
//! actions as any launch. The pid stays the child's, so the debugger is its parent and
//! reaps it; it starts suspended, with only descriptors 0 to 2 and the default signal
//! state, as every launch does (see "Descriptor inheritance" and "Signal state" in
//! [`launch`](crate::launch)).
//!
//! A terminal that is already another session's controlling terminal (the user's own,
//! say) cannot become the program's: `TIOCSCTTY` fails, and the program runs on it
//! without a controlling terminal, as `POSIX_SPAWN_SETSID` alone would leave it.
//!
//! The child reports a failed step's errno through a close-on-exec pipe; end of file on
//! that pipe means the exec happened (the program is suspended, and its task is the one
//! the debugger then takes).

use std::ffi::CStr;
use std::io::Error;
use std::path::Path;
use std::ptr;

use ferros_core::backend::{LaunchSpec, ProcessGroup, StdioSpec};
use libc::c_int;

use crate::ffi;
use crate::launch::reap_child;

/// The terminal that becomes the program's controlling terminal (see "Controlling
/// terminal"): its stdin path, when it leads a new session and that path is a
/// terminal. Opened without blocking (a FIFO would wait for a writer) and without
/// becoming the debugger's terminal.
pub(crate) fn controlling_terminal(spec: &LaunchSpec) -> Option<&Path>
{
    use std::io::IsTerminal as _;
    use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _};

    let (Some(ProcessGroup::NewSession), StdioSpec::Path(path)) = (spec.process_group, &spec.stdin) else {
        return None;
    };
    if !std::fs::metadata(path).ok()?.file_type().is_char_device() {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    file.is_terminal().then_some(path.as_path())
}

/// The step [`spawn`] reports when the program's own `posix_spawn` failed.
pub(crate) const SPAWN_STEP: &str = "spawn the program";

/// Fork a child that leads a new session with `terminal` as its controlling terminal,
/// then becomes the program (`attr` carries `POSIX_SPAWN_SETEXEC`). Returns its pid
/// once the exec happened, or the failed step and its errno (the child reaped).
///
/// # Safety
///
/// `actions` and `attr` point to an initialized `posix_spawn_file_actions_t` and
/// `posix_spawnattr_t` (with `POSIX_SPAWN_SETEXEC`); `argv` and `envp` are NULL-terminated arrays
/// of pointers to C strings that outlive the call.
pub(crate) unsafe fn spawn(
    terminal: &CStr,
    path: &CStr,
    actions: *const libc::posix_spawn_file_actions_t,
    attr: *const libc::posix_spawnattr_t,
    argv: &[*const libc::c_char],
    envp: &[*const libc::c_char],
) -> std::result::Result<libc::pid_t, (&'static str, c_int)>
{
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;

    /// Steps the child reports, by index.
    static STEPS: [&str; 3] = ["lead a new session", "open the terminal", SPAWN_STEP];

    let errno = |error: &Error| error.raw_os_error().unwrap_or(libc::EIO);
    // Close-on-exec, and closed at the exec by `POSIX_SPAWN_CLOEXEC_DEFAULT` anyway.
    let (mut reader, writer) = std::io::pipe().map_err(|e| ("make the launch pipe", errno(&e)))?;
    // Everything the child uses is made before the fork: it may not allocate.
    // SAFETY: a zeroed sigset_t is a valid argument to sigfillset, which fills it.
    let every = unsafe {
        let mut every = std::mem::zeroed::<libc::sigset_t>();
        libc::sigfillset(&raw mut every);
        every
    };
    let report = writer.as_raw_fd();

    // SAFETY: the child allocates nothing and makes only system calls (sigprocmask, setsid,
    // open, ioctl, close, posix_spawn with SETEXEC, write, _exit) on data made before the fork.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(("fork", errno(&Error::last_os_error())));
    }
    if pid == 0 {
        // SAFETY: the child of a fork; see above. Every pointer is valid in the copy.
        unsafe {
            let fail = |step: c_int, errno: c_int| -> ! {
                let message = [step, errno];
                let _ = libc::write(report, message.as_ptr().cast(), std::mem::size_of_val(&message));
                libc::_exit(127);
            };
            // A signal handler of the debugger must not run here; the spawn's
            // SETSIGMASK and SETSIGDEF give the program its own state.
            libc::sigprocmask(libc::SIG_SETMASK, &raw const every, ptr::null_mut());
            if libc::setsid() < 0 {
                fail(0, *libc::__error());
            }
            let fd = libc::open(terminal.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
            if fd < 0 {
                fail(1, *libc::__error());
            }
            // Fails when another session holds the terminal: no controlling terminal then.
            let _ = libc::ioctl(fd, libc::c_ulong::from(libc::TIOCSCTTY), 0);
            libc::close(fd);
            let result = ffi::posix_spawn(ptr::null_mut(), path.as_ptr(), actions, attr, argv.as_ptr(), envp.as_ptr());
            fail(2, result);
        }
    }

    drop(writer);
    let mut message = Vec::new();
    let failure = match reader.read_to_end(&mut message) {
        Err(error) => ("read the launch pipe", errno(&error)),
        Ok(_) if message.len() >= 8 => {
            let word = |at: usize| {
                message
                    .get(at..at + 4)
                    .and_then(|b| b.try_into().ok())
                    .map(i32::from_ne_bytes)
            };
            let step = word(0)
                .and_then(|s| usize::try_from(s).ok())
                .and_then(|s| STEPS.get(s))
                .copied();
            (step.unwrap_or("launch"), word(4).unwrap_or(libc::EIO))
        }
        Ok(_) => {
            // End of file without a report: the exec happened, unless the child died first.
            let mut status = 0;
            // SAFETY: `pid` is this process's own child; WNOHANG takes nothing while it runs.
            if unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) } != pid {
                return Ok(pid);
            }
            // The child ended before its exec without a report (a signal killed it).
            return Err(("start the program (it ended before its exec)", libc::ECHILD));
        }
    };
    // The child exits after a report; a failed read may leave it suspended at its exec.
    // SAFETY: `pid` is this process's own unreaped child.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let _ = reap_child(pid, std::time::Duration::from_secs(2));
    Err(failure)
}
