//! Per-thread stop reasons when several threads stop together.
//!
//! Threads that stop at the same time form one stop, but [`Session::wait`] reports one
//! event at a time: the others stay queued in the backend and are reported, without
//! the program running, by the next `wait` (or the `resume` that drains them).
//! [`Session::thread_stop_reasons`] lists, at a stop, the reported event and the queued
//! ones (looked at with [`Backend::pending_stops`](crate::backend::Backend::pending_stops),
//! not taken), each with the thread it belongs to and the logical breakpoint a
//! breakpoint stop is at, so a front end can mark which thread hit what.

use super::{LogicalBreakpointId, Session};
use crate::backend::StopEvent;
use crate::error::Result;
use crate::types::ThreadId;

/// Why one thread is stopped, as [`Session::thread_stop_reasons`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ThreadStopReason
{
    /// The thread.
    pub thread: ThreadId,
    /// Its stop event. A breakpoint stop's pc is mapped with
    /// [`Arch::pc_after_trap`](crate::arch::Arch::pc_after_trap), as `wait` reports it.
    pub event: StopEvent,
    /// For a breakpoint stop, the logical breakpoint it belongs to: for the reported
    /// stop the one [`Session::breakpoint_hit`] names, for a queued one the one
    /// [`Session::breakpoint_at`] its pc names. `None` for other stops and for a trap no
    /// logical breakpoint owns.
    pub breakpoint: Option<LogicalBreakpointId>,
    /// Whether the stop is still queued: `wait` has not reported it yet, so a hit or
    /// value condition has not been judged and the hit not counted.
    pub queued: bool,
}

impl Session
{
    /// Why each thread that stopped in the current stop is stopped: the last reported
    /// stop first (if it names a thread), then every stop still queued from the same
    /// stop, oldest first. Threads that are only suspended (they did not stop on their
    /// own) are not listed. Nothing is taken from the queue: the next `wait` calls
    /// report the queued stops as before.
    ///
    /// A queued completion of an internal step that is over, which `wait` drops, is left
    /// out, and so are a signal passed on without a stop
    /// ([`set_signal_pass`](Self::set_signal_pass)) and the late stop of a breakpoint
    /// that was removed.
    ///
    /// # Errors
    ///
    /// [`crate::DebuggerError::NotAttached`] with no process,
    /// [`crate::DebuggerError::NotStopped`] while running, or the backend's error.
    pub fn thread_stop_reasons(&mut self) -> Result<Vec<ThreadStopReason>>
    {
        self.require_stopped()?;
        let mut reasons = Vec::new();
        if let Some(event) = self.last_stop.clone()
            && let Some(thread) = event.thread()
        {
            let breakpoint = self.breakpoint_hit().filter(|hit| hit.thread == thread).map(|hit| hit.id);
            reasons.push(ThreadStopReason {
                thread,
                event,
                breakpoint,
                queued: false,
            });
        }
        let pending = self.backend.pending_stops()?;
        if pending.is_empty() {
            return Ok(reasons);
        }
        let arch = self.arch()?;
        let mut abandoned = self.late_steps.abandoned().to_vec();
        for event in pending {
            // `backend_wait` passes it on without a stop.
            if self.passing.passes(&event) {
                continue;
            }
            // `backend_wait` drops it.
            if self.removed_trap_stop(&event).is_some() {
                continue;
            }
            let event = match event {
                StopEvent::SingleStep { thread } if abandoned.contains(&thread) => {
                    // `backend_wait` drops only the first one.
                    abandoned.retain(|abandoned| *abandoned != thread);
                    continue;
                }
                StopEvent::Breakpoint { thread, pc } => StopEvent::Breakpoint {
                    thread,
                    pc: arch.pc_after_trap(pc),
                },
                other => other,
            };
            let Some(thread) = event.thread() else {
                continue;
            };
            let breakpoint = match &event {
                StopEvent::Breakpoint { pc, .. } => self.breakpoint_at(*pc).map(|breakpoint| breakpoint.id),
                _ => None,
            };
            reasons.push(ThreadStopReason {
                thread,
                event,
                breakpoint,
                queued: true,
            });
        }
        Ok(reasons)
    }
}
