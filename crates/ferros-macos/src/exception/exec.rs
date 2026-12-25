//! Following the debuggee through `exec` (#1394).
//!
//! A successful `exec` (and `posix_spawn` with `POSIX_SPAWN_SETEXEC`) keeps the pid but
//! gives the process a new task: the old one, its threads and its memory are gone. The new
//! task inherits the exception ports, and XNU sends a traced process a `SIGTRAP` before it
//! runs its first instruction. So the first message from a task that is not the debuggee's
//! but has its pid says that the program was replaced, and that `SIGTRAP`, which would kill
//! the program if it were delivered, becomes [`StopEvent::Exec`]. A `SIGTRAP` at any other
//! time is an ordinary signal.
//!
//! The loop follows at once: it drops every record of the old task, suspends the new one
//! and leaves its port in [`ExceptionSharedState::new_task`]. The backend keeps the dead
//! old port until `wait` returns the event, so a call made for the old program fails
//! instead of reaching the new one.
//!
//! The instructions under the old program's traps are forgotten too. A child forked from it
//! that is still running and reaches one afterwards ends with `SIGTRAP`, as one that outlives
//! the session does (#1470).
//!
//! macOS resets the exception ports when the new program is one it protects from debuggers
//! (a platform binary such as `/bin/sh`). No message arrives then, the kernel finds nobody
//! to ask about the `SIGTRAP`, and the process dies of it. The exit watcher sees an `exec`
//! nobody followed and says so in the terminal event ([`ExecNotes`]).

use std::path::PathBuf;

use super::*;

/// A send right to the debuggee's new task, released on drop.
#[derive(Debug)]
pub(crate) struct NewTask(mach_port_t);

impl NewTask
{
    /// Keep `task`, whose right the exception message holds, beyond that message.
    fn retain(task: mach_port_t) -> Result<Self, kern_return_t>
    {
        // SAFETY: the message carries a send right to `task`; this adds one reference.
        let kr =
            unsafe { mach2::mach_port::mach_port_mod_refs(mach_task_self(), task, mach2::port::MACH_PORT_RIGHT_SEND, 1) };
        if kr == KERN_SUCCESS { Ok(Self(task)) } else { Err(kr) }
    }

    pub(crate) fn port(&self) -> mach_port_t
    {
        self.0
    }

    /// Hand the right over to the caller, which releases it.
    pub(crate) fn into_port(self) -> mach_port_t
    {
        std::mem::ManuallyDrop::new(self).0
    }
}

impl Drop for NewTask
{
    fn drop(&mut self)
    {
        deallocate_right(self.0);
    }
}

/// What the exit watcher and the loop know of the process's `exec`s, to tell a program that
/// macOS ended because no debugger could follow it.
#[derive(Debug, Default)]
pub(crate) struct ExecNotes
{
    /// `exec`s the kernel reported.
    seen: u32,
    /// `exec`s the loop followed.
    followed: u32,
    /// The program of the last one, when it could still be read.
    program: Option<PathBuf>,
}

impl ExecNotes
{
    /// The kernel reported an `exec`, of `program` if it could be read.
    pub(crate) fn saw(&mut self, program: Option<PathBuf>)
    {
        self.seen += 1;
        self.program = program;
    }

    /// Whether an `exec` was reported that the loop has not followed: its message is on the
    /// way, or never comes.
    pub(crate) fn unfollowed(&self) -> bool
    {
        self.seen > self.followed
    }

    /// Why the process ended with `signal`, when that was the `SIGTRAP` of an `exec` that
    /// could not be followed.
    pub(crate) fn explain(&self, signal: c_int) -> Option<String>
    {
        if signal != libc::SIGTRAP || !self.unfollowed() {
            return None;
        }
        let program = match &self.program {
            Some(path) => path.display().to_string(),
            None => "another program".to_owned(),
        };
        Some(format!(
            "it replaced itself with {program} (exec), which macOS protects from debuggers, so the new program could not \
             start under ferros"
        ))
    }
}

/// Whether `sender`, the task of an exception message, is the debuggee (`pid`) after an
/// `exec`: another task than `task` with the same pid.
fn replaces(sender: mach_port_t, task: mach_port_t, pid: libc::pid_t) -> bool
{
    let mut sender_pid = -1;
    sender != task
        // SAFETY: `sender_pid` is a valid out-pointer; the call validates the port name.
        && unsafe { crate::ffi::pid_for_task(sender, &raw mut sender_pid) } == KERN_SUCCESS
        && sender_pid == pid
}

impl ExceptionSharedState
{
    /// Drop everything recorded for the task an `exec` ended. Its threads are gone, so
    /// nothing is resumed and a failed reply means nothing.
    fn forget_task(&mut self)
    {
        release_held_exceptions(self);
        for right in std::mem::take(&mut self.birth).into_rights() {
            deallocate_right(right);
        }
        self.planted = PlantedTraps::default();
        if let Some(signals) = &mut self.handshake_signals {
            signals.clear();
        }
        self.suspends = 0;
        self.held_unsuspended = false;
        self.interrupt_suspend = false;
    }
}

