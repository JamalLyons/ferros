//! The process replaced its program ([`StopEvent::Exec`]).
//!
//! Every trap, saved instruction, image and register the session knows belongs to the old
//! program. Writing any of it back would damage the new one, so it is forgotten the moment
//! the backend hands over the event, before any code that ends a step or releases a
//! temporary trap runs. The stop itself is reported later, by [`Session::wait`], which then
//! loads the new program's images and sets the breakpoints again.
//!
//! The event can arrive anywhere the session asks the backend for a stop: also while a
//! resume drains the queue, or in the middle of a step that keeps its plan in a local
//! variable. `Session::replaced` keeps it until it is reported, so that whatever such code
//! put back or failed at afterwards is dropped (`or_replaced`, `defer_replaced`).
//!
//! The program can also go while the session works at a stop of it, for another thread's
//! `exec` is already under way in the kernel. The backend then refuses with
//! [`BackendError::StopPending`](crate::BackendError::StopPending), and the stop to report is
//! the one it refused for.

use super::stepping::{Refusal, is_stop_pending};
use super::{Session, SessionState};
use crate::backend::StopEvent;
use crate::error::Result;

impl Session
{
    /// Forget the old program when `event`, just taken from the backend, says it is gone.
    pub(super) fn note_replaced_program(&mut self, event: &StopEvent)
    {
        if matches!(event, StopEvent::Exec { .. }) {
            tracing::debug!(?event, "the process replaced its program");
            self.forget_program();
            // Discovery options stay; the mappings and everything read through them go.
            self.symbols.retain_images(&[]);
            self.loaded_images.clear();
            self.replaced = Some(event.clone());
        }
    }

    /// The outcome of handling a stop, or the replaced program's own stop if one was taken
    /// on the way: a step it cut short has nothing left to finish or to fail at. `None`
    /// while that stop is still to come: the session runs on, and a later `wait` takes it.
    pub(super) fn or_replaced(&mut self, outcome: Result<Option<StopEvent>>) -> Result<Option<StopEvent>>
    {
        let outcome = match outcome {
            Err(error) if self.replaced.is_none() && is_stop_pending(&error) => {
                self.state = SessionState::Running;
                match self.refusal()? {
                    Refusal::Stop(event) => Ok(Some(event)),
                    Refusal::Retry | Refusal::Pending => Ok(None),
                }
            }
            outcome => outcome,
        };
        let Some(event) = self.replaced.clone() else {
            return outcome;
        };
        if let Err(error) = outcome {
            tracing::debug!("ending an operation on the replaced program: {error}");
        }
        self.forget_program();
        self.replaced = Some(event.clone());
        Ok(Some(event))
    }

    /// The outcome of starting a resume or step. If the program was replaced on the way,
    /// nothing ran and the next [`wait`](Self::wait) reports that stop.
    pub(super) fn defer_replaced(&mut self, started: Result<()>) -> Result<()>
    {
        if self.replaced.is_none() && !started.as_ref().is_err_and(is_stop_pending) {
            return started;
        }
        self.deferred = self.or_replaced(started.map(|()| None))?;
        self.enter_running()
    }

    /// Enter the first stop of the new program, as [`launch`](Self::launch) does. The caller
    /// reports it.
    pub(super) fn begin_replaced_program(&mut self)
    {
        debug_assert_eq!(self.state, SessionState::Stopped);
        self.replaced = None;
        self.error_returns.replace_program();
        self.resolve_logical_breakpoints();
        // Every breakpoint's sites changed, also those that no longer resolve.
        self.breakpoint_changes = self.logical.clone();
    }
}
