//! Process death notification and reaping for the Mach backend.
//!
//! Each traced pid has one kqueue watcher (`EVFILT_PROC`, `NOTE_EXIT | NOTE_EXITSTATUS`,
//! and `NOTE_EXEC` to explain a death that an `exec` caused, see `exception/exec.rs`).
//! The watcher alone calls `waitpid`: launch children are reaped and attached targets
//! are returned to their original parent by Darwin's tracer wait semantics. Only terminal
//! statuses become events; ptrace's intermediate signal stops are handled by the Mach
//! loop. A traced child whose original parent is this process needs both a tracer wait
//! and a parent wait; both finish before its terminal event is published. Death is marked under the exception-state lock before the event is published,
//! so dead-thread reply failures cannot obscure it. Backend teardown cancels and joins
//! the watcher before releasing backend resources.
//!
//! Kqueue waits have a 20 ms deadline; reaping polls with WNOHANG so cancellation and
//! kill cleanup remain bounded even when a target is suspended. No SIGCHLD handler is
//! installed, and no wait for another backend's pid is performed.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ferros_core::backend::{BackendError, BackendResult, StopEvent};
use libc::{mach_port_t, pid_t};

use crate::exception::{ExceptionSharedState, LoopEvent, lock_shared};

/// Test whether the task send right has become a dead name.
pub(crate) fn task_is_dead(task: mach_port_t) -> bool
{
    let mut kind = 0;
    // SAFETY: `kind` is writable and `task` belongs to this process's IPC space.
    let kr = unsafe { crate::ffi::mach_port_type(mach2::traps::mach_task_self(), task, &raw mut kind) };
    kr != mach2::kern_return::KERN_SUCCESS || kind & (1 << (mach2::port::MACH_PORT_RIGHT_DEAD_NAME + 16)) != 0
}

/// Whether `task` is being torn down, or gone: the kernel answers for a live task only, and
/// an `exec` removes all memory of the old one first.
pub(crate) fn task_is_ending(task: mach_port_t) -> bool
{
    use mach2::task_info::{MACH_TASK_BASIC_INFO, MACH_TASK_BASIC_INFO_COUNT, mach_task_basic_info};

    let mut basic = mach_task_basic_info::default();
    let mut count = MACH_TASK_BASIC_INFO_COUNT;
    // SAFETY: `basic` has room for `count` words; the call validates the port name.
    let kr = unsafe { mach2::task::task_info(task, MACH_TASK_BASIC_INFO, (&raw mut basic).cast(), &raw mut count) };
    kr != mach2::kern_return::KERN_SUCCESS || basic.virtual_size == 0
}

/// Whether `thread` is being torn down, or gone (see [`task_is_ending`]).
pub(crate) fn thread_is_ending(thread: libc::thread_act_t) -> bool
{
    /// `THREAD_BASIC_INFO` of `<mach/thread_info.h>` and its size in words.
    const THREAD_BASIC_INFO: libc::natural_t = 3;
    const THREAD_BASIC_INFO_COUNT: usize = 10;

    let mut basic = [0; THREAD_BASIC_INFO_COUNT];
    let mut count = 10;
    // SAFETY: `basic` has room for `count` words; the call validates the port name.
    let kr = unsafe { crate::ffi::thread_info(thread, THREAD_BASIC_INFO, basic.as_mut_ptr(), &raw mut count) };
    kr != mach2::kern_return::KERN_SUCCESS
}

/// Whether a signal stop has both published BSD `SSTOP` and placed its task hold.
/// XNU publishes SSTOP before `stop()` calls `task_suspend_internal`. Sending
/// SIGCONT in that gap resumes nothing, then the late hold strands a runnable
/// BSD process with a suspended Mach task. Teardown has balanced our own holds
/// before calling this, so the task count observes the signal stop itself.
pub(crate) fn job_control_stop_has_taken_effect(pid: pid_t, task: mach_port_t) -> bool
{
    // SAFETY: zero is a valid bit pattern for this plain C struct.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = crate::conv::size_of_c_int::<libc::proc_bsdinfo>();
    // SAFETY: `info` is writable for `size` bytes and outlives the call.
    let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if written != size || info.pbi_status != libc::SSTOP {
        return false;
    }
    use mach2::task::task_info;
    use mach2::task_info::{MACH_TASK_BASIC_INFO, MACH_TASK_BASIC_INFO_COUNT, mach_task_basic_info};

    let mut basic = mach_task_basic_info::default();
    let mut count = MACH_TASK_BASIC_INFO_COUNT;
    // SAFETY: `task` is the backend's retained task right; `basic` has `count` words.
    let kr = unsafe { task_info(task, MACH_TASK_BASIC_INFO, (&raw mut basic).cast(), &raw mut count) };
    kr == mach2::kern_return::KERN_SUCCESS && basic.suspend_count > 0
}

