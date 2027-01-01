//! Breakpoint edits in any session state.
//!
//! [`Request::EditBreakpoints`] is one edit however many parts it has: one interrupt,
//! every deletion and addition applied at that stop, one resume.
//!
//! [`Session`](ferros_core::session::Session) refuses to add, remove, enable or disable a
//! breakpoint while the program is running. A front end sends those edits anyway. What the
//! program stops for besides breakpoints ([`Request::SetBreakOnPanic`],
//! [`Request::SetErrorCatch`]) is set the same way.
//!
//! While a continue is in progress the worker interrupts, applies the edit, then
//! resumes. The internal [`StopEvent::Interrupted`] and that resume are not published.
//! A real stop or a process exit that arrives instead is published and the program is
//! not resumed. An interrupt the user already requested is the same: that stop is
//! published, not resumed over, and the worker does not interrupt a second time while
//! one is still outstanding. The program is not resumed over the stop of a run's deadline
//! ([`super::deadline`]) either. A queued interrupt owns the stop only when no request that
//! resumes, detaches, kills or restarts is queued ahead of it.
//!
//! An interrupt queued behind a request that resumes ([`Request::Resume`],
//! [`Request::ResumeWithDeadline`], [`Request::RunTo`]) was sent for the run after that
//! resume: the edit resumes quietly and the interrupt publishes the only `Stopped`. An
//! interrupt queued behind a request that needs or ends the stopped process
//! ([`Request::Detach`], [`Request::Release`], [`Request::Kill`], [`Request::Start`],
//! [`Request::Relaunch`]) keeps the program stopped instead ([`Outcome::Hold`]), and
//! the edit's stop is not published. That request is served against the stop, as it
//! would have been had the edit not run. When it ends the session the interrupt gets
//! [`DebuggerError::NotAttached`]; when it fails and the process is still stopped the
//! interrupt publishes the held stop, once. A run with a deadline has that stop published at
//! once instead: its caller waits for the one event that ends it, and a detach publishes none.
//!
//! An edit during a source step or an instruction step does not interrupt. The worker
//! holds the request and applies it when that step's stop arrives, before the stop is
//! published, so the step is not turned into a continue. Steps are short; the edit
//! lands on the stop the step was already going to report.
//!
//! Edits already queued are applied only while they form a contiguous run at the front
//! of the queue. The first request that is not an edit stops the run, and it and
//! everything behind it stay in arrival order.

use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use ferros_core::backend::StopEvent;
use ferros_core::error::{DebuggerError, Result};
use ferros_core::session::{Session, SessionState};

use super::deadline::Deadline;
use super::{Message, Request, Response, inspect};

/// How many wait slices an interrupt's stop is given before the edit fails.
const INTERRUPT_WAIT_SLICES: u32 = 8;

/// Upper bound on that wait, so a long [`super::ControllerOptions::wait_slice`] cannot
/// hold an edit open for the whole slice.
const INTERRUPT_WAIT_CAP: Duration = Duration::from_secs(3);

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
    /// Some interrupt (the user's, or an earlier edit's) has been issued and its stop
    /// has not been observed. A further interrupt must not be issued.
    pub(super) interrupt_outstanding: &'a mut bool,
    /// The time limit of the outstanding run, if it has one.
    pub(super) deadline: Option<&'a Deadline>,
    /// [`super::ControllerOptions::wait_slice`], used to bound the interrupt wait.
    pub(super) wait_slice: Duration,
    /// Consecutive failed [`Session::wait`] calls that left the session running.
    pub(super) wait_failures: &'a mut u32,
    /// [`super::ControllerEvent::WaitFailed`] was already published for the current
    /// failure streak.
    pub(super) wait_failed_reported: &'a mut bool,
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
    /// The internal interrupt won, and a request queued ahead of a queued interrupt needs
    /// the process stopped (see [`coalesce`]). Keep it stopped without publishing
    /// `event`; the worker holds `event` for that interrupt.
    Hold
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
    /// Waiting for the interrupt failed in a way the worker must handle: either the
    /// session is no longer running or the consecutive wait-failure limit was reached.
    WaitFailed(DebuggerError),
}

