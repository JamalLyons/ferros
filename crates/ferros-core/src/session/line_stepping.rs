//! Source-line plans layered over instruction steps and private return breakpoints.
//!
//! # Thread suspension
//!
//! Both selected-thread (`step_over`, `step_into`, `step_out`) and explicit-thread
//! (`step_over_for`, `step_into_for`, `step_out_for`) source steps share the same
//! peer-thread policy:
//! - Hardware instruction steps run only the stepped thread; all other threads stay
//!   suspended.
//! - While running to a private return breakpoint — stepping over a call in
//!   `step_over`/`step_over_for`, stepping over a call without line info in
//!   `step_into`/`step_into_for`, or running to the caller in `step_out`/`step_out_for`
//!   — every other thread (including the selected thread when stepping another thread)
//!   resumes unless it holds an undelivered signal, so a callee waiting on a peer can
//!   return.
//! - With [`Session::set_scheduler_locking`] enabled when the step starts, every peer
//!   remains suspended for the entire step, including the return-breakpoint phase.
//!
//! # Map of this file
//!
//! In source order:
//!
//! - `---- Line plan ----`: `Mode`, `RunTo`, `LinePlan` and its site queries.
//! - `---- Public steps ----`: `step_over`, `step_into`, `step_out` and their `_for` forms.
//! - `---- Starting and running ----`: `line_step`, `start_line_step`, `start_step_out`,
//!   `on_stepped_line`, `step_avoids`, inline-frame queries, `line_ranges`, `advance_line`,
//!   `run_line_to`, `run_over_request`, `continue_line_thread`.
//! - `---- Stops and cleanup ----`: site release, `exit_stepped_in_line`, `run_on`,
//!   `cancel_line_step`, `retry_line_cleanup`, `finish_line_step`, `stale_trap`,
//!   `line_stopped`.
//! - `---- Leaving filtered callers ----`: `leave_filtered`, `returned_past_filtered`
//!   (issue #1021).
//! - `---- Async continuations ----`: `suspend_if_async_pending`,
//!   `async_continuation_stopped` (issue #1080).

use std::ops::Range;

use super::async_stepping::AsyncStep;
use super::exits::{ExitHooks, ExitStep, SiteOwner};
use super::inline_exit::FrameKey;
use super::step_closures::ClosureTraps;
use super::stepping::Refusal;
use super::{Session, SessionState, SourcePosition};
use crate::backend::{ResumeRequest, StopEvent, ThreadAction};
use crate::breakpoints::{BreakpointId, BreakpointKind};
use crate::error::{DebuggerError, Result};
use crate::symbols::FunctionAddress;
use crate::types::{Address, FrameOrigin, Registers, ThreadId};

// ---- Line plan ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode
{
    Over,
    Into,
    Out,
}

struct RunTo
{
    address: Address,
    sp: Address,
    id: BreakpointId,
    owner: SiteOwner,
}

pub(super) struct LinePlan
{
    thread: ThreadId,
    mode: Mode,
    position: SourcePosition,
    ranges: Vec<Range<Address>>,
    call: Option<(Address, Address)>,
    prologue_end: Option<Address>,
    run_to: Option<RunTo>,
    /// For `step_into`: the names of the logical frames at the starting pc, outermost (the
    /// physical function) first. A step that reaches a pc with an inlined frame past these
    /// has entered an inlined call (issue #923).
    inline_chain: Vec<String>,
    /// For a `step_out` of an inlined frame: that frame and its callers, outermost first.
    /// The step runs over calls until the frame is no longer at the pc (issue #935).
    inline_exit: Option<Vec<FrameKey>>,
    /// Whether other threads stay suspended while the thread runs to a return trap
    /// ([`Session::set_scheduler_locking`]), fixed when the step starts.
    lock_peers: bool,
    /// Traps on non-local exits, armed while a call runs to its return.
    exits: Option<ExitHooks>,
    /// The step ended but some sites still need restoring.
    cleanup_pending: bool,
    /// The pc the step started at.
    origin: Address,
    /// For `step_into`: the next run to a return also traps the starting function's
    /// closures (a call the step does not enter can still call one, issue #875).
    catch_closures: bool,
    closures: ClosureTraps,
    /// The step returned from the function it started in into a caller the step filter
    /// skips, and runs to the first caller it does not (issue #1021). Holds the starting
    /// function's post-prologue address, trapped meanwhile: a skipped caller calling it
    /// again (the next call of a closure) ends the step there.
    leaving_filtered: Option<Address>,
    /// Await-aware continuation trap state when the step started in a coroutine (issue #1080).
    async_step: AsyncStep,
}

impl LinePlan
{
    fn cleanup_pending_at(&self, id: BreakpointId) -> bool
    {
        self.cleanup_pending
            && (self
                .run_to
                .as_ref()
                .is_some_and(|site| site.id == id && !matches!(site.owner, SiteOwner::User))
                || self.exits.as_ref().is_some_and(|exits| exits.cleanup_pending_at(id))
                || self.closures.cleanup_pending_at(id)
                || self.async_step.cleanup_pending_at(id))
    }

    /// Whether `address` is one of this plan's private traps (not a user breakpoint's
    /// site): the return trap, an exit trap, a closure trap, or an async continuation trap.
    fn private_site_at(&self, address: Address) -> bool
    {
        !self.cleanup_pending
            && (self
                .run_to
                .as_ref()
                .is_some_and(|site| site.address == address && !matches!(site.owner, SiteOwner::User))
                || self.exits.as_ref().is_some_and(|exits| exits.private_hook_at(address))
                || self.closures.private_trap_at(address)
                || self.async_step.private_trap_at(address))
    }

    pub(super) fn claim_site(&mut self, id: BreakpointId)
    {
        if let Some(site) = &mut self.run_to
            && site.id == id
        {
            site.owner = SiteOwner::User;
        }
        if let Some(exits) = &mut self.exits {
            exits.claim_site(id);
        }
        self.closures.claim_site(id);
        self.async_step.claim_site(id);
    }
}

// ---- Public steps ----

