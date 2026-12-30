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
//! The instructions under the old program's traps are forgotten too, so the children forked
//! from it that still have those traps are let go first (#1470, see `children.rs`).
//!
//! A program that blocked `SIGTRAP` keeps it blocked across `exec`: the new program runs on
//! and may send nothing for long. When the exit watcher sees an `exec` that no message
//! followed within one of its ticks, the loop looks the new task up by pid and stops it
//! where it is ([`ExceptionLoop::follow_silent_exec`]).
//!
//! macOS resets the exception ports when the new program is one it protects from debuggers
//! (a platform binary such as `/bin/sh`). No message arrives then, the kernel finds nobody
//! to ask about the `SIGTRAP`, and the process dies of it. The exit watcher sees an `exec`
//! nobody followed and says so in the terminal event ([`ExecNotes`]). With System Integrity
//! Protection's debugging restrictions off, macOS leaves the ports, and such a program is
//! followed like any other.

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

/// What the loop expects of a program that has just replaced another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ExecTrap
{
    /// Nothing.
    #[default]
    None,
    /// The next message is the new program's first: its [`StopEvent::Exec`].
    First,
    /// That stop was reported for another message; the `SIGTRAP` may still come.
    Late,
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
    /// No message came of an `exec` the kernel reported a while ago: the loop must look.
    pub(crate) overdue: bool,
    /// The new program cannot be debugged, but is not ended by its `SIGTRAP` either.
    lost: bool,
}

impl ExecNotes
{
    /// The kernel reported an `exec`, of `program` if it could be read.
    pub(crate) fn saw(&mut self, program: Option<PathBuf>)
    {
        self.seen += 1;
        self.program = program;
        self.lost = false;
    }

    /// The loop moved to the task the process has now, whatever it went through before.
    fn follow(&mut self)
    {
        self.followed = self.seen.max(self.followed + 1);
        self.lost = false;
    }

    /// Whether an `exec` was reported that the loop has not followed: its message is on the
    /// way, or never comes.
    pub(crate) fn unfollowed(&self) -> bool
    {
        self.seen > self.followed
    }

    /// Why the process, still alive, is out of the debugger's reach.
    pub(crate) fn out_of_reach(&self) -> Option<String>
    {
        (self.lost && self.unfollowed()).then(|| {
            format!(
                "the program replaced itself with {} (exec), which macOS protects from debuggers; it runs on without the \
                 debugger",
                self.program_name()
            )
        })
    }

    fn program_name(&self) -> String
    {
        self.program
            .as_ref()
            .map_or_else(|| "another program".to_owned(), |path| path.display().to_string())
    }

    /// Why the process ended with `signal`, when that was the `SIGTRAP` of an `exec` that
    /// could not be followed.
    pub(crate) fn explain(&self, signal: c_int) -> Option<String>
    {
        if signal != libc::SIGTRAP || !self.unfollowed() {
            return None;
        }
        let program = self.program_name();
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
        self.move_to(new_task, state);
        self.exec_trap = ExecTrap::First;
        true
    }

    /// Leave the old task for `new_task`, which is suspended.
    fn move_to(&mut self, new_task: NewTask, state: &mut ExceptionSharedState)
    {
        debug!("process {} replaced its program", self.pid);
        for (exception, _) in self.deferred.drain(..) {
            release_dead(exception);
        }
        thaw_threads(&mut self.frozen);
        self.retry = SuspendRetry::default();
        release_children(state, &self.saved_ports, self.exception_port, children_deadline());
        state.forget_task();
        state.family =
            crate::fork_family::ForkFamily::start(self.pid, crate::images::executable_address(new_task.port(), self.pid));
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
        state.execs.follow();
    }

