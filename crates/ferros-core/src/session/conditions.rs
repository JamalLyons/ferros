//! Judging a breakpoint hit: hit conditions, value conditions and logpoints.
//!
//! A breakpoint stop at an address is judged against every enabled logical breakpoint
//! with a site there, in id order, while the process is stopped inside
//! [`Session::wait`]:
//!
//! 1. Its [`HitCondition`] is checked against the hit count the hit makes (every trap
//!    counts, whatever the conditions decide). A hit that fails it is passed over.
//! 2. Its [`ValueCondition`], if any, is evaluated in the frame the site's position
//!    names (the inlined frame of a site in inlined code). A comparison that is false
//!    passes the hit over. One that cannot be evaluated (an optimized-out variable, an
//!    unsupported type) stops the program, and [`BreakpointHit::condition_error`] says why,
//!    as lldb does.
//! 3. A breakpoint with a [`LogMessage`] renders it, queues it for
//!    [`Session::take_logpoint_messages`], and does not stop. Any other breakpoint stops.
//!
//! When no breakpoint at the address stops, the hit is swallowed: hits are counted and
//! execution resumes without the caller seeing a stop (see `stepping.rs`,
//! `finish_breakpoint_condition`, and `line_stepping.rs`).

#[cfg(doc)]
use super::breakpoints::HitCondition;
use super::breakpoints::LogicalBreakpointId;
use super::{Session, SessionState, frames};
use crate::backend::StopEvent;
use crate::error::Result;
use crate::types::{Address, ThreadId};
use crate::values::condition::LogPiece;
use crate::values::format::FormatOptions;
use crate::values::{LogMessage, Path, PathError, ValueCondition, Variable};

/// Most logpoint messages kept for [`Session::take_logpoint_messages`]; later ones are
/// counted in [`LogpointMessage::dropped_before`] of the next one kept.
const MAX_QUEUED_LOGS: usize = 4096;

/// Frames read to find the frame a site's position names (its inline chain).
const CONDITION_FRAMES: usize = 16;

/// A logpoint's rendered message for one hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogpointMessage
{
    /// The logical breakpoint that logged it.
    pub id: LogicalBreakpointId,
    /// The thread that hit it.
    pub thread: ThreadId,
    /// The message with each `{path}` replaced by the value's text, or by
    /// `<error: ...>` when the path cannot be evaluated.
    pub text: String,
    /// Messages dropped just before this one because the queue was full.
    pub dropped_before: u64,
}

/// The breakpoint a stop was judged to belong to, kept for [`Session::breakpoint_hit`].
#[derive(Debug, Clone)]
pub(super) struct Judged
{
    generation: u64,
    thread: ThreadId,
    address: Address,
    id: LogicalBreakpointId,
    error: Option<String>,
}

/// What one logical breakpoint decided for a hit.
enum Verdict
{
    Pass,
    Stop(Option<String>),
    Log(String),
}

impl Session
{
    /// Whether any enabled logical breakpoint can let a hit pass without stopping.
    pub(super) fn has_conditional_breakpoints(&self) -> bool
    {
        self.logical.iter().any(|breakpoint| {
            breakpoint.enabled
                && (breakpoint.hit_condition.is_some() || breakpoint.condition.is_some() || breakpoint.log_message.is_some())
        })
    }

    /// Judge a breakpoint stop of `thread` at `address` (already mapped with
    /// `Arch::pc_after_trap`) against every enabled logical breakpoint there (see the
    /// module docs).
    ///
    /// Returns `true` when the stop is swallowed: it is not a panic trap, at least one
    /// enabled logical breakpoint has a site at `address`, and none of them stops. Swallowed
    /// hits are counted here because `handle_stop` will not run; other hits are counted
    /// by `handle_stop`, and the breakpoint that stopped is kept for
    /// [`Session::breakpoint_hit`].
    pub(super) fn swallow_breakpoint_hit(&mut self, thread: ThreadId, address: Address) -> bool
    {
        // A queued stop judged when a step started and then deferred comes back through
        // `wait` at the same `stop_generation`: keep the earlier stop verdict without
        // re-evaluating conditions or logging a co-located logpoint twice.
        if self.judged_hit(thread, address).0.is_some() {
            return false;
        }
        if self.panic_trap_enabled_at(address) {
            return false;
        }
        let candidates: Vec<usize> = (0..self.logical.len())
            .filter(|&index| self.logical[index].enabled && self.logical[index].site_at(address).is_some())
            .collect();
        if candidates.is_empty() {
            return false;
        }
        let mut stopped = None;
        for index in candidates {
            match self.verdict(index, thread, address) {
                Verdict::Pass => {}
                Verdict::Log(text) => self.queue_log(self.logical[index].id, thread, text),
                Verdict::Stop(error) => {
                    if stopped.is_none() {
                        stopped = Some((self.logical[index].id, error));
                    }
                }
            }
        }
        if let Some((id, error)) = stopped {
            self.judged = Some(Judged {
                generation: self.stop_generation,
                thread,
                address,
                id,
                error,
            });
            return false;
        }
        self.breakpoints.record_hit(address);
        self.record_logical_hit(address);
        true
    }