impl Session
{
    /// Advance the selected thread to the next source line, stepping over calls.
    ///
    /// Instruction steps run the selected thread alone. While a temporary return
    /// breakpoint runs it over a call, every other thread runs too (threads created
    /// meanwhile included), so a call that waits for another thread (a join, a thread
    /// pool, a channel) returns. A peer whose held signal is still undelivered stays
    /// suspended. Only the stepping thread at its own frame ends the run: another thread
    /// that reaches the return or exit traps is stepped over them, unreported. Any other
    /// stop of any thread (a user breakpoint, a signal, a fault) ends the step and is
    /// reported. With [`set_scheduler_locking`](Self::set_scheduler_locking) every other
    /// thread stays suspended throughout, and a call that waits for one of them blocks
    /// until [`interrupt`](Self::interrupt).
    /// The session becomes running; [`wait`](Self::wait) reports `SingleStep` at the
    /// new line, a user breakpoint, another intervening stop, or process exit.
    /// Without line information at the starting pc this executes one instruction.
    ///
    /// Known limits:
    /// - A call is recognised by `BL`/`BLR`; pointer-authenticated calls (`BLRAA` and
    ///   relatives, arm64e only) are stepped into one instruction at a time.
    /// - Only `is_stmt` line-table rows start a line: the statement being stepped runs
    ///   on through rows without it that follow it. Leaving that statement's code for
    ///   another line still stops wherever it lands, statement row or not.
    /// - The return trap is matched by stack pointer. A callee that leaves its caller
    ///   without returning, by unwinding through the system unwinder (a panic caught by an
    ///   outer `catch_unwind`) or by `longjmp`/`_longjmp`/`siglongjmp`, is caught where
    ///   that exit lands: a landing in the stepping frame or an outer one ends the step
    ///   there (reported as `SingleStep`, possibly at code without a source line).
    /// - Inlined callees are stepped over, never entered ([`step_into`](Self::step_into)
    ///   enters them).
    /// - A step from code the [`step_filter`](Self::step_filter) does not skip that
    ///   returns into a caller it skips (a closure returning to the standard library's
    ///   iterator code) runs on: to the starting function's next call (the closure called
    ///   again), or to the innermost caller the filter does not skip, then to the end of
    ///   that caller's statement. With no such caller, it stops in the filtered code.
    ///
    /// The selected thread's held signal is discarded once the step starts it; a
    /// deferred or failed start keeps it held. Peers keep their held signals.
    ///
    /// # Errors
    ///
    /// As for [`step_instruction`](Self::step_instruction), plus errors reading debug
    /// information or installing a temporary breakpoint. Requires a selected thread.
    pub fn step_over(&mut self) -> Result<()>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.step_over_for(thread)
    }

    /// Advance `thread` to the next source line, stepping over calls.
    ///
    /// Follows the same policy as [`step_over`](Self::step_over), except that `thread`
    /// rather than the selected thread is stepped. `thread`'s held signal is discarded once
    /// the step starts it; a deferred or failed start keeps it held, and peers keep theirs.
    /// The selected thread is unchanged while running and becomes the stopping thread once
    /// `wait` delivers the stop.
    ///
    /// # Errors
    ///
    /// As for [`step_over`](Self::step_over), plus [`DebuggerError::ThreadNotFound`] if
    /// `thread` is not one of the process's threads.
    pub fn step_over_for(&mut self, thread: ThreadId) -> Result<()>
    {
        self.line_step(thread, Mode::Over, 0)
    }

    /// Advance the selected thread into a call that has source information.
    ///
    /// Stops after the callee's prologue, found from the function whose code holds the
    /// callee's first instruction (so trait methods and closures are entered too). An
    /// inlined call is entered too: the step stops at the first instruction of a frame
    /// inlined past those of the starting pc, unless the step filter skips it, and
    /// [`inline_step_position`](Self::inline_step_position) names that frame. Calls
    /// without line information, and calls the [`step_filter`](Self::step_filter) skips
    /// (the standard library's by default), are run to their return address, unless the
    /// call invokes a closure defined in the function the step started in: the step then
    /// stops after that closure's prologue (issue #875). Other threads run
    /// only while a call is run to its return, with the same thread, stop reporting and
    /// no-line fallback policy as [`step_over`](Self::step_over).
    ///
    /// # Errors
    ///
    /// As for [`step_over`](Self::step_over).
    pub fn step_into(&mut self) -> Result<()>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.step_into_for(thread)
    }

    /// Advance `thread` into a call that has source information.
    ///
    /// Follows the same policy as [`step_into`](Self::step_into), except that `thread`
    /// rather than the selected thread is stepped.
    ///
    /// # Errors
    ///
    /// As for [`step_over_for`](Self::step_over_for).
    pub fn step_into_for(&mut self, thread: ThreadId) -> Result<()>
    {
        self.line_step(thread, Mode::Into, 0)
    }

    /// Run the selected thread until the [selected frame](Self::selected_frame) has returned
    /// to its caller, using the caller's SP to distinguish recursive invocations of the same
    /// return address. The frames inside the selected one run to their returns on the way.
    ///
    /// An inlined frame has no return address. When the selected one belongs to an outer
    /// function, the thread first returns to that function (issue #1440), and the step ends
    /// there if the return already left the frame. When the selected frame is an inlined
    /// frame at the pc, the step leaves that call: it steps the thread, running over calls as
    /// [`step_over`](Self::step_over) does, until that frame is no longer among the
    /// logical frames at the pc, and stops there, in its (possibly inlined) caller, on the
    /// rest of the call's line or after it (issue #935). When that caller is itself
    /// inlined, [`inline_step_position`](Self::inline_step_position) names it. Known limit:
    /// an inlined frame is recognised by its function and its callers' call sites, so two
    /// inlined calls of the same function from one source line run as one.
    ///
    /// Other threads run meanwhile, as while [`step_over`](Self::step_over) runs over a
    /// call, unless [`set_scheduler_locking`](Self::set_scheduler_locking) is on.
    /// [`wait`](Self::wait) reports `SingleStep` at the return pc, a user
    /// breakpoint, another intervening stop, or process exit.
    ///
    /// # Errors
    ///
    /// As for [`step_over`](Self::step_over), plus [`DebuggerError::InvalidArgument`]
    /// when unwinding cannot recover the frame's caller.
    pub fn step_out(&mut self) -> Result<()>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.line_step(thread, Mode::Out, self.selected_frame)
    }

    /// Run `thread` until its innermost function has returned to its caller.
    ///
    /// Follows the same policy as [`step_out`](Self::step_out), except that `thread`
    /// rather than the selected thread is stepped out, and that it names no frame: a
    /// selected caller's frame is ignored. Only a selected inlined frame at the pc of the
    /// selected thread is left as `step_out` leaves it. In particular, other threads
    /// (including the selected thread) run while `thread` runs to its caller unless
    /// [`set_scheduler_locking`](Self::set_scheduler_locking) is on. The selected thread
    /// is unchanged while running and becomes the stopping thread once [`wait`](Self::wait)
    /// delivers the stop.
    ///
    /// # Errors
    ///
    /// As for [`step_out`](Self::step_out), plus [`DebuggerError::ThreadNotFound`] if
    /// `thread` is not one of the process's threads.
    pub fn step_out_for(&mut self, thread: ThreadId) -> Result<()>
    {
        self.line_step(thread, Mode::Out, 0)
    }

    // ---- Starting and running ----

    /// Start a source step of `thread`. `frame` is the frame a `Mode::Out` step leaves; the
    /// other modes step the innermost frame.
    fn line_step(&mut self, thread: ThreadId, mode: Mode, frame: usize) -> Result<()>
    {
        let started = self.start_line_step(thread, mode, frame);
        self.defer_replaced(started)
    }

    #[tracing::instrument(level = "debug", name = "line_step", skip(self), fields(thread = thread.raw()))]
    fn start_line_step(&mut self, thread: ThreadId, mode: Mode, frame: usize) -> Result<()>
    {
        self.require_stopped()?;
        if !self.threads.contains(&thread) {
            return Err(DebuggerError::ThreadNotFound(thread.raw()));
        }
        self.carry_last_signal();
        self.interrupt_requested = false;
        while let Some(event) = self.backend_wait(Some(std::time::Duration::ZERO))? {
            // The session is stopped, so a queued single-step completion of this thread
            // (an interrupted step's late completion), a breakpoint stop of a private
            // trap, of any thread (see `stale_trap`), or a breakpoint hit whose
            // conditions do not stop (or an internal image-load hook) belongs to no
            // reportable stop. Drop or swallow it and keep draining so the step still
            // runs instead of deferring a false-condition hit that `wait` would
            // auto-resume without a `LinePlan` (#926). Anything else is reported first.
            let stale_step = event == (StopEvent::SingleStep { thread });
            if stale_step || self.stale_trap(None, &event)? || self.swallow_queued_breakpoint(&event)? {
                continue;
            }
            tracing::debug!(?event, "retaining a queued stop instead of stepping");
            self.deferred = Some(event);
            self.state = SessionState::Running;
            self.last_stop = None;
            self.reset_selected_frame();
            self.invalidate_stack_cache();
            return Ok(());
        }
        self.retry_line_cleanup()?;
        self.retry_handler_cleanup()?;
        // `stale_step` is kept until a resume of this step starts: an abandoned step's
        // completion can still arrive after the drains (the backend then refuses the
        // resume), and it belongs to no request of this step either.
        // A source step reports a stopped handler's return like any other stop.
        self.handler_return = None;
        let registers = self.backend.read_registers(thread)?;
        let position = self.position_at(registers.pc, None);
        let ranges = self.line_ranges(registers.pc);
        let async_step = self.detect_async_step(thread, 0, registers.pc);
        tracing::debug!(pc = %registers.pc, line = ?position.line, ranges = ranges.len(), "line step starts");
        let mut plan = LinePlan {
            thread,
            mode,
            position,
            ranges,
            call: None,
            prologue_end: None,
            run_to: None,
            inline_chain: if mode == Mode::Into {
                self.inline_chain_at(registers.pc)
            } else {
                Vec::new()
            },
            inline_exit: None,
            lock_peers: self.scheduler_locking,
            exits: None,
            cleanup_pending: false,
            origin: registers.pc,
            catch_closures: false,
            closures: ClosureTraps::default(),
            leaving_filtered: None,
            async_step,
        };
        let result = if mode == Mode::Out
            && let Some(exit) = self.selected_inline_exit(thread, registers.pc)
        {
            tracing::debug!(depth = exit.len(), function = %exit[exit.len() - 1].function, "step out of an inlined frame");
            plan.mode = Mode::Over;
            plan.ranges.clear();
            plan.inline_exit = Some(exit);
            self.advance_line(&mut plan)
        } else if mode == Mode::Out {
            self.start_step_out(&mut plan, frame)
        } else {
            self.advance_line(&mut plan)
        };
        if let Err(error) = result {
            self.state = SessionState::Stopped;
            self.release_after_error(plan);
            return Err(error);
        }
        self.line_plan = Some(plan);
        self.reset_selected_frame();
        Ok(())
    }

    /// Start `plan` leaving frame `frame`, which is not an inlined frame at the pc: run to
    /// its return address or, for an inlined frame of an outer function, back into that
    /// function first (issue #1440).
    fn start_step_out(&mut self, plan: &mut LinePlan, frame: usize) -> Result<()>
    {
        let target = self.step_out_target(plan.thread, frame)?;
        if frame > 0 {
            // The future to follow across an `.await` is the one the frame polls.
            let trace = self.stack_trace_with_registers_for(plan.thread, frame + 1)?;
            plan.async_step = match trace.lookup_address(frame) {
                Some(lookup) => self.detect_async_step(plan.thread, frame, lookup),
                None => AsyncStep::default(),
            };
        }
        if let Some(exit) = target.inline_exit {
            tracing::debug!(frame, depth = exit.len(), "step out of an inlined frame of an outer function");
            plan.mode = Mode::Over;
            plan.ranges.clear();
            plan.inline_exit = Some(exit);
        }
        self.run_line_to(plan, target.address, target.sp)
    }

    /// Whether `pc`, reached by an instruction step of `plan`, is still on the statement
    /// the step started on, in the frame it started in: no call is being entered and the
    /// step stays inside the starting statement's ranges, which are bounded by its function.
    fn on_stepped_line(&self, plan: &LinePlan, pc: Address) -> bool
    {
        plan.mode != Mode::Out
            && plan.call.is_none()
            && plan.prologue_end.is_none()
            && plan.ranges.iter().any(|range| range.contains(&pc))
    }

    /// Whether `step` runs over a callee it would enter: one whose [`FrameOrigin`], by
    /// its name or its source file, the [`step_filter`](Self::step_filter) skips.
    fn step_avoids(&self, function: &FunctionAddress, position: &SourcePosition) -> bool
    {
        self.step_filter
            .skips(FrameOrigin::classify(Some(&function.name), position.file.as_deref()))
    }

    /// The names of the logical frames at `pc`, outermost (the physical function) first.
    fn inline_chain_at(&mut self, pc: Address) -> Vec<String>
    {
        self.inline_frames_at(pc)
            .iter()
            .rev()
            .map(|frame| frame.symbol.display_name().to_owned())
            .collect()
    }

    pub(super) fn inline_frames_at(&mut self, pc: Address) -> Vec<crate::symbols::SymbolFrame>
    {
        match self.symbolicate(pc) {
            Ok(Some(symbolication)) => symbolication.frames,
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::debug!("no logical frames at {pc}: {error}");
                Vec::new()
            }
        }
    }

    /// The position of the inlined call a `step_into` at `pc` has entered: the outermost
    /// frame at `pc` past the frames the step started in, when it has a source line and the
    /// step filter does not skip it. `None` when the step is still in the starting frames
    /// (or has left them for an outer one).
    fn entered_inline_frame(&self, plan: &LinePlan, pc: Address) -> Option<SourcePosition>
    {
        if plan.inline_chain.is_empty() {
            return None;
        }
        // The step is in the starting function's image, already loaded by `start_line_step`.
        let frames = self.symbols.symbolicate(pc).map(|found| found.frames).unwrap_or_default();
        let outermost_first: Vec<&crate::symbols::SymbolFrame> = frames.iter().rev().collect();
        // The step must still be in the function it started in.
        if outermost_first.first()?.symbol.display_name() != plan.inline_chain[0] {
            return None;
        }
        let shared = outermost_first
            .iter()
            .zip(&plan.inline_chain)
            .take_while(|(frame, name)| frame.symbol.display_name() == name.as_str())
            .count();
        // Back in the starting frame chain, or in an outer frame of it.
        if shared == outermost_first.len() {
            return None;
        }
        let entered = outermost_first[shared];
        let position = super::location::frame_position(entered);
        position.line?;
        let origin = FrameOrigin::classify(Some(entered.symbol.display_name()), position.file.as_deref());
        (!self.step_filter.skips(origin)).then_some(position)
    }

    fn line_ranges(&self, pc: Address) -> Vec<Range<Address>>
    {
        self.symbols
            .image_for_address(pc)
            .and_then(|image| image.statement_at_address(pc).ok().flatten())
            .map_or_else(Vec::new, |line| line.ranges)
    }

    #[tracing::instrument(level = "trace", skip_all)]
    fn advance_line(&mut self, plan: &mut LinePlan) -> Result<()>
    {
        if plan.position.line.is_none() && plan.inline_exit.is_none() {
            return self.step_instruction(plan.thread);
        }
        let registers = self.backend.read_registers(plan.thread)?;
        let mut instruction = self.backend.read_memory(registers.pc, 4)?;
        self.overlay_originals(registers.pc, &mut instruction);
        if let Some(return_pc) = self.arch()?.call_return_address(registers.pc, &instruction) {
            tracing::trace!(pc = %registers.pc, %return_pc, "call instruction");
            if plan.mode == Mode::Over || plan.prologue_end.is_some() {
                return self.run_line_to(plan, return_pc, registers.sp);
            }
            plan.call = Some((return_pc, registers.sp));
        }
        self.step_instruction(plan.thread)
    }

    #[tracing::instrument(level = "debug", skip(self, plan), fields(%address, %sp))]
    fn run_line_to(&mut self, plan: &mut LinePlan, address: Address, sp: Address) -> Result<()>
    {
        let arm_exits = plan.exits.is_none();
        let catch_closures = std::mem::take(&mut plan.catch_closures);
        loop {
            // Stops can still be queued here (#148): `start_line_step` drains only one event
            // and drops it if it is stale, and `line_stopped` gets here after an
            // instruction step whose completion may have come with others. A breakpoint
            // stop of a private trap that is gone is among them when an interrupt ended
            // the operation that owned the trap before the trap's exception was taken
            // (#142). `pending_event` drops it, as for `resume`, and anything else is
            // deferred.
            if let Some(event) = self.pending_event()? {
                if self.swallow_queued_breakpoint(&event)? {
                    continue;
                }
                tracing::debug!(?event, "retaining a queued stop instead of running to the return");
                self.deferred = Some(event);
                break;
            }
            let (id, owner) = self.take_site(address)?;
            plan.run_to = Some(RunTo { address, sp, id, owner });
            if arm_exits {
                self.arm_exit_hooks(&mut plan.exits, plan.thread)?;
            }
            if catch_closures {
                self.arm_closure_traps(&mut plan.closures, plan.origin)?;
            }
            if let Some(entry) = plan.leaving_filtered {
                self.arm_closure_trap_at(&mut plan.closures, entry)?;
            }
            // start_continue also executes a restored instruction if the call itself is
            // at a user breakpoint (or a running peer is at one), each alone.
            let request = self.run_over_request(plan.thread, plan.lock_peers);
            let started = self.start_continue(request);
            match started {
                Err(error) if super::stepping::is_stop_pending(&error) => {
                    // A stop arrived after the drain above and nothing ran: put the plan
                    // back as that drain leaves it, and defer the stop the same way, or
                    // try again if it belongs to no request (see `refusal`). A target that
                    // died after the refusal fails these writes; its terminal event is
                    // still the one to report (#155). If it has not come yet the session
                    // runs, and a later `wait` takes it.
                    let released = self.release_line_return(plan);
                    plan.cleanup_pending = released.is_err();
                    self.note_refusal_cleanup(released);
                    if arm_exits {
                        let released = self.restore_exit_hooks(&mut plan.exits);
                        plan.cleanup_pending |= released.is_err();
                        self.note_refusal_cleanup(released);
                    }
                    let released = self.release_closure_traps(&mut plan.closures);
                    plan.cleanup_pending |= released.is_err();
                    self.note_refusal_cleanup(released);
                    match self.refusal()? {
                        Refusal::Stop(event) => {
                            if self.swallow_queued_breakpoint(&event)? {
                                continue;
                            }
                            self.deferred = Some(event);
                            break;
                        }
                        Refusal::Retry => tracing::debug!("retrying the run to the return"),
                        Refusal::Pending => break,
                    }
                }
                started => {
                    started?;
                    self.stale_step = None;
                    break;
                }
            }
        }
        self.state = SessionState::Running;
        self.last_stop = None;
        self.reset_selected_frame();
        Ok(())
    }

    /// The resume that runs `thread` while a line step waits for its return trap: every
    /// thread but those holding an undelivered signal, or `thread` alone with `lock_peers`.
    /// A peer that keeps its held signal stays suspended so the signal is not discarded.
    fn run_over_request(&self, thread: ThreadId, lock_peers: bool) -> ResumeRequest
    {
        if lock_peers {
            return ResumeRequest::all(ThreadAction::Suspend).with_thread(thread, ThreadAction::Continue);
        }
        self.carried_signals
            .iter()
            .filter(|(held, _)| *held != thread)
            .fold(ResumeRequest::continue_all(), |request, (held, _)| {
                request.with_thread(*held, ThreadAction::Suspend)
            })
    }

    /// Continue `thread` (see `run_over_request`) while a line step waits for its return
    /// trap: `None` once the continue starts, or the stop to report instead.
    /// A stop that comes first (still queued, or one the backend refuses the continue
    /// for) is reported, unless it belongs to no request: a breakpoint stop of a private
    /// trap that is gone or an abandoned step's late completion (see `pending_event` and
    /// `refusal`). The continue is then tried again.
    fn continue_line_thread(&mut self, thread: ThreadId, lock_peers: bool) -> Result<Option<StopEvent>>
    {
        loop {
            if let Some(event) = self.pending_event()? {
                return Ok(Some(event));
            }
            let request = self.run_over_request(thread, lock_peers);
            let started = self.start_continue(request);
            match started {
                Err(error) if super::stepping::is_stop_pending(&error) => match self.refusal()? {
                    Refusal::Stop(event) => return Ok(Some(event)),
                    Refusal::Retry => {}
                    // The target died after the refusal: a later `wait` takes its terminal
                    // event (#155).
                    Refusal::Pending => return Ok(None),
                },
                started => {
                    started?;
                    self.stale_step = None;
                    return Ok(None);
                }
            }
        }
    }

    // ---- Stops and cleanup ----

    fn release_line_return(&mut self, plan: &mut LinePlan) -> Result<()>
    {
        if let Some(site) = &plan.run_to {
            self.release_site(site.id, &site.owner)?;
            plan.run_to = None;
        }
        Ok(())
    }

    /// Attempt every site restore, keeping failed sites for retry and returning the
    /// first error.
    fn release_line_site(&mut self, plan: &mut LinePlan) -> Result<()>
    {
        let return_site = self.release_line_return(plan);
        let exits = self.restore_exit_hooks(&mut plan.exits);
        let closures = self.release_closure_traps(&mut plan.closures);
        let async_trap = self.release_async_trap(&mut plan.async_step);
        return_site.and(exits).and(closures).and(async_trap)
    }

    fn finish_line_cleanup(&mut self, mut plan: LinePlan) -> Result<()>
    {
        let result = self.release_line_site(&mut plan);
        if result.is_err() {
            plan.cleanup_pending = true;
            self.line_plan = Some(plan);
        }
        result
    }

    /// One instruction step of a non-local exit completed. Once the thread leaves the
    /// exit's image above the stack it entered with, it has landed (at a landing pad, or
    /// where a `longjmp` goes): in the guarded frame or an outer one the step ends there,
    /// otherwise the call runs on.
    fn exit_stepped_in_line(&mut self, plan: &mut LinePlan) -> Result<Option<StopEvent>>
    {
        let thread = plan.thread;
        if self.interrupt_requested {
            return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
        }
        let (Some(exits), Some(site)) = (&mut plan.exits, &plan.run_to) else {
            return Ok(Some(StopEvent::SingleStep { thread }));
        };
        let guarded = site.sp;
        match self.exit_stepped(exits)? {
            ExitStep::Stepping => {
                self.step_instruction(thread)?;
                return Ok(None);
            }
            ExitStep::Landed { pc, sp } => {
                // A user breakpoint on the landing's first instruction is that breakpoint's
                // hit, as on any line-step stop; it must not be stepped over by the continue.
                if self.armed_site_at(pc) {
                    return Ok(Some(StopEvent::Breakpoint { thread, pc }));
                }
                // A landing in the function that holds the inlined frame a `step_out` leaves
                // can be that frame's own cleanup code: step on until it is left.
                if sp == guarded
                    && let Some(exit) = plan.inline_exit.take()
                {
                    let inside = self.in_inline_frame(&exit, pc);
                    plan.inline_exit = Some(exit);
                    if inside {
                        self.release_line_site(plan)?;
                        self.advance_line(plan)?;
                        return Ok(None);
                    }
                }
                if sp >= guarded {
                    return Ok(Some(StopEvent::SingleStep { thread }));
                }
            }
            ExitStep::Lost => {}
        }
        self.run_on(plan)
    }

    /// Run the plan's thread on toward its return trap (see `continue_line_thread`). A stop
    /// that comes first is the plan's to judge, as if `wait` had delivered it: with other
    /// threads running, it can be the stepping thread's own arrival at the trap, queued
    /// behind another thread's stop there.
    fn run_on(&mut self, plan: &mut LinePlan) -> Result<Option<StopEvent>>
    {
        // Peers were running, so one that `self.threads` still names may have exited.
        // The continue reads every thread it would resume; a dead thread fails that read
        // and aborts the step. With peers locked only the stepping thread is resumed, so
        // a dead peer is never read.
        if !plan.lock_peers {
            let threads = self.backend.threads()?;
            self.update_threads(threads);
        }
        match self.continue_line_thread(plan.thread, plan.lock_peers)? {
            Some(event) => self.line_stopped(plan, event),
            None => Ok(None),
        }
    }

    /// Release the plan's temporary sites after another error, keeping that error: a
    /// cleanup failure is logged rather than replacing it.
    fn release_after_error(&mut self, plan: LinePlan)
    {
        if let Err(cleanup) = self.finish_line_cleanup(plan) {
            tracing::warn!("could not remove a temporary step breakpoint: {cleanup}");
        }
    }

    pub(super) fn cancel_line_step(&mut self) -> Result<()>
    {
        if let Some(plan) = self.line_plan.take() {
            self.state = SessionState::Stopped;
            self.finish_line_cleanup(plan)?;
        }
        Ok(())
    }

    /// Clear any traps left by an earlier source step before resuming execution.
    pub(super) fn retry_line_cleanup(&mut self) -> Result<()>
    {
        if self.line_plan.as_ref().is_some_and(|plan| plan.cleanup_pending) {
            self.cancel_line_step()?;
        }
        Ok(())
    }

    /// Called before Session counts breakpoint hits. Private rendezvous traps never
    /// become user hits, even if recursion reaches their address in a deeper frame.
    pub(super) fn finish_line_step(&mut self, event: StopEvent) -> Result<Option<StopEvent>>
    {
        let Some(mut plan) = self.line_plan.take() else {
            return Ok(Some(event));
        };
        if event.is_terminal() {
            return Ok(Some(event));
        }
        // Inspection uses the ordinary stopped-session APIs. The backend is already
        // stopped here; restore the public running state before returning to wait.
        self.state = SessionState::Stopped;
        let result = if plan.cleanup_pending {
            Ok(Some(event))
        } else {
            self.line_stopped(&mut plan, event)
        };
        match result {
            Ok(None) => {
                self.line_plan = Some(plan);
                self.state = SessionState::Running;
                self.reset_selected_frame();
                Ok(None)
            }
            Ok(Some(event)) => {
                self.finish_line_cleanup(plan)?;
                self.state = SessionState::Running;
                self.reset_selected_frame();
                Ok(Some(event))
            }
            Err(error) => {
                self.release_after_error(plan);
                Err(error)
            }
        }
    }

    /// Whether `event` is a queued breakpoint stop left over from a private trap. An
    /// interrupt can stop a thread just as it reaches a trap, whose exception is delivered
    /// after the operation has ended. Retry any pending restore of that site before
    /// checking for a trap in memory. With `thread`, only a stop of that thread qualifies.
    pub(super) fn stale_trap(&mut self, thread: Option<ThreadId>, event: &StopEvent) -> Result<bool>
    {
        let StopEvent::Breakpoint { thread: stopped, pc } = *event else {
            return Ok(false);
        };
        if thread.is_some_and(|thread| stopped != thread) {
            return Ok(false);
        }
        let arch = self.arch()?;
        let address = arch.pc_after_trap(pc);
        // A hardware breakpoint stop has no trap in memory; it is real while one is set.
        if self.hardware_site_at(address) {
            return Ok(false);
        }
        if let Some(id) = self.breakpoints.id_for_kind(address, BreakpointKind::Software) {
            if self.breakpoint_at(address).is_some() || self.is_panic_trap(address) || self.is_image_load_trap(address) {
                return Ok(false);
            }
            if self.line_plan.as_ref().is_some_and(|plan| plan.cleanup_pending_at(id)) {
                self.retry_line_cleanup()?;
            } else if self.handler_exits.as_ref().is_some_and(|exits| exits.cleanup_pending_at(id)) {
                self.retry_handler_cleanup()?;
            } else {
                return Ok(false);
            }
            // A temporarily enabled site may still have a disabled entry after cleanup.
            if self.breakpoints.get(id).is_some_and(|entry| entry.info.enabled) {
                return Ok(false);
            }
        }
        // Any trap instruction in memory makes the stop a real one: the program's own
        // (an arm64 `brk #1` Rust emits for a trap) as well as a trap of this session.
        let memory = self.backend.read_memory(address, arch.trap_instruction().len())?;
        Ok(!arch.is_trap_instruction(&memory))
    }

    #[tracing::instrument(level = "debug", skip(self, plan), fields(mode = ?plan.mode))]
    fn line_stopped(&mut self, plan: &mut LinePlan, event: StopEvent) -> Result<Option<StopEvent>>
    {
        if plan.async_step.is_waiting() {
            return self.async_continuation_stopped(plan, event);
        }
        let hook = match (&plan.run_to, &plan.exits) {
            (Some(_), Some(exits)) => self.exit_hook_hit(exits, &event)?,
            _ => None,
        };
        if let Some((thread, image)) = hook.filter(|&(thread, _)| thread == plan.thread) {
            if self.interrupt_requested {
                return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
            }
            if let Some(exits) = &mut plan.exits {
                self.begin_exit(exits, image)?;
            }
            self.step_instruction(thread)?;
            return Ok(None);
        }
        // Another thread, running while this one runs over a call, reached one of the
        // plan's private traps: step it over (`start_continue` does) and run on. While
        // the stepping thread is tracing a non-local exit, that continue would resume it
        // freely and run past the landing. The peer stays where it stopped; the trace
        // goes on, and the run-over that follows the trace steps the peer off the trap.
        // This stop is already taken, so `step_instruction` does not see it queued and
        // defer it again.
        if let StopEvent::Breakpoint { thread, pc } = event
            && thread != plan.thread
            && plan.private_site_at(self.arch()?.pc_after_trap(pc))
        {
            if self.interrupt_requested {
                return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
            }
            // A thread born during the run is not in the list yet; `start_continue` steps
            // over traps only for the threads it knows. `run_on` refreshes when peers
            // were running; a locked step does not.
            if plan.lock_peers && !self.threads.contains(&thread) {
                let threads = self.backend.threads()?;
                self.update_threads(threads);
            }
            if plan.exits.as_ref().is_some_and(ExitHooks::leaving) {
                self.step_instruction(plan.thread)?;
                return Ok(None);
            }
            return self.run_on(plan);
        }
        if plan.exits.as_ref().is_some_and(ExitHooks::leaving) && event == (StopEvent::SingleStep { thread: plan.thread }) {
            return self.exit_stepped_in_line(plan);
        }
        // The stepping thread entered a closure of the starting function from a call the
        // step runs over: the step ends there, unless a user breakpoint owns the site and
        // its hit counts (then it is that breakpoint's stop).
        if let StopEvent::Breakpoint { thread, pc } = event
            && thread == plan.thread
            && let address = self.arch()?.pc_after_trap(pc)
            && let Some(user) = plan.closures.armed_at(address)
            && (!user || self.swallow_breakpoint_hit(thread, address))
        {
            if self.interrupt_requested {
                return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
            }
            tracing::debug!(%address, "step entered a closure from a call it runs over");
            return Ok(Some(StopEvent::SingleStep { thread }));
        }
        if let Some(site) = &plan.run_to {
            if let StopEvent::Breakpoint { thread, pc } = event
                && thread == plan.thread
                && self.arch()?.pc_after_trap(pc) == site.address
                && (!matches!(site.owner, SiteOwner::User) || self.swallow_breakpoint_hit(thread, site.address))
            {
                let registers = self.backend.read_registers(thread)?;
                if registers.sp != site.sp {
                    // An interrupt the backend dropped because this trap was queued
                    // ends the operation here; the caller releases the private site.
                    if self.interrupt_requested {
                        return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
                    }
                    // The same instruction in a deeper recursive frame. Step off
                    // the private trap and continue waiting for the guarded frame.
                    tracing::debug!(sp = %registers.sp, guarded = %site.sp, "return trap hit in a deeper frame");
                    return self.run_on(plan);
                }
                if plan.mode == Mode::Out {
                    if self.suspend_if_async_pending(plan, registers.pc, false)? {
                        return Ok(None);
                    }
                    return Ok(Some(StopEvent::SingleStep { thread }));
                }
                self.release_line_site(plan)?;
                if plan.leaving_filtered.take().is_some() {
                    return self.returned_past_filtered(plan, registers.pc);
                }
            } else if self.stale_trap(Some(plan.thread), &event)? {
                self.advance_line(plan)?;
                return Ok(None);
            } else if let StopEvent::Breakpoint { thread, pc } = event
                && {
                    let address = self.arch()?.pc_after_trap(pc);
                    self.swallow_image_load_hit(thread, address) || self.swallow_breakpoint_hit(thread, address)
                }
            {
                if self.interrupt_requested {
                    return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
                }
                if plan.lock_peers && !self.threads.contains(&thread) {
                    let threads = self.backend.threads()?;
                    self.update_threads(threads);
                }
                if plan.exits.as_ref().is_some_and(ExitHooks::leaving) {
                    self.step_instruction(plan.thread)?;
                    return Ok(None);
                }
                return self.run_on(plan);
            } else {
                return Ok(Some(event));
            }
        } else if self.stale_trap(Some(plan.thread), &event)? {
            // The thread has not executed the instruction at the old trap's address yet.
            self.advance_line(plan)?;
            return Ok(None);
        } else if self.swallow_queued_breakpoint(&event)? {
            if self.interrupt_requested {
                return Ok(Some(StopEvent::Interrupted {
                    thread: event.thread().or(Some(plan.thread)),
                }));
            }
            self.advance_line(plan)?;
            return Ok(None);
        } else if event != (StopEvent::SingleStep { thread: plan.thread }) {
            return Ok(Some(event));
        }
        if self.interrupt_requested {
            return Ok(Some(StopEvent::Interrupted {
                thread: Some(plan.thread),
            }));
        }
        let registers = self.backend.read_registers(plan.thread)?;
        // A single step can land directly on a user trap before executing it. Do
        // not let the next instruction step silently step over that user site, unless
        // the site is still on the line being stepped, in the same frame: a call line
        // has a site before the call and one after it returns (#580), and stopping at
        // the second would end `next` on the line it started from.
        if self.armed_site_at(registers.pc)
            && !self.on_stepped_line(plan, registers.pc)
            && !self.swallow_image_load_hit(plan.thread, registers.pc)
            && !self.swallow_breakpoint_hit(plan.thread, registers.pc)
        {
            return Ok(Some(StopEvent::Breakpoint {
                thread: plan.thread,
                pc: registers.pc,
            }));
        }
        if let Some((return_pc, sp)) = plan.call.take() {
            let position = self.position_at(registers.pc, None);
            let function = self
                .symbols
                .image_for_address(registers.pc)
                .and_then(|image| image.function_containing(registers.pc).ok().flatten());
            if let Some(function) =
                function.filter(|function| position.line.is_some() && !self.step_avoids(function, &position))
            {
                plan.prologue_end = Some(function.after_prologue);
            } else {
                plan.catch_closures = true;
                self.run_line_to(plan, return_pc, sp)?;
                return Ok(None);
            }
        }
        if let Some(exit) = plan.inline_exit.take() {
            if self.in_inline_frame(&exit, registers.pc) || self.in_caller_without_line(&exit, registers.pc) {
                plan.inline_exit = Some(exit);
                self.advance_line(plan)?;
                return Ok(None);
            }
            self.left_inline_frame(plan.thread, &exit, registers.pc);
            return Ok(Some(StopEvent::SingleStep { thread: plan.thread }));
        }
        if plan.mode == Mode::Into
            && plan.prologue_end.is_none()
            && let Some(position) = self.entered_inline_frame(plan, registers.pc)
        {
            tracing::debug!(pc = %registers.pc, function = ?position.function, "entered an inlined call");
            self.inline_step = Some(super::InlineStep {
                generation: self.stop_generation,
                thread: plan.thread,
                position,
            });
            return Ok(Some(StopEvent::SingleStep { thread: plan.thread }));
        }
        if let Some(end) = plan.prologue_end {
            if registers.pc >= end {
                return Ok(Some(StopEvent::SingleStep { thread: plan.thread }));
            }
        } else if plan.position.line.is_none() {
            return Ok(Some(StopEvent::SingleStep { thread: plan.thread }));
        } else if plan.ranges.iter().any(|range| range.contains(&registers.pc)) {
            plan.async_step.clear_resuming_await();
        } else {
            let position = self.position_at(registers.pc, None);
            if plan.async_step.is_resuming_await() {
                if plan.async_step.is_dispatch_position(&position) {
                    self.advance_line(plan)?;
                    return Ok(None);
                }
                plan.async_step.clear_resuming_await();
            }
            if self.suspend_if_async_pending(plan, registers.pc, true)? {
                return Ok(None);
            }
            // Inlined helpers can have line rows in std while the physical source
            // position is still the original statement. Keep those within this step.
            if position.line.is_some() && position != plan.position {
                if self.leave_filtered(plan, &registers)? {
                    return Ok(None);
                }
                return Ok(Some(StopEvent::SingleStep { thread: plan.thread }));
            }
        }
        self.advance_line(plan)?;
        Ok(None)
    }

    // ---- Leaving filtered callers ----

    /// A step that started in code the step filter does not skip has left the function it
    /// started in for another line, at `registers`. When that line is in a function the
    /// filter skips (the step returned into the standard library calling a closure), run
    /// on to the innermost caller the filter does not skip, trapping the starting function
    /// on the way (issue #1021), and return `true`. Without such a caller (the step left
    /// `main` or a thread's entry closure) or with the filter off, return `false`: the step
    /// stops where it is.
    fn leave_filtered(&mut self, plan: &mut LinePlan, registers: &Registers) -> Result<bool>
    {
        let started_in = FrameOrigin::classify(plan.position.function.as_deref(), plan.position.file.as_deref());
        if plan.mode == Mode::Out || self.step_filter.skips(started_in) {
            return Ok(false);
        }
        let function_at = |session: &Self, pc: Address| {
            session
                .symbols
                .image_for_address(pc)
                .and_then(|image| image.function_containing(pc).ok().flatten())
        };
        let Some(start) = function_at(self, plan.origin) else {
            return Ok(false);
        };
        if function_at(self, registers.pc).is_some_and(|function| function.entry == start.entry) {
            return Ok(false);
        }
        let frames = match self.stack_trace_for(plan.thread, 64) {
            Ok(frames) => frames,
            Err(error) => {
                tracing::debug!("no stack to leave filtered callers by: {error}");
                return Ok(false);
            }
        };
        let skipped = |origin: FrameOrigin| origin == FrameOrigin::Unknown || self.step_filter.skips(origin);
        if !frames.first().is_some_and(|frame| skipped(frame.origin())) {
            return Ok(false);
        }
        // The frames the current physical function holds: its inlined frames, then itself.
        let Some(innermost) = frames.iter().position(|frame| !frame.is_inlined()) else {
            return Ok(false);
        };
        let Some(caller) = frames.iter().skip(innermost + 1).find(|frame| !skipped(frame.origin())) else {
            tracing::debug!("no caller outside the step filter; the step stops in filtered code");
            return Ok(false);
        };
        let (address, sp) = (caller.pc, caller.sp);
        tracing::debug!(%address, function = ?caller.symbol, "step returned into filtered code; running to its caller");
        plan.leaving_filtered = Some(start.after_prologue);
        self.run_line_to(plan, address, sp)?;
        Ok(true)
    }

    /// The run of `leave_filtered` reached its caller, mid-statement at `pc`: step on to
    /// that statement's end, as the step would from it, unless `pc` starts a statement.
    fn returned_past_filtered(&mut self, plan: &mut LinePlan, pc: Address) -> Result<Option<StopEvent>>
    {
        let position = self.position_at(pc, None);
        let ranges = self.line_ranges(pc);
        if position.line.is_none() || ranges.iter().any(|range| range.start == pc) {
            return Ok(Some(StopEvent::SingleStep { thread: plan.thread }));
        }
        // The step now runs in the caller: its closures and its return are the ones to
        // trap from here on.
        plan.position = position;
        plan.ranges = ranges;
        plan.origin = pc;
        // Released with the return trap; drop the entries found for the old origin.
        plan.closures = ClosureTraps::default();
        if plan.mode == Mode::Into {
            plan.inline_chain = self.inline_chain_at(pc);
        }
        self.advance_line(plan)?;
        Ok(None)
    }

    // ---- Async continuations ----

    /// When `plan`'s coroutine has just returned `Poll::Pending` (`CoroutineState::Suspend`),
    /// release any active return/exit/closure traps, plant a task-scoped continuation trap on
    /// the coroutine's poll re-entry, and resume execution. Returns `true` when the step is
    /// now waiting for that coroutine to be re-polled.
    fn suspend_if_async_pending(&mut self, plan: &mut LinePlan, pc: Address, require_left_function: bool) -> Result<bool>
    {
        if !self.coroutine_suspended(&plan.async_step, pc, require_left_function) {
            return Ok(false);
        }
        self.release_line_site(plan)?;
        loop {
            if let Some(event) = self.pending_event()? {
                if self.swallow_queued_breakpoint(&event)? {
                    continue;
                }
                tracing::debug!(?event, "retaining a queued stop instead of waiting for async continuation");
                self.deferred = Some(event);
                break;
            }
            if !self.arm_async_trap(&mut plan.async_step)? {
                return Ok(false);
            }
            if !plan.lock_peers {
                let threads = self.backend.threads()?;
                self.update_threads(threads);
            }
            let request = self.run_over_request(plan.thread, plan.lock_peers);
            let started = self.start_continue(request);
            match started {
                Err(error) if super::stepping::is_stop_pending(&error) => {
                    let released = self.release_async_trap(&mut plan.async_step);
                    plan.cleanup_pending |= released.is_err();
                    self.note_refusal_cleanup(released);
                    match self.refusal()? {
                        Refusal::Stop(event) => {
                            if self.swallow_queued_breakpoint(&event)? {
                                continue;
                            }
                            self.deferred = Some(event);
                            break;
                        }
                        Refusal::Retry => tracing::debug!("retrying async continuation wait"),
                        Refusal::Pending => break,
                    }
                }
                started => {
                    started?;
                    self.stale_step = None;
                    break;
                }
            }
        }
        self.state = SessionState::Running;
        self.last_stop = None;
        self.reset_selected_frame();
        Ok(true)
    }

    /// Judge a stop while `plan` is waiting for its suspended coroutine to be re-polled.
    /// Any OS thread may pick up the task (work-stealing), and other concurrent tasks polling
    /// the same `async fn` are stepped over the trap and continue unreported.
    fn async_continuation_stopped(&mut self, plan: &mut LinePlan, event: StopEvent) -> Result<Option<StopEvent>>
    {
        if let StopEvent::Breakpoint { thread, pc } = event
            && let address = self.arch()?.pc_after_trap(pc)
            && let Some(user) = plan.async_step.armed_at(address)
        {
            if self.interrupt_requested {
                return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
            }
            if !self.threads.contains(&thread) {
                let threads = self.backend.threads()?;
                self.update_threads(threads);
            }
            let matches = self.matches_async_continuation(&plan.async_step, thread, address);
            if user && !self.swallow_breakpoint_hit(thread, address) {
                return Ok(Some(event));
            }
            if !matches {
                tracing::trace!(
                    thread = thread.raw(),
                    %address,
                    "ignoring other task at async continuation trap"
                );
                return self.run_on(plan);
            }
            tracing::debug!(
                old_thread = plan.thread.raw(),
                new_thread = thread.raw(),
                %address,
                "resuming source step on matching async task"
            );
            self.release_async_trap(&mut plan.async_step)?;
            plan.thread = thread;
            if plan.mode == Mode::Out {
                return match self.step_out_target(thread, 0) {
                    Ok(target) => {
                        self.run_line_to(plan, target.address, target.sp)?;
                        Ok(None)
                    }
                    Err(DebuggerError::InvalidArgument(_)) => Ok(Some(StopEvent::SingleStep { thread })),
                    Err(error) => Err(error),
                };
            }
            plan.async_step.set_resuming_await();
            self.advance_line(plan)?;
            return Ok(None);
        }
        if self.stale_trap(None, &event)? {
            return self.run_on(plan);
        }
        if let StopEvent::Breakpoint { thread, pc } = event
            && {
                let address = self.arch()?.pc_after_trap(pc);
                self.swallow_image_load_hit(thread, address) || self.swallow_breakpoint_hit(thread, address)
            }
        {
            if self.interrupt_requested {
                return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
            }
            if !self.threads.contains(&thread) {
                let threads = self.backend.threads()?;
                self.update_threads(threads);
            }
            return self.run_on(plan);
        }
        Ok(Some(event))
    }
}