/// Size of Darwin's `struct kinfo_proc`, which `libc` does not define for this target.
const KINFO_PROC_SIZE: usize = 648;
/// Offset of `kp_proc.p_sigcatch` in `struct kinfo_proc`: the mask of signals the
/// process has a handler for (bit `n - 1` for signal `n`).
const KINFO_PROC_SIGCATCH: usize = 236;

/// The signals `pid` currently catches with a handler, as a `sigset_t` mask, or `None`
/// if the kernel does not report them (the process has gone, or the layout changed).
pub(crate) fn caught_signals(pid: pid_t) -> Option<u32>
{
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    let mut buffer = [0_u8; KINFO_PROC_SIZE];
    let mut size = buffer.len();
    // SAFETY: mib holds four valid ints; buffer is writable for `size` bytes and the
    // kernel stores the number written in `size`.
    let result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            4,
            buffer.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 || size != KINFO_PROC_SIZE {
        return None;
    }
    let mask = buffer.get(KINFO_PROC_SIGCATCH..KINFO_PROC_SIGCATCH + 4)?;
    Some(u32::from_ne_bytes(mask.try_into().ok()?))
}

/// Whether a stop signal that `pid` does not catch would stop it: the signal is
/// `SIGSTOP`, or one of `SIGTSTP`, `SIGTTIN` and `SIGTTOU` with no handler installed.
/// An unknown mask counts as uncaught.
pub(crate) fn stops_without_handler(pid: pid_t, signal: i32) -> bool
{
    match signal {
        libc::SIGSTOP => true,
        libc::SIGTSTP | libc::SIGTTIN | libc::SIGTTOU => {
            caught_signals(pid).is_none_or(|mask| mask & (1 << (signal - 1)) == 0)
        }
        _ => false,
    }
}

/// A cancellable exit watcher that owns the tracee's waitpid calls.
pub(crate) struct ExitWatcher
{
    cancel: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
    finished: mpsc::Receiver<BackendResult<()>>,
}