impl ExceptionLoop
{
    /// Move on to the debuggee's new task if `request` is its first message. Returns whether
    /// it was; the request is then handled like any other of the debuggee.
    pub(super) fn follow_exec(&mut self, request: &MachExceptionRaiseRequest, state: &mut ExceptionSharedState) -> bool
    {
        if !replaces(request.task.name, self.task, self.pid) {
            return false;
        }
        let new_task = match NewTask::retain(request.task.name) {
            Ok(right) => right,
            Err(kr) => {
                error!(
                    "could not follow process {} through exec: retaining its new task failed: {kr}",
                    self.pid
                );
                return false;
            }
        };
        debug!("process {} replaced its program", self.pid);
        for (exception, _) in self.deferred.drain(..) {
            release_dead(exception);
        }
        thaw_threads(&mut self.frozen);
        self.retry = SuspendRetry::default();
        state.forget_task();
        self.task = new_task.port();
        self.architecture = crate::task::process_architecture(self.pid).unwrap_or(self.architecture);
        // Held until the resume after the stop: the backend may be stopped already, at a
        // stop of the old program, and nothing of the new one may run then.
        // SAFETY: `new_task` holds a send right to the task.
        let kr = unsafe { task_suspend(self.task) };
        if kr == KERN_SUCCESS {
            state.suspends = 1;
        } else {
            error!("task_suspend of the new program failed: {kr}");
        }
        state.new_task = Some(new_task);
        state.execs.followed += 1;
        self.exec_trap = Some(Vec::new());
        true
    }

    /// The stop record of `request`, or `None` when it is no stop yet.
    ///
    /// Between an `exec` and its `SIGTRAP` the new program has not run. A signal with a lower
    /// number that was pending comes first; it is taken back and sent again behind the
    /// `SIGTRAP`, so [`StopEvent::Exec`] is the first stop of the new program.
    pub(super) fn hold(
        &mut self,
        request: &MachExceptionRaiseRequest,
        state: &ExceptionSharedState,
    ) -> Option<(HeldException, StopEvent)>
    {
        let (mut exception, event) = hold_exception(request, self.architecture, state.handshake_generation);
        if let StopEvent::Other { thread: Some(_), .. } = event
            && crate::lifecycle::thread_is_ending(exception.thread)
        {
            // An `exec` or the end of the process took the thread before its stop was read.
            debug!("dropping the exception of a thread that is gone: {event:?}");
            release_dead(exception);
            return None;
        }
        let StopEvent::Signal { thread, signal } = event else {
            return Some((exception, event));
        };
        if !exception.soft_signal {
            return Some((exception, event));
        }
        let Some(mut early) = self.exec_trap.take() else {
            return Some((exception, event));
        };
        if signal == libc::SIGTRAP {
            for signal in early {
                // SAFETY: the exception holds a right to this thread of our tracee, which
                // waits in the kernel for its reply.
                if unsafe { crate::ffi::__pthread_kill(exception.thread, signal) } != 0 {
                    warn!("signal {signal} was lost in an exec: {}", std::io::Error::last_os_error());
                }
            }
            let program = crate::images::vnode_path(ProcessId::from(self.pid.cast_unsigned()));
            return Some((exception, StopEvent::Exec { thread, program }));
        }
        if state.handshake_signals.is_some() {
            // An attach that raced the exec waits for this signal, and no trap comes.
            return Some((exception, event));
        }
        if let Err(err) = prepare_stop(&mut exception, self.pid, &self.faults) {
            let _ = self.events.send(Err(err));
        }
        deallocate_right(exception.thread);
        early.push(signal);
        self.exec_trap = Some(early);
        None
    }
}

/// Release the record of a thread that died with its task.
pub(super) fn release_dead(exception: HeldException)
{
    if let Some(header) = exception.header
        && let Err(kr) = send_exception_reply(&header)
    {
        debug!("a thread of the replaced program was gone before its reply: {kr:#x}");
    }
    deallocate_right(exception.thread);
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn only_the_trap_of_an_exec_nobody_followed_is_explained()
    {
        let mut notes = ExecNotes::default();
        assert_eq!(notes.explain(libc::SIGTRAP), None);
        notes.saw(Some("/bin/sh".into()));
        assert_eq!(notes.explain(libc::SIGKILL), None);
        assert!(notes.explain(libc::SIGTRAP).expect("explained").contains("/bin/sh"));
        notes.followed += 1;
        assert_eq!(notes.explain(libc::SIGTRAP), None);
        notes.saw(None);
        assert!(notes.explain(libc::SIGTRAP).expect("explained").contains("another program"));
    }

    #[test]
    fn a_message_of_the_same_task_or_another_process_is_no_exec()
    {
        // SAFETY: returns this process's own task name.
        let own = unsafe { mach_task_self() };
        let pid = std::process::id().cast_signed();
        assert!(!replaces(own, own, pid));
        assert!(!replaces(own, MACH_PORT_NULL, pid + 1));
        assert!(!replaces(MACH_PORT_DEAD, own, pid));
        assert!(replaces(own, MACH_PORT_NULL, pid));
    }
}