    /// Judge a queued breakpoint stop when starting or continuing a step: if it is purely
    /// an internal image-load hook or a conditional breakpoint / logpoint whose conditions
    /// do not stop, consume it (counting the hit and queueing any logpoint message) and
    /// return `Ok(true)` so the step proceeds instead of deferring a stop that `wait`
    /// would auto-resume without a step plan (#926).
    ///
    /// The thread stays suspended at the trap address until a later continue or step lets
    /// it run, which steps it over the trap via `start_continue` / `step_thread`.
    pub(super) fn swallow_queued_breakpoint(&mut self, event: &StopEvent) -> Result<bool>
    {
        let StopEvent::Breakpoint { thread, pc } = *event else {
            return Ok(false);
        };
        let address = self.arch()?.pc_after_trap(pc);
        if self
            .handler_return
            .as_ref()
            .is_some_and(|pending| pending.matches(thread, address))
        {
            return Ok(false);
        }
        if self.swallow_image_load_hit(thread, address) || self.swallow_breakpoint_hit(thread, address) {
            tracing::debug!(
                thread = thread.raw(),
                %address,
                "swallowed a queued breakpoint stop instead of deferring a step"
            );
            if !self.threads.contains(&thread) {
                let threads = self.backend.threads()?;
                self.update_threads(threads);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// The breakpoint the judgement of the last stop chose, and why its condition could
    /// not be evaluated, when the last stop was judged at `address` on `thread`.
    pub(super) fn judged_hit(&self, thread: ThreadId, address: Address) -> (Option<LogicalBreakpointId>, Option<String>)
    {
        match &self.judged {
            Some(judged)
                if judged.generation == self.stop_generation && judged.thread == thread && judged.address == address =>
            {
                (Some(judged.id), judged.error.clone())
            }
            _ => (None, None),
        }
    }

    /// Rendered logpoint messages queued since the last call, oldest first. Logpoint hits
    /// do not stop the program, so a front end takes these while it waits.
    pub fn take_logpoint_messages(&mut self) -> Vec<LogpointMessage>
    {
        self.dropped_logs = 0;
        std::mem::take(&mut self.logpoint_messages)
    }

    /// Set or clear the [`ValueCondition`] of an existing logical breakpoint. Its hit
    /// count is kept.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`](crate::error::DebuggerError::NotStopped) while
    /// running, or
    /// [`DebuggerError::BreakpointIdNotFound`](crate::error::DebuggerError::BreakpointIdNotFound)
    /// for an unknown id.
    pub fn set_breakpoint_condition(&mut self, id: LogicalBreakpointId, condition: Option<ValueCondition>) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        self.logical[index].condition = condition;
        Ok(())
    }

    /// Make an existing logical breakpoint a logpoint that prints `message` and does not
    /// stop, or with `None`, a breakpoint that stops again.
    ///
    /// # Errors
    ///
    /// As for [`Self::set_breakpoint_condition`].
    pub fn set_breakpoint_log_message(&mut self, id: LogicalBreakpointId, message: Option<LogMessage>) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        self.logical[index].log_message = message;
        Ok(())
    }

    fn verdict(&mut self, index: usize, thread: ThreadId, address: Address) -> Verdict
    {
        let breakpoint = &self.logical[index];
        let next_count = breakpoint.hit_count.saturating_add(1);
        if breakpoint
            .hit_condition
            .is_some_and(|condition| !condition.matches(next_count))
        {
            return Verdict::Pass;
        }
        let condition = breakpoint.condition.clone();
        let message = breakpoint.log_message.clone();
        let position = breakpoint.site_at(address).map(|site| site.position.clone());
        if condition.is_none() && message.is_none() {
            return Verdict::Stop(None);
        }
        self.with_stopped_process(|session| {
            let frame = position.map_or(0, |position| session.frame_for(thread, &position));
            if let Some(condition) = &condition {
                match session.condition_holds(thread, frame, condition) {
                    Ok(true) => {}
                    Ok(false) => return Verdict::Pass,
                    Err(reason) => {
                        return Verdict::Stop(Some(format!("could not evaluate condition `{condition}`: {reason}")));
                    }
                }
            }
            match &message {
                Some(message) => Verdict::Log(session.render_log(thread, frame, message)),
                None => Verdict::Stop(None),
            }
        })
    }

    /// Run `f` with the session stopped: the process is stopped while `wait` judges a
    /// hit, but the session is still running until the stop is reported.
    pub(super) fn with_stopped_process<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R
    {
        let state = self.state;
        self.state = SessionState::Stopped;
        let result = f(self);
        self.state = state;
        // Nothing read for the judgement outlives the stop the caller may resume from.
        self.invalidate_stack_cache();
        result
    }

    /// The frame of `thread` that a site's `position` names, as a stop report selects it.
    fn frame_for(&mut self, thread: ThreadId, position: &super::SourcePosition) -> usize
    {
        match self.stack_trace_for(thread, CONDITION_FRAMES) {
            Ok(frames) => frames::frame_at(&frames, position).unwrap_or(0),
            Err(_) => 0,
        }
    }

    /// The variable `path` starts from: a local of `frame` of `thread`, else a static.
    fn path_root(&mut self, thread: ThreadId, frame: usize, path: &Path) -> std::result::Result<Variable, String>
    {
        let root = path.root();
        let variables = self.frame_variables_for(thread, frame).map_err(|error| error.to_string())?;
        if let Some(variable) = variables.into_iter().rfind(|variable| variable.name == root) {
            return Ok(variable);
        }
        match self.static_variable(root) {
            Ok(Some(found)) => Ok(found.variable),
            Ok(None) => Err(format!("no variable or static named `{root}`")),
            Err(error) => Err(error.to_string()),
        }
    }

    fn condition_holds(
        &mut self,
        thread: ThreadId,
        frame: usize,
        condition: &ValueCondition,
    ) -> std::result::Result<bool, String>
    {
        let root = self.path_root(thread, frame, condition.path())?;
        let (image, place) = self.evaluate_path(&root, condition.path()).map_err(path_reason)?;
        let types = image.types().map_err(|error| error.to_string())?;
        let mut read = |address, len| self.read_memory(address, len);
        condition.holds(&place, types, image.endian(), &mut read)
    }

    fn render_log(&mut self, thread: ThreadId, frame: usize, message: &LogMessage) -> String
    {
        let mut text = String::new();
        for piece in message.pieces() {
            match piece {
                LogPiece::Text(literal) => text.push_str(literal),
                LogPiece::Value(path) => {
                    let rendered = self.path_root(thread, frame, path).and_then(|root| {
                        self.format_path(&root, path, FormatOptions::default())
                            .map(|value| value.text)
                            .map_err(path_reason)
                    });
                    match rendered {
                        Ok(value) => text.push_str(&value),
                        Err(reason) => {
                            text.push_str("<error: ");
                            text.push_str(&reason);
                            text.push('>');
                        }
                    }
                }
            }
        }
        text
    }

    fn queue_log(&mut self, id: LogicalBreakpointId, thread: ThreadId, text: String)
    {
        if self.logpoint_messages.len() >= MAX_QUEUED_LOGS {
            self.dropped_logs = self.dropped_logs.saturating_add(1);
            return;
        }
        self.logpoint_messages.push(LogpointMessage {
            id,
            thread,
            text,
            dropped_before: std::mem::take(&mut self.dropped_logs),
        });
    }
}

/// A path error as one line: `optimized out`, or `` `a.b`: no field `b` ``.
fn path_reason(error: PathError) -> String
{
    error.to_string()
}