impl ExitWatcher
{
    pub(crate) fn start(
        pid: pid_t,
        shared: Arc<Mutex<ExceptionSharedState>>,
        events: mpsc::Sender<LoopEvent>,
        child_cleanup: Option<crate::launch::ChildCleanup>,
        faults: crate::exception::ReplyFaultInjector,
    ) -> BackendResult<Self>
    {
        // SAFETY: kqueue takes no arguments and returns a new owned descriptor.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(os_error("kqueue"));
        }
        // SAFETY: `fd` was just created and ownership is transferred exactly once.
        let queue = unsafe { OwnedFd::from_raw_fd(fd) };
        let change = libc::kevent {
            ident: pid as usize,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_CLEAR,
            fflags: libc::NOTE_EXIT | libc::NOTE_EXITSTATUS | libc::NOTE_EXEC,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: `change` is one initialized event; no output is requested.
        if unsafe { libc::kevent(fd, &raw const change, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
            return Err(os_error("register process exit"));
        }
        let (cancel, cancellation) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("ferros-exit".into())
            .spawn(move || {
                let result = watch(queue, pid, &shared, &events, &cancellation, child_cleanup.as_ref(), &faults);
                if let Err(err) = &result {
                    lock_shared(&shared).watcher_error = Some(err.clone());
                    let _ = events.send(Err(err.clone()));
                }
                let _ = done.send(result);
            })
            .map_err(|err| BackendError::Os {
                code: i64::from(err.raw_os_error().unwrap_or(-1)),
                message: format!("start exit watcher: {err}"),
            })?;
        Ok(Self {
            cancel,
            thread: Some(thread),
            finished,
        })
    }

    /// Wait for reaping after kill, bounded by the caller's deadline.
    pub(crate) fn wait(&self, timeout: Duration) -> BackendResult<()>
    {
        self.finished.recv_timeout(timeout).map_err(|_| BackendError::Os {
            code: -1,
            message: "timed out waiting for process death and reaping".into(),
        })?
    }
}

impl Drop for ExitWatcher
{
    fn drop(&mut self)
    {
        let _ = self.cancel.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch(
    queue: OwnedFd,
    pid: pid_t,
    shared: &Mutex<ExceptionSharedState>,
    events: &mpsc::Sender<LoopEvent>,
    cancel: &mpsc::Receiver<()>,
    child_cleanup: Option<&crate::launch::ChildCleanup>,
    faults: &crate::exception::ReplyFaultInjector,
) -> BackendResult<()>
{
    let mut exec_noted = false;
    loop {
        if cancel.try_recv() != Err(mpsc::TryRecvError::Empty) {
            return Ok(());
        }
        // SAFETY: zero is valid for the scalar fields and pointer of kevent.
        let mut event: libc::kevent = unsafe { std::mem::zeroed() };
        let timeout = libc::timespec {
            tv_sec: 0,
            tv_nsec: 20_000_000,
        };
        // SAFETY: one writable event and a valid timeout outlive the call.
        let count = unsafe { libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, &raw mut event, 1, &raw const timeout) };
        if count < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(os_error("wait for process exit"));
        }
        if count == 0 {
            if std::mem::take(&mut exec_noted) {
                let mut state = lock_shared(shared);
                if state.execs.unfollowed() {
                    state.execs.overdue = true;
                    // Under the lock: the port cannot be destroyed meanwhile.
                    crate::exception::wake_loop(state.wake_port);
                }
            }
            continue;
        }
        if event.flags & libc::EV_ERROR != 0 {
            return Err(BackendError::Os {
                code: event.data as i64,
                message: "process exit notification failed".into(),
            });
        }
        if event.fflags & libc::NOTE_EXEC != 0 {
            // The name is wanted only if nobody can follow the new program, which then dies
            // at once: read it first.
            let program = crate::images::vnode_path(ferros_core::ProcessId::from(pid.cast_unsigned()));
            lock_shared(shared).execs.saw(program);
            exec_noted = true;
        }
        if event.fflags & libc::NOTE_EXIT == 0 {
            continue;
        }
        // NOTE_EXIT can precede the status becoming waitable. No other path reaps
        // while this watcher exists, so retry until terminal status or cancellation.
        lock_shared(shared).dead = true;
        #[cfg(any(test, feature = "test-util"))]
        if faults.other_exit_reaper.swap(false, std::sync::atomic::Ordering::SeqCst) {
            // A real competing waitpid on a different debugger thread models an
            // embedding host that collects this child before the exit watcher.
            thread::spawn(move || crate::launch::reap_child(pid, Duration::from_secs(2)))
                .join()
                .expect("competing reaper panicked")?;
        }
        #[cfg(not(any(test, feature = "test-util")))]
        let _ = faults;
        let mut terminal = None;
        loop {
            let mut status = 0;
            // SAFETY: pid is our child/tracee; status is writable. WNOHANG never blocks.
            let result = unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) };
            if result == pid && (libc::WIFEXITED(status) || libc::WIFSIGNALED(status)) {
                let stop = if libc::WIFEXITED(status) {
                    StopEvent::Exited {
                        code: libc::WEXITSTATUS(status),
                    }
                } else {
                    let signal = libc::WTERMSIG(status);
                    StopEvent::Killed {
                        signal,
                        detail: lock_shared(shared).execs.explain(signal),
                    }
                };
                // A launch child has a tracer status and a parent status. Stop
                // immediately after the final terminal wait, before the now-reusable
                // pid can name another child.
                if child_cleanup.is_some_and(crate::launch::ChildCleanup::terminal_wait) {
                    let _state = lock_shared(shared);
                    let _ = events.send(Ok(stop));
                    return Ok(());
                }
                terminal = Some(stop);
                // Darwin first hands a traced zombie back to its original parent,
                // even when that parent is us. A second wait reaps our launch child.
                continue;
            }
            if result < 0
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
                && let Some(stop) = terminal.take()
            {
                if let Some(child) = child_cleanup {
                    child.reaped();
                }
                let _state = lock_shared(shared);
                let _ = events.send(Ok(stop));
                return Ok(());
            }
            if result < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                let error = os_error("reap traced process");
                if matches!(error, BackendError::Os { code, .. } if code == i64::from(libc::ECHILD))
                    && let Some(child) = child_cleanup
                {
                    // Another reaper consumed this claim. Do not let cleanup later
                    // issue waitpid against a pid that may already have been reused.
                    child.reaped();
                }
                return Err(error);
            }
            if cancel.recv_timeout(Duration::from_millis(5)) != Err(mpsc::RecvTimeoutError::Timeout) {
                return Ok(());
            }
        }
    }
}

fn os_error(operation: &str) -> BackendError
{
    let err = std::io::Error::last_os_error();
    BackendError::Os {
        code: i64::from(err.raw_os_error().unwrap_or(-1)),
        message: format!("{operation}: {err}"),
    }
}
