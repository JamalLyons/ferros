//! Breakpoint edits in any session state.
//!
//! [`Session`](crate::session::Session) refuses to add, remove, enable or disable a
//! breakpoint while the program is running. A front end sends those edits anyway. When
//! the worker is waiting on a running program, it interrupts, applies the edit (and any
//! breakpoint edits already queued behind it), then resumes. The internal
//! [`StopEvent::Interrupted`] and that resume are not published.
//!
//! A real stop or a process exit that arrives instead is published and the program is
//! not resumed. An interrupt the user already requested is the same: that stop is
//! published, not resumed over.

use std::collections::VecDeque;
use std::sync::mpsc::Receiver;

use super::{Message, Request, Response, inspect};
use crate::backend::StopEvent;
use crate::error::{DebuggerError, Result};
use crate::session::Session;

/// Borrows of the worker an edit needs. The worker applies the [`Outcome`].
pub(super) struct Edit<'a>
{
    pub(super) session: &'a mut Session,
    pub(super) inbox: &'a Receiver<Message>,
    pub(super) deferred: &'a mut VecDeque<Message>,
    /// The worker is waiting on a running program.
    pub(super) running: bool,
    /// A user [`Request::Interrupt`] is outstanding and its stop is not published yet.
    pub(super) user_interrupt: &'a mut bool,
}

/// What the worker does after the edit has been applied.
#[must_use]
pub(super) enum Outcome
{
    /// The program was not running, or the interrupt never stopped it. Nothing to publish.
    Ready(Result<Response>),
    /// The internal interrupt won. Resume without publishing `event` or a `Continued`.
    /// Publish `event` only when that resume fails, so the front end is not left thinking
    /// the program is still running.
    Resume
    {
        /// The internal interrupt stop.
        event: StopEvent,
        /// The edit's answer.
        result: Result<Response>,
    },
    /// A real stop, an exit, or the user's interrupt. Publish `event` and do not resume.
    Stop
    {
        /// The stop to publish.
        event: StopEvent,
        /// The edit's answer.
        result: Result<Response>,
    },
    /// Waiting for the interrupt failed. The worker stops waiting and publishes this.
    WaitFailed(DebuggerError),
}

/// Apply one breakpoint edit, interrupting a running program around it.
pub(super) fn edit(mut edit: Edit<'_>, request: Request) -> Outcome
{
    if !edit.running {
        return Outcome::Ready(apply(edit.session, request));
    }
    if let Err(error) = edit.session.interrupt() {
        return Outcome::Ready(Err(error));
    }
    let event = match edit.session.wait(None) {
        Ok(Some(event)) => event,
        Ok(None) => {
            return Outcome::Ready(Err(DebuggerError::Io(std::io::Error::other(
                "the internal interrupt returned no stop",
            ))));
        }
        Err(error) => return Outcome::WaitFailed(error),
    };
    // The user's interrupt, if they asked before this edit observed the stop, owns an
    // `Interrupted` result. A stop that is not `Interrupted` won the race either way.
    let user_stop = *edit.user_interrupt;
    *edit.user_interrupt = false;
    let result = apply(edit.session, request);
    coalesce(&mut edit);
    if event.is_terminal() || user_stop || !matches!(event, StopEvent::Interrupted { .. }) {
        Outcome::Stop { event, result }
    } else {
        Outcome::Resume { event, result }
    }
}

/// Apply `request`, which is one of the four breakpoint edits.
fn apply(session: &mut Session, request: Request) -> Result<Response>
{
    match request {
        Request::SetBreakpoint(location) => inspect::set_breakpoint(session, location).map(Response::Breakpoint),
        Request::DeleteBreakpoint(id) => session.delete_breakpoint(id).map(|()| Response::Done),
        Request::EnableBreakpoint(id) => session.enable_logical_breakpoint(id).map(|()| Response::Done),
        Request::DisableBreakpoint(id) => session.disable_logical_breakpoint(id).map(|()| Response::Done),
        _ => Err(DebuggerError::InvalidArgument(
            "internal error: not a breakpoint edit".to_owned(),
        )),
    }
}

fn is_edit(request: &Request) -> bool
{
    matches!(
        request,
        Request::SetBreakpoint(_)
            | Request::DeleteBreakpoint(_)
            | Request::EnableBreakpoint(_)
            | Request::DisableBreakpoint(_)
    )
}

/// Apply breakpoint edits that are already queued, and put every other message back
/// in order. A message that arrives after this drain is served on its own.
fn coalesce(edit: &mut Edit<'_>)
{
    let mut queued = std::mem::take(edit.deferred);
    while let Ok(message) = edit.inbox.try_recv() {
        queued.push_back(message);
    }
    for message in queued {
        match message {
            Message::Request(request, reply) if is_edit(&request) => {
                let _ = reply.send(apply(edit.session, *request));
            }
            other => edit.deferred.push_back(other),
        }
    }
}