/// Apply one breakpoint edit, interrupting a running program around it.
pub(super) fn edit(mut edit: Edit<'_>, request: Request) -> Outcome
{
    if !edit.running {
        return Outcome::Ready(apply(edit.session, request));
    }
    // The worker does not call this for an edit held across a step.
    if !*edit.interrupt_outstanding {
        if let Err(error) = edit.session.interrupt() {
            return interrupt_failed(&mut edit, request, error);
        }
        *edit.interrupt_outstanding = true;
    }
    let event = match wait_for_stop(&mut edit) {
        Ok(event) => event,
        Err(outcome) => return *outcome,
    };
    finish_edit(&mut edit, request, event)
}

/// The interrupt call failed. A process that has just exited surfaces that as an
/// error from the backend; take a terminal stop if one is already waiting, and
/// otherwise keep the original error. A non-terminal stop is published too: `wait`
/// has already stopped the session, and dropping the event would leave the worker
/// running over a stopped program.
fn interrupt_failed(edit: &mut Edit<'_>, request: Request, error: DebuggerError) -> Outcome
{
    match edit.session.wait(Some(Duration::ZERO)) {
        Ok(Some(event)) if event.is_terminal() => finish_edit(edit, request, event),
        Ok(Some(event)) => {
            *edit.interrupt_outstanding = false;
            *edit.user_interrupt = false;
            Outcome::Stop {
                event,
                result: Err(error),
            }
        }
        Err(wait_error) if edit.session.state() != SessionState::Running => Outcome::WaitFailed(wait_error),
        _ => Outcome::Ready(Err(error)),
    }
}

/// Bound the wait for the interrupt's stop. On the deadline the edit fails and the
/// worker stays in its normal wait loop (`running` is left set); a stop that arrives
/// later is published there.
///
/// Only a wait that answered "no stop" ends the edit at the deadline. A failed wait says
/// nothing about the stop, and the sleep after it can outlast the deadline on a busy
/// machine, so the backend is asked again without blocking, at most
/// [`MAX_WAIT_FAILURES`](super::worker::MAX_WAIT_FAILURES) times in all.
fn wait_for_stop(edit: &mut Edit<'_>) -> std::result::Result<StopEvent, Box<Outcome>>
{
    let budget = interrupt_wait_budget(edit.wait_slice);
    let Some(deadline) = Instant::now().checked_add(budget) else {
        return Err(Box::new(Outcome::Ready(Err(interrupt_timeout()))));
    };
    loop {
        // Zero past the deadline: that wait only takes a stop that is already there.
        let remaining = deadline.saturating_duration_since(Instant::now());
        // A zero slice would spin. One wait then covers whatever budget is left.
        let slice = if edit.wait_slice.is_zero() {
            remaining
        } else {
            edit.wait_slice.min(remaining)
        };
        match edit.session.wait(Some(slice)) {
            Ok(Some(event)) => {
                *edit.wait_failures = 0;
                *edit.wait_failed_reported = false;
                return Ok(event);
            }
            Ok(None) => {
                *edit.wait_failures = 0;
                *edit.wait_failed_reported = false;
                if remaining.is_zero() {
                    return Err(Box::new(Outcome::Ready(Err(interrupt_timeout()))));
                }
            }
            Err(error) => {
                if edit.session.state() != SessionState::Running {
                    return Err(Box::new(Outcome::WaitFailed(error)));
                }
                *edit.wait_failures = edit.wait_failures.saturating_add(1);
                if *edit.wait_failures >= super::worker::MAX_WAIT_FAILURES {
                    return Err(Box::new(Outcome::WaitFailed(error)));
                }
                let delay = super::worker::wait_retry_delay(edit.wait_slice, *edit.wait_failures);
                tracing::warn!(
                    "waiting for interrupt during breakpoint edit failed ({}/{}), retrying in {delay:?}: {error}",
                    *edit.wait_failures,
                    super::worker::MAX_WAIT_FAILURES,
                );
                let sleep = delay.min(deadline.saturating_duration_since(Instant::now()));
                if !sleep.is_zero() {
                    std::thread::sleep(sleep);
                }
            }
        }
    }
}

fn interrupt_wait_budget(slice: Duration) -> Duration
{
    let scaled = slice.saturating_mul(INTERRUPT_WAIT_SLICES);
    if scaled.is_zero() {
        INTERRUPT_WAIT_CAP
    } else {
        scaled.min(INTERRUPT_WAIT_CAP)
    }
}

fn interrupt_timeout() -> DebuggerError
{
    DebuggerError::Io(std::io::Error::other(
        "timed out waiting for the interrupt to stop the program",
    ))
}

/// Apply `request` now that `event` has stopped the program, plus the leading run of
/// queued edits, and choose resume or publish.
fn finish_edit(edit: &mut Edit<'_>, request: Request, event: StopEvent) -> Outcome
{
    *edit.interrupt_outstanding = false;
    // The user's interrupt, if they asked before this edit observed the stop, owns an
    // `Interrupted` result. A stop that is not `Interrupted` won the race either way.
    let mut user_stop = *edit.user_interrupt;
    let result = apply(edit.session, request);
    // An interrupt sent while this edit waited is still queued. Its stop is this one:
    // the program must not run again before the user's interrupt is answered.
    let queued = coalesce(edit);
    user_stop |= matches!(queued, Queued::Interrupt);
    *edit.user_interrupt = user_stop;
    // The stop of an interrupt the run's deadline sent ends the run too.
    user_stop |= edit.deadline.is_some_and(Deadline::is_stopping);
    let hold = matches!(queued, Queued::Hold);
    if event.is_terminal()
        || user_stop
        || !matches!(event, StopEvent::Interrupted { .. })
        || (hold && edit.deadline.is_some())
    {
        Outcome::Stop { event, result }
    } else if hold {
        Outcome::Hold { event, result }
    } else {
        Outcome::Resume { event, result }
    }
}

/// Apply `request`, which is one of the breakpoint edits.
pub(super) fn apply(session: &mut Session, request: Request) -> Result<Response>
{
    match request {
        Request::SetBreakpoint(location) => inspect::set_breakpoint(session, location).map(Response::Breakpoint),
        Request::SetBreakpointWithCondition { location, hit_condition } => {
            inspect::set_breakpoint_with_condition(session, location, hit_condition).map(Response::Breakpoint)
        }
        Request::SetBreakpointHitCondition { id, condition } => {
            inspect::set_breakpoint_hit_condition(session, id, condition).map(Response::Breakpoint)
        }
        Request::SetBreakpointWithConditions {
            location,
            hit_condition,
            condition,
            log_message,
        } => inspect::set_conditional_breakpoint(
            session,
            super::BreakpointSpec {
                location,
                hit_condition,
                condition,
                log_message,
                log_collect: None,
                hardware: false,
            },
        )
        .map(Response::Breakpoint),
        Request::SetBreakpointFromSpec(spec) => inspect::set_conditional_breakpoint(session, spec).map(Response::Breakpoint),
        Request::SetBreakpointCondition { id, condition } => {
            inspect::update_breakpoint(session, id, |session| session.set_breakpoint_condition(id, condition))
                .map(Response::Breakpoint)
        }
        Request::SetBreakpointLogMessage { id, message } => {
            inspect::update_breakpoint(session, id, |session| session.set_breakpoint_log_message(id, message))
                .map(Response::Breakpoint)
        }
        Request::SetBreakpointLogCollect { id, collect } => {
            inspect::update_breakpoint(session, id, |session| session.set_breakpoint_log_collect(id, collect))
                .map(Response::Breakpoint)
        }
        Request::DeleteBreakpoint(id) => session.delete_breakpoint(id).map(|()| Response::Done),
        Request::EnableBreakpoint(id) => session.enable_breakpoint(id).map(|()| Response::Done),
        Request::DisableBreakpoint(id) => session.disable_breakpoint(id).map(|()| Response::Done),
        Request::SetBreakOnPanic(enabled) => session.set_break_on_panic(enabled).map(|()| Response::Done),
        Request::SetErrorCatch(mode) => session.set_error_catch(mode).map(|()| Response::Done),
        Request::EditBreakpoints { delete, add } => {
            let deleted = delete.into_iter().map(|id| session.delete_breakpoint(id).err()).collect();
            let added = add
                .into_iter()
                .map(|location| inspect::set_breakpoint(session, location))
                .collect();
            Ok(Response::BreakpointEdits(super::BreakpointEdits { deleted, added }))
        }
        Request::EditConditionalBreakpoints { delete, add } => {
            let deleted = delete.into_iter().map(|id| session.delete_breakpoint(id).err()).collect();
            let added = add
                .into_iter()
                .map(|spec| inspect::set_conditional_breakpoint(session, spec))
                .collect();
            Ok(Response::BreakpointEdits(super::BreakpointEdits { deleted, added }))
        }
        _ => Err(DebuggerError::InvalidArgument(
            "internal error: not a breakpoint edit".to_owned(),
        )),
    }
}

pub(super) fn is_edit(request: &Request) -> bool
{
    matches!(
        request,
        Request::SetBreakpoint(_)
            | Request::SetBreakpointWithCondition { .. }
            | Request::SetBreakpointHitCondition { .. }
            | Request::SetBreakpointWithConditions { .. }
            | Request::SetBreakpointFromSpec(_)
            | Request::SetBreakpointCondition { .. }
            | Request::SetBreakpointLogMessage { .. }
            | Request::SetBreakpointLogCollect { .. }
            | Request::DeleteBreakpoint(_)
            | Request::EnableBreakpoint(_)
            | Request::DisableBreakpoint(_)
            | Request::SetBreakOnPanic(_)
            | Request::SetErrorCatch(_)
            | Request::EditBreakpoints { .. }
            | Request::EditConditionalBreakpoints { .. }
    )
}

/// What the queue behind an edit asks of the stop the edit observed.
enum Queued
{
    /// A [`Request::Interrupt`] is queued ahead of anything that ends this stop. The stop
    /// answers it.
    Interrupt,
    /// A request that needs or ends the stopped process ([`holds_stop`]) is queued ahead
    /// of an interrupt. Keep the program stopped for it.
    Hold,
    /// Nothing claims the stop. Resume quietly.
    Nothing,
}

/// Apply the contiguous run of breakpoint edits at the front of the queue, and put
/// the first other message and everything behind it back in order. A message that
/// arrives after this drain is served on its own. Returns what the rest of the queue
/// asks of the stop just observed.
///
/// An interrupt behind a request that [`resumes`] was sent for the run after that request,
/// so it does not claim this stop: the edit resumes quietly, the resume is served as it
/// would have been without the edit, and the interrupt then stops the program itself.
/// An interrupt behind a [`holds_stop`] request does not claim this stop either, but
/// resuming would make that request fail on a running program, so the stop is held.
fn coalesce(edit: &mut Edit<'_>) -> Queued
{
    let mut queued = std::mem::take(edit.deferred);
    while let Ok(message) = edit.inbox.try_recv() {
        queued.push_back(message);
    }
    while let Some(message) = queued.pop_front() {
        match message {
            Message::Request(request, reply) if is_edit(&request) => {
                let _ = reply.send(apply(edit.session, *request));
            }
            other => {
                edit.deferred.push_back(other);
                edit.deferred.append(&mut queued);
                break;
            }
        }
    }
    let mut hold = false;
    for message in edit.deferred.iter() {
        let Message::Request(request, _) = message else {
            // Shutdown ends the stop, and nothing behind it is served.
            return Queued::Nothing;
        };
        if matches!(**request, Request::Interrupt) {
            return if hold { Queued::Hold } else { Queued::Interrupt };
        }
        if holds_stop(request) {
            hold = true;
        } else if resumes(request) && !hold {
            return Queued::Nothing;
        }
    }
    Queued::Nothing
}

/// Whether an interrupt in `queue` was sent for the run that just stopped: none behind a
/// request that starts another run, or that needs or ends the stopped process.
pub(super) fn interrupt_is_queued(queue: &VecDeque<Message>) -> bool
{
    queue
        .iter()
        .map_while(|message| match message {
            Message::Request(request, _) if !resumes(request) && !holds_stop(request) => Some(request),
            _ => None,
        })
        .any(|request| matches!(**request, Request::Interrupt))
}

/// Whether `request` lets the stopped program run.
fn resumes(request: &Request) -> bool
{
    matches!(
        request,
        Request::Resume(_) | Request::ResumeWithDeadline { .. } | Request::RunTo(_)
    )
}

/// Whether `request` needs the process stopped to succeed, or ends the session, so a
/// stop observed before it is kept for it when an interrupt is queued behind it.
fn holds_stop(request: &Request) -> bool
{
    matches!(
        request,
        Request::Detach(_) | Request::Kill | Request::Release | Request::Start(_) | Request::Relaunch
    )
}
