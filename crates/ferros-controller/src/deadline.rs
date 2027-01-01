//! The time limit of one run ([`Request::ResumeWithDeadline`]).
//!
//! The worker keeps it beside the run and acts on it between two waits, so a limit needs no
//! thread and no timer of its own, and cannot outlive its run: whatever ends the run drops it.
//!
//! - The worker's waits end at the limit at the latest. A stop that is there by then is taken
//!   first, so the limit interrupts only a program that still runs.
//! - It interrupts once. A stop or exit that wins against that interrupt is published as
//!   itself; the backend has then used the interrupt up, as for one a caller sends.
//! - An interrupt already on its way when the limit passes is not sent again. A caller's stays
//!   the caller's. One left by a breakpoint edit that gave up on it
//!   ([`super::breakpoints`]) has nobody else to answer, so its stop is the limit's.
//! - A breakpoint edit's own interrupt and quiet resume are part of the run: the limit stays.
//! - A program that does not stop is reported once, as [`ControllerEvent::TimedOutRunning`].
//!
//! [`ControllerEvent::TimedOutRunning`]: super::ControllerEvent::TimedOutRunning
//! [`Request::ResumeWithDeadline`]: super::Request::ResumeWithDeadline

use std::time::{Duration, Instant};

use ferros_core::error::DebuggerError;

/// Where a run is with its time limit.
#[derive(Debug)]
enum Phase
{
    /// The limit has not passed.
    Waiting,
    /// It passed, and the program is being stopped: by an interrupt, or not at all when that
    /// failed with this error.
    Stopping(Option<DebuggerError>),
    /// It passed, and the program was reported as still running. The stop of an interrupt
    /// that was sent (`true`) may yet come.
    GivenUp(bool),
}

/// The time limit of the outstanding run.
#[derive(Debug)]
pub(super) struct Deadline
{
    /// When the worker has to act next; `None` when it does not, or not in any time a clock
    /// can hold.
    due: Option<Instant>,
    phase: Phase,
}

impl Deadline
{
    /// A limit of `timeout` from `started`.
    pub(super) fn new(started: Instant, timeout: Duration) -> Self
    {
        Self {
            due: started.checked_add(timeout),
            phase: Phase::Waiting,
        }
    }

    /// How long the worker may wait before it has to act; `None` for as long as it likes.
    pub(super) fn left(&self) -> Option<Duration>
    {
        self.due.map(|due| due.saturating_duration_since(Instant::now()))
    }

    /// Whether the limit passed and the program is still to be stopped.
    pub(super) fn must_interrupt(&self) -> bool
    {
        matches!(self.phase, Phase::Waiting) && self.is_due()
    }

    /// The interrupt was sent, or failed with `failure`. Its stop has `grace` to come.
    pub(super) fn interrupted(&mut self, failure: Option<DebuggerError>, grace: Duration)
    {
        self.phase = Phase::Stopping(failure);
        self.due = Instant::now().checked_add(grace);
    }

    /// The error to report the program as still running with, once, when its stop did not
    /// come in time.
    pub(super) fn give_up(&mut self, grace: Duration) -> Option<DebuggerError>
    {
        if !self.is_due() {
            return None;
        }
        let Phase::Stopping(failure) = &mut self.phase else {
            return None;
        };
        let failure = failure.take();
        self.phase = Phase::GivenUp(failure.is_none());
        self.due = None;
        Some(failure.unwrap_or_else(|| {
            DebuggerError::Io(std::io::Error::other(format!(
                "the program did not stop within {grace:?} after its deadline"
            )))
        }))
    }

    /// Whether the program is being stopped for this limit, so that an interrupt's stop is a
    /// timeout unless a caller asked for one too.
    pub(super) fn is_stopping(&self) -> bool
    {
        matches!(self.phase, Phase::Stopping(None) | Phase::GivenUp(true))
    }

    fn is_due(&self) -> bool
    {
        self.due.is_some_and(|due| due <= Instant::now())
    }
}