    /// The stop record of `request`, or `None` when it is no stop.
    ///
    /// The new program's first message is its [`StopEvent::Exec`], also when it is not the
    /// `SIGTRAP`: a pending signal with a lower number comes before that, and a program with
    /// `SIGTRAP` blocked runs on to whatever stops it first. The signal is sent again and a
    /// fault happens again, so both are reported after the `exec`. The `SIGTRAP` that comes
    /// later is dropped.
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
        let signal = match event {
            StopEvent::Signal { signal, .. } if exception.soft_signal => Some(signal),
            _ => None,
        };
        let is_trap = signal == Some(libc::SIGTRAP);
        match self.exec_trap {
            ExecTrap::Late if is_trap => {
                self.exec_trap = ExecTrap::None;
                if let Err(err) = prepare_stop(&mut exception, self.pid, &self.faults) {
                    let _ = self.events.send(Err(err));
                }
                deallocate_right(exception.thread);
                None
            }
            // An attach that raced the exec waits for this signal, and no trap comes.
            ExecTrap::First if !is_trap && state.handshake_signals.is_some() => {
                self.exec_trap = ExecTrap::None;
                Some((exception, event))
            }
            ExecTrap::First => {
                self.exec_trap = if is_trap { ExecTrap::None } else { ExecTrap::Late };
                if let Some(signal) = signal
                    && !is_trap
                    // SAFETY: the exception holds a right to this thread of our tracee, which
                    // waits in the kernel for its reply.
                    && unsafe { crate::ffi::__pthread_kill(exception.thread, signal) } != 0
                {
                    warn!("signal {signal} was lost in an exec: {}", std::io::Error::last_os_error());
                }
                let event = self.exec_event(exception.thread);
                Some((exception, event))
            }
            ExecTrap::None | ExecTrap::Late => Some((exception, event)),
        }
    }

    fn exec_event(&self, thread: thread_act_t) -> StopEvent
    {
        StopEvent::Exec {
            thread: ThreadId::from(u64::from(thread)),
            program: crate::images::vnode_path(ProcessId::from(self.pid.cast_unsigned())),
        }
    }

    /// The stop of a new program that sent nothing, which the exit watcher asked for
    /// ([`ExecNotes::overdue`]): it runs with `SIGTRAP` blocked. Its task is looked up by pid.
    pub(super) fn follow_silent_exec(&mut self) -> Option<(HeldException, StopEvent)>
    {
        let shared = Arc::clone(&self.shared);
        let mut state = lock_shared(&shared);
        if !std::mem::take(&mut state.execs.overdue) || !state.execs.unfollowed() || state.handshake_signals.is_some() {
            return None;
        }
        let mut task = MACH_PORT_NULL;
        // SAFETY: `task` is a valid out-pointer; the call validates the pid.
        let kr = unsafe { crate::ffi::task_for_pid(mach_task_self(), self.pid, &raw mut task) };
        if kr != KERN_SUCCESS {
            debug!(
                "process {} replaced its program with one that cannot be debugged: {kr}",
                self.pid
            );
            state.execs.lost = true;
            return None;
        }
        let new_task = NewTask(task);
        if task == self.task {
            // Followed already, before the watcher heard of it.
            state.execs.followed = state.execs.seen;
            return None;
        }
        let mut threads = crate::threads::ThreadManager::refresh_thread_list(task, &[]).unwrap_or_default();
        if threads.is_empty() {
            return None;
        }
        self.move_to(new_task, &mut state);
        self.exec_trap = ExecTrap::Late;
        // The port is lost on the way through a protected program.
        if let Err(kr) = SavedExceptionPorts::take_over_unhandled(self.task, self.exception_port, self.architecture) {
            error!("could not take over the exception ports of the new program: {kr}");
        }
        let thread = threads.remove(0);
        for other in threads {
            deallocate_right(other);
        }
        let exception = HeldException {
            header: None,
            thread,
            soft_signal: false,
            handshake: state.handshake_generation,
        };
        Some((exception, self.exec_event(thread)))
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
        notes.follow();
        assert_eq!(notes.explain(libc::SIGTRAP), None);
        notes.saw(None);
        assert!(notes.explain(libc::SIGTRAP).expect("explained").contains("another program"));
    }

    /// Following the task the process has now settles every `exec` before it; one the watcher
    /// hears of late is settled too.
    #[test]
    fn a_follow_settles_every_exec_seen()
    {
        let mut notes = ExecNotes::default();
        notes.saw(None);
        notes.saw(None);
        assert!(notes.unfollowed());
        notes.follow();
        assert!(!notes.unfollowed());
        notes.follow();
        notes.saw(None);
        assert!(!notes.unfollowed());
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
