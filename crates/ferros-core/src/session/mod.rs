//! # Session: the portable debugging engine
//!
//! A [`Session`] owns one [`Backend`] (as a `Box<dyn Backend>`) and adds the *policy*
//! that is the same on every operating system. The backend only provides *mechanism*.
//!
//! | Concern                                         | Policy here (`Session`)                              | Mechanism (`Backend`)                    |
//! |-------------------------------------------------|------------------------------------------------------|------------------------------------------|
//! | Which calls are legal                           | Typed errors before the backend is called            | `BackendError::InvalidState` as a guard  |
//! | Threads                                         | Selected thread, follows the stopping thread         | `threads`                                |
//! | Software breakpoints                            | Breakpoint table, original bytes, hit counts         | `read_memory`, `write_memory`            |
//! | Breakpoint stops                                | Map the pc with `Arch::pc_after_trap`, count hits    | Report the raw pc                        |
//! | Stack traces and symbols                        | Symbol cache, unwinder                               | `read_registers`, `read_memory`, `images` |
//! | Process control                                 | State tracking, drain pending events before resuming | `launch`, `attach`, `detach`, `resume`, `wait` |
//!
//! ## State machine
//!
//! ```text
//!  NotStarted --launch/attach--> Stopped --resume/step_instruction--> Running
//!      ^                          ^  |                                    |
//!      |                          |  |   wait returns a non-terminal event (e.g. after interrupt)
//!      |                          +--|------------------------------------+
//!      +------- detach --------------+                                    |
//!  Exited <------- wait returns a terminal event -------------------------+
//!  Exited <------- kill (from Stopped or Running) ------------------------+
//!  Exited --launch/attach--> Stopped
//! ```
//!
//! | Call                                                       | NotStarted / Exited | Stopped             | Running        |
//! |------------------------------------------------------------|---------------------|---------------------|----------------|
//! | `launch`, `attach`                                         | yes                 | `AlreadyAttached`   | `AlreadyAttached` |
//! | `detach`, `resume`, `resume_with_signal`, `step_instruction` | `NotAttached`       | yes                 | `NotStopped`   |
//! | `interrupt`                                                | `NotAttached`       | yes (no-op)         | yes            |
//! | `kill`                                                     | `NotAttached`       | yes                 | yes            |
//! | `threads`, `select_thread`, registers, memory, regions     | `NotAttached`       | yes                 | `NotStopped`   |
//! | `set_breakpoint` (source), `delete_breakpoint`, `enable_breakpoint`, `disable_breakpoint` | yes | yes | `NotStopped` |
//! | `set_breakpoint` (address)                                 | `NotAttached`       | yes                 | `NotStopped`   |
//! | `stack_trace`, `symbolicate`, `images`, `disassemble`      | `NotAttached`       | yes                 | `NotStopped`   |
//! | `select_frame`, `selected_stack_frame`                     | `NotAttached`       | yes                 | `NotStopped`   |
//! | `wait(Some(timeout))`                                      | `NotAttached`       | yes (drains events) | yes            |
//! | `wait(None)`                                               | `NotAttached`       | pending event, else `NotRunning` | yes |
//! | `state`, `pid`, `architecture`, `last_stop`, `breakpoints`, `breakpoint` | yes   | yes                 | yes            |
//!
//! Each error in the table is a [`DebuggerError`] variant and is returned before the
//! backend is called. A call that fails leaves the session in the state it was in, except when
//! `wait` has consumed an internal step stop before a later backend operation fails.
//! In that case the session is stopped with no last stop.
//!
//! - After `launch` or `attach` the first thread is selected and [`Session::last_stop`]
//!   is `None` (the initial stop has no event).
//! - On a stop event that names a thread, that thread is selected. If the selected
//!   thread no longer exists after a stop, the first thread is selected.
//! - The selected frame is index 0, the innermost frame, after `launch`, `attach`,
//!   every resume, every stop, and [`Session::select_thread`]. Only a
//!   [`StopEvent::ErrorPropagated`] selects the program's own frame that the error is from.
//!   [`Session::select_frame`] chooses another frame of that thread, and
//!   [`Session::select_frame_at`] the frame a source position names. Inline frames
//!   count, as in [`Session::stack_trace`].
//! - A terminal event ([`StopEvent::is_terminal`]) moves the session to
//!   [`SessionState::Exited`]: the pid, thread list and selection are cleared and the
//!   breakpoint table is emptied (the process memory that held the traps is gone).
//!
//! - [`StopEvent::Exec`] keeps the process, its pid and its [ownership](self#ownership), and
//!   the session is [`SessionState::Stopped`] as after `launch`, with the event as its last
//!   stop. Everything about the old program is forgotten without writing to the new one:
//!   its images, traps, watchpoints, held signals and a step in progress. File and function
//!   breakpoints are resolved again in the new program; address breakpoints are deleted.
//! - [`Session::kill`] also moves the session to [`SessionState::Exited`], with
//!   [`Session::last_stop`] set to `StopEvent::killed(SIGKILL)` (the backend
//!   reports no event for a kill).
//!
//! ## Ownership
//!
//! Dropping the session kills a process it launched. For an attached process, drop
//! interrupts a running target and waits up to [`DROP_STOP_TIMEOUT`] for a stop.
//! Once stopped, drop restores every trap before detaching. If the wait expires or
//! trap restoration fails, the backend keeps the target traced and stopped (stopping
//! it first if no stop arrived; a failure to stop is only logged). The hold lasts as
//! long as the debugger process: the backend documents what its platform does to a
//! still-traced target when the debugger exits (on macOS the kernel kills it).
//! Call [`Session::kill`] or [`Session::detach`] to end a session deliberately and see errors.
//! [`Session::ownership`] tells which rule applies.

#![forbid(unsafe_code)]

mod arrivals;
mod async_frames;
mod async_stepping;
mod async_tasks;
mod breakpoints;
mod conditions;
mod disassemble;
mod error_catch;
mod error_chains;
mod error_paths;
mod error_returns;
mod exits;
mod frames;
mod hardware_breakpoints;
mod image_loads;
mod images;
mod inline_exit;
mod late_steps;
mod lifecycle;
mod line_stepping;
mod listing;
mod location;
mod panics;
mod passed_signals;
mod replaced_program;
mod stack;
mod stale_traps;
mod statics;
mod step_closures;
mod stepping;
#[cfg(test)]
mod tests;
mod thread_stops;
mod unverified_compiler;
mod value_tree;
mod variables;
mod watchpoints;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use self::async_frames::{AsyncFrame, AsyncFrameVariables};
pub use self::breakpoints::{BreakpointHit, HitCondition, LogicalBreakpoint, LogicalBreakpointId};
pub use self::conditions::{
    LogCollect, LogRun, LogSample, LogSeries, LogpointMessage, LogpointReport, MAX_COLLECT_DISTINCT, MAX_COLLECT_RUNS,
    MAX_COLLECT_SAMPLES,
};
pub use self::disassemble::{DisassembledInstruction, MAX_DISASSEMBLY};
pub use self::error_catch::{ErrorCatchMode, ErrorCatchStatus, ErrorRecording, OwnCode};
pub use self::error_chains::{
    ErrorChain, ErrorChainFrame, ErrorLocal, MAX_ERROR_CHAIN_FRAMES, MAX_ERROR_HITS, MAX_ERROR_LOCALS,
};
pub use self::error_returns::{ErrorPropagation, MAX_ERROR_SITES};
pub use self::location::{BreakpointLocation, BreakpointSite, ResolvedLocation, SourcePosition};
pub use self::thread_stops::ThreadStopReason;
pub use self::unverified_compiler::UnverifiedCompiler;
pub use self::variables::{FrameKey, FrameScopeId, NoVariableInfo};
pub use self::watchpoints::{Watchpoint, WatchpointHit, WatchpointId};
use crate::backend::{Backend, StopEvent};
use crate::breakpoints::BreakpointStore;
use crate::error::{DebuggerError, Result};
use crate::objfile::ObjectFormat;
use crate::runtime::{NoRuntime, TargetRuntime};
use crate::symbols::SymbolCache;
use crate::types::{Address, Architecture, MemoryRegion, ProcessId, Registers, StepFilter, ThreadId};

/// Where a [`Session`] is in its state machine. See the [module documentation](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState
{
    /// No process yet, or the last one was detached.
    NotStarted,
    /// The process exists and every thread is stopped.
    Stopped,
    /// The process was resumed and has not reported a stop yet.
    Running,
    /// The process exited or was killed; a new `launch` or `attach` is allowed.
    Exited,
}

/// The inlined frame a source step stopped in (a `step_into` entering an inlined call, or
/// a `step_out` of one back to an inlined caller): the stop it was reported by and the
/// inlined frame's position.
struct InlineStep
{
    generation: u64,
    thread: ThreadId,
    position: SourcePosition,
}

/// Portable debugging engine driving one [`Backend`].
///
/// See the [module documentation](self) for the state machine and the division of
/// labour with the backend. A `Session` is [`Send`]: it can be moved to the thread that
/// issues every call, as the backend's threading rules require.
pub struct Session
{
    backend: Box<dyn Backend>,
    /// The object-file format of the target's images, for container questions the
    /// backend does not answer (symbol tables of code without DWARF).
    format: Arc<dyn ObjectFormat>,
    /// What the platform's system code does in the target (non-local exit entries,
    /// signal trampolines); [`NoRuntime`] until [`with_runtime`](Self::with_runtime).
    runtime: Arc<dyn TargetRuntime>,
    state: SessionState,
    ownership: Option<ProcessOwnership>,
    pid: Option<ProcessId>,
    threads: Vec<ThreadId>,
    selected: Option<ThreadId>,
    /// Index into the selected thread's backtrace. `0` is the innermost frame.
    /// Reset when the process resumes or stops and when the selected thread changes.
    selected_frame: usize,
    last_stop: Option<StopEvent>,
    /// Whether the last reported signal has been carried or discarded.
    last_signal_taken: bool,
    /// A stop event drained from the backend by `resume`, returned by the next `wait`.
    deferred: Option<StopEvent>,
    /// The [`StopEvent::Exec`] taken from the backend and not reported yet (see
    /// `replaced_program`).
    replaced: Option<StopEvent>,
    step_plan: Option<stepping::StepPlan>,
    line_plan: Option<line_stepping::LinePlan>,
    /// The inlined call the last source step entered (see `Session::inline_step_position`).
    inline_step: Option<InlineStep>,
    handler_return: Option<stepping::HandlerReturn>,
    /// Non-local exit traps armed while a continue runs a stopped handler on (see
    /// `HandlerReturn`), so a handler that leaves by `siglongjmp` gives up its rendezvous.
    handler_exits: Option<exits::ExitHooks>,
    /// Exit images found in this process (see `exits`), each read once.
    exit_images: Vec<exits::ExitImage>,
    /// Opt-in traps on the target runtime's panic entry (see `panics`).
    panic_hooks: panics::PanicHooks,
    /// Opt-in traps where `?` passes an error up, and what they recorded (see
    /// `error_returns`).
    error_returns: error_returns::ErrorReturns,
    /// Internal trap on the dynamic loader's image-load notifier while pending
    /// breakpoints exist (see `image_loads`).
    image_load_hook: Option<image_loads::ImageLoadHook>,
    interrupt_requested: bool,
    /// Whether source steps keep every other thread suspended while running over a call
    /// (see [`Session::set_scheduler_locking`]).
    scheduler_locking: bool,
    /// Which callees `step` runs over (see [`Session::set_step_filter`]).
    step_filter: StepFilter,
    /// A backend `wait` error met while `resume` drove a step-over, returned by the
    /// next `wait`.
    deferred_error: Option<DebuggerError>,
    /// Instruction steps another stop ended, whose completions may still come (see
    /// `late_steps`).
    late_steps: late_steps::LateSteps,
    /// Which threads at a breakpoint have hit it (see `arrivals`).
    arrivals: arrivals::Arrivals,
    /// Latest held signals carried over from reported stops. They remain available
    /// until their threads resume, a user request suppresses them, or their threads exit.
    carried_signals: Vec<(ThreadId, i32)>,
    /// Signals passed on without a stop, those waiting for delivery and the run they cut
    /// short (see `passed_signals`).
    passing: passed_signals::Passing,
    /// Traps removed from the program whose stops may still come (see `stale_traps`).
    removed_traps: stale_traps::RemovedTraps,
    /// A failure to put back what a resume the backend refused had changed, kept until the
    /// refused stop is taken (see `Session::refusal`).
    refusal_cleanup: Option<DebuggerError>,
    /// When the [`Session::wait`] in progress must return, if it has a timeout: a refused
    /// internal resume waits no longer for its stop (see `Session::refusal`).
    wait_deadline: Option<Instant>,
    breakpoints: BreakpointStore,
    /// Logical breakpoints, ordered by id; their sites live in `breakpoints`.
    logical: Vec<LogicalBreakpoint>,
    /// Number of the last logical breakpoint id handed out.
    next_logical: u64,
    /// Logical breakpoints enabled when a `detach` that has not finished yet began.
    /// Restoring traps disables them; a retried detach puts this intent back.
    detach_intent: Option<Vec<LogicalBreakpointId>>,
    symbols: SymbolCache,
    /// Live executable mappings and their symbol-loading state.
    loaded_images: Vec<images::SessionImage>,
    /// Counter identifying the current symbol request; see `begin_symbol_request`.
    symbol_request: u64,
    /// Function pointer targets named from symbol tables in this stop, misses included.
    entry_names: stack::EntryNames,
    /// Counter of stops the backend reported, raised by `backend_wait`. An image whose
    /// build id is [`BuildIdentity::Absent`](crate::types::BuildIdentity::Absent) is kept
    /// only while this is unchanged: within one stop the process cannot replace it.
    stop_generation: u64,
    /// Unwound stack traces for the current stop, keyed by thread. Cleared whenever
    /// execution resumes, target registers or memory are written, or images change.
    stack_cache: HashMap<ThreadId, stack::CachedStack>,
    /// Async tasks and task backtraces read in the current stop, cleared with
    /// `stack_cache`.
    async_cache: async_tasks::AsyncCache,
    /// What the value-tree handles of the current stop name (see `value_tree`).
    value_handles: value_tree::Handles,
    /// The breakpoint the last judged breakpoint stop belongs to (see `conditions`).
    judged: Option<conditions::Judged>,
    /// Logpoint messages not yet taken (see `conditions`).
    logpoint_messages: Vec<LogpointMessage>,
    /// Logpoint messages dropped since the last one queued.
    dropped_logs: u64,
    /// In-flight `collect` logpoint aggregators, keyed by logical breakpoint id.
    logpoint_collectors: BTreeMap<LogicalBreakpointId, conditions::LogCollector>,
    /// Aggregated `collect` logpoint reports flushed at the last stop or exit.
    logpoint_reports: Vec<LogpointReport>,
    /// Pending logical breakpoints that resolved since the last call to
    /// [`Session::take_breakpoint_changes`].
    breakpoint_changes: Vec<LogicalBreakpoint>,
    /// Hardware watchpoints of the current process (see `watchpoints`).
    watches: watchpoints::Watches,
    /// The hardware execution breakpoint addresses programmed into the backend now (see
    /// `hardware_breakpoints`).
    hardware_armed: Vec<Address>,
}

/// How the session got its process, which decides what dropping the session does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessOwnership
{
    /// Started by [`Session::launch`]: killed when the session is dropped.
    Launched,
    /// Taken over by [`Session::attach`]: released, still running, when the session is
    /// dropped after a stop with every trap restored. Otherwise the backend holds it
    /// stopped and traced (see [`Backend::hold_attached_on_drop`]).
    Attached,
}

/// Signal number of `SIGKILL` (9 on every POSIX system), reported in
/// [`StopEvent::Killed`] by [`Session::kill`].
pub const SIGKILL: i32 = 9;

impl std::fmt::Debug for Session
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("Session")
            .field("state", &self.state)
            .field("pid", &self.pid)
            .field("threads", &self.threads)
            .field("selected", &self.selected)
            .field("selected_frame", &self.selected_frame)
            .field("last_stop", &self.last_stop)
            .field("breakpoints", &self.breakpoints)
            .finish_non_exhaustive()
    }
}

impl Drop for Session
{
    /// Kill a launched process or release an attached process once its traps are gone.
    ///
    /// - Launched: the original bytes of every inserted trap are restored while it is
    ///   stopped (harmless, and it keeps the target's memory honest for a backend that
    ///   outlives the call), then the process is killed with [`Backend::kill`], whether
    ///   it is stopped or running.
    /// - Attached: interrupt a running process and wait up to [`DROP_STOP_TIMEOUT`].
    ///   A stopped process is detached after every trap is restored. On timeout or
    ///   restore failure, [`Backend::hold_attached_on_drop`] retains the stop and trace.
    ///
    /// Call [`Session::kill`] or [`Session::detach`] to end a session deliberately and see errors.
    fn drop(&mut self)
    {
        self.step_plan = None;
        self.line_plan = None;
        self.interrupt_requested = false;
        match (self.ownership, self.state) {
            (Some(ProcessOwnership::Launched), SessionState::Stopped) => {
                let _ = self.restore_all_traps();
                let _ = self.backend.kill();
            }
            (Some(ProcessOwnership::Launched), SessionState::Running) => {
                let _ = self.backend.kill();
            }
            (Some(ProcessOwnership::Attached), SessionState::Running | SessionState::Stopped) => {
                if self.state == SessionState::Running {
                    self.stop_for_release();
                }
                match self.state {
                    SessionState::Stopped => match self
                        .restore_all_traps()
                        .and_then(|()| self.release_watchpoints())
                        .and_then(|()| self.release_hardware_breakpoints())
                    {
                        Ok(()) => {
                            let _ = self.backend.detach(crate::backend::DetachMode::Resume);
                        }
                        Err(err) => {
                            tracing::warn!("keeping attached target stopped after trap restoration failed: {err}");
                            self.backend.hold_attached_on_drop();
                        }
                    },
                    SessionState::Running => {
                        tracing::warn!("keeping attached target stopped after waiting for a stop timed out");
                        self.backend.hold_attached_on_drop();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// How long [`Session::resume`] waits for each internal single-step over a breakpoint
/// before it returns and leaves the rest of the sequence to [`Session::wait`].
///
/// One instruction normally completes at once; the limit only matters when the stepped
/// thread is blocked (for example in a system call) while the other threads are suspended.
/// Such a step completes only if the call can finish without the suspended threads: a
/// breakpoint on a system call that waits for another thread (a join, a lock, a pipe read)
/// leaves the step pending, and `wait(None)` then blocks until [`Session::interrupt`].
pub const STEP_OVER_TIMEOUT: Duration = Duration::from_secs(1);

/// How long dropping a session that is running an attached process waits for the
/// interrupt to stop it.
pub const DROP_STOP_TIMEOUT: Duration = Duration::from_secs(1);

impl Session
{
    /// Bring a running attached process to a stop so it can be released (used by drop).
    ///
    /// Updates the state when a stop or exit is observed. Drain queued stops before
    /// attempting detach. If the wait expires, the state remains Running.
    fn stop_for_release(&mut self)
    {
        // An event drained by `resume` means the backend never resumed: it is stopped.
        let event = if let Some(event) = self.deferred.take() {
            event
        } else if self.passing.rerun {
            // Stopped at a passed signal whose resume was refused: a stop is queued.
            self.state = SessionState::Stopped;
            self.passing.clear_run();
            self.drain_for_release();
            return;
        } else {
            let _ = self.backend.interrupt();
            let deadline = Instant::now() + DROP_STOP_TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match self.backend.wait(Some(remaining)) {
                    Ok(Some(event)) => break event,
                    Ok(None) => return,
                    Err(_) if remaining.is_zero() => return,
                    Err(_) => {}
                }
            }
        };
        // The stop (or end) observed here is a new one.
        self.stop_generation = self.stop_generation.wrapping_add(1);
        self.note_replaced_program(&event);
        if event.is_terminal() {
            self.state = SessionState::Exited;
            return;
        }
        self.state = SessionState::Stopped;
        self.drain_for_release();
    }

    /// Discard the stops still queued before a release, noting the process's end.
    fn drain_for_release(&mut self)
    {
        while let Ok(Some(event)) = self.backend.wait(Some(Duration::ZERO)) {
            self.note_replaced_program(&event);
            if event.is_terminal() {
                self.state = SessionState::Exited;
                return;
            }
        }
    }

    /// A session with no process, driving `backend`, whose images are in `format`.
    ///
    /// The backend should have no process either; the session starts in
    /// [`SessionState::NotStarted`]. `format` is the object-file format of the images
    /// the backend reports (see [`objfile`](crate::objfile)); a platform crate pairs its
    /// backend with its format (`ferros_macos::new_session` on macOS), and with its
    /// [`runtime`](Self::with_runtime).
    #[must_use]
    pub fn new(backend: Box<dyn Backend>, format: Arc<dyn ObjectFormat>) -> Self
    {
        let symbols = SymbolCache::new(format.clone());
        Self {
            backend,
            format,
            runtime: NoRuntime::shared(),
            state: SessionState::NotStarted,
            ownership: None,
            pid: None,
            threads: Vec::new(),
            selected: None,
            selected_frame: 0,
            last_stop: None,
            last_signal_taken: false,
            deferred: None,
            replaced: None,
            step_plan: None,
            line_plan: None,
            inline_step: None,
            handler_return: None,
            handler_exits: None,
            exit_images: Vec::new(),
            panic_hooks: panics::PanicHooks::default(),
            error_returns: error_returns::ErrorReturns::default(),
            image_load_hook: None,
            interrupt_requested: false,
            scheduler_locking: false,
            step_filter: StepFilter::Std,
            deferred_error: None,
            late_steps: late_steps::LateSteps::default(),
            arrivals: arrivals::Arrivals::default(),
            removed_traps: stale_traps::RemovedTraps::default(),
            carried_signals: Vec::new(),
            passing: passed_signals::Passing::default(),
            refusal_cleanup: None,
            wait_deadline: None,
            breakpoints: BreakpointStore::new(),
            logical: Vec::new(),
            next_logical: 0,
            detach_intent: None,
            symbols,
            loaded_images: Vec::new(),
            symbol_request: 0,
            entry_names: stack::EntryNames::default(),
            stop_generation: 0,
            stack_cache: HashMap::new(),
            async_cache: async_tasks::AsyncCache::default(),
            value_handles: value_tree::Handles::default(),
            judged: None,
            logpoint_messages: Vec::new(),
            dropped_logs: 0,
            logpoint_collectors: BTreeMap::new(),
            logpoint_reports: Vec::new(),
            breakpoint_changes: Vec::new(),
            watches: watchpoints::Watches::default(),
            hardware_armed: Vec::new(),
        }
    }

    /// This session with the platform's `runtime`: the system code through which a
    /// thread leaves frames without returning, and the signal trampoline (see
    /// [`runtime`](crate::runtime)). Without one ([`NoRuntime`]) no non-local exit is
    /// trapped and a backtrace through a signal handler follows the trampoline's frame
    /// record. The session then passes the runtime's
    /// [`passed_signals`](TargetRuntime::passed_signals) on without a stop, replacing any
    /// earlier choice ([`set_signal_pass`](Self::set_signal_pass)). A platform crate pairs
    /// its runtime with its backend (`ferros_macos::new_session` on macOS).
    #[must_use]
    pub fn with_runtime(mut self, runtime: Arc<dyn TargetRuntime>) -> Self
    {
        self.passing.signals = runtime.passed_signals().to_vec();
        self.passing.signals.sort_unstable();
        self.runtime = runtime;
        self.exit_images.clear();
        self.panic_hooks.clear_cache();
        self.invalidate_stack_cache();
        self
    }

    /// Keep every other thread suspended for the whole of a source step (`on`), or only
    /// during its instruction steps (`off`, the default).
    ///
    /// By default [`step_over`](Self::step_over), [`step_into`](Self::step_into) and
    /// [`step_out`](Self::step_out) let every other thread run while the stepping thread
    /// runs over a call or back to its caller, so a call that waits for another thread
    /// returns. With locking on, the other threads stay where they are, and a call that
    /// waits for one of them blocks until [`interrupt`](Self::interrupt). The setting
    /// applies to source steps started after it changes, and survives a new process.
    pub fn set_scheduler_locking(&mut self, on: bool)
    {
        self.scheduler_locking = on;
    }

    /// Whether source steps keep every other thread suspended throughout (see
    /// [`set_scheduler_locking`](Self::set_scheduler_locking)).
    #[must_use]
    pub fn scheduler_locking(&self) -> bool
    {
        self.scheduler_locking
    }

    /// Choose which callees [`step_into`](Self::step_into) runs over instead of entering:
    /// none ([`StepFilter::Off`]), the Rust standard library ([`StepFilter::Std`], the
    /// default), or the standard library and dependencies ([`StepFilter::Deps`]).
    ///
    /// A callee is judged as a frame's [`FrameOrigin`](crate::FrameOrigin) is: standard
    /// library by a `std`, `core` or `alloc` name (a standard type's method included, such
    /// as the `Argument::new_display` that `format!` calls) or a standard-library source
    /// file; a dependency by a source file Cargo unpacked from a registry or git source. A
    /// filtered callee is run to its return as a call without line information is; a user
    /// breakpoint it reaches still stops the step, but a user closure it calls is not
    /// entered. Instruction steps are never filtered. The setting applies to steps started
    /// after it changes, and survives a new process.
    pub fn set_step_filter(&mut self, filter: StepFilter)
    {
        self.step_filter = filter;
    }

    /// Which callees [`step_into`](Self::step_into) runs over (see
    /// [`set_step_filter`](Self::set_step_filter)).
    #[must_use]
    pub fn step_filter(&self) -> StepFilter
    {
        self.step_filter
    }

    /// The current stop's number: raised by every stop the backend reports, internal
    /// ones a front end never sees included, by every new process, and when the process
    /// ends or is let go (kill, detach, a terminal event, the stop taken to release it).
    /// Two equal values mean no stop came between them, so anything named in one stop (a
    /// frame index, a value handle) still names the same thing. It wraps at 2^64, which
    /// no session reaches.
    #[must_use]
    pub fn stop_generation(&self) -> u64
    {
        self.stop_generation
    }

    /// Current state of the session.
    #[must_use]
    pub fn state(&self) -> SessionState
    {
        self.state
    }

    /// Whether the current process was launched or attached to, or `None` when there is
    /// no process. See [Ownership](self#ownership).
    #[must_use]
    pub fn ownership(&self) -> Option<ProcessOwnership>
    {
        self.ownership
    }

    /// Pid of the debugged process, or `None` when there is no process.
    #[must_use]
    pub fn pid(&self) -> Option<ProcessId>
    {
        self.pid
    }

    /// Architecture of the target, or of the host before a target exists, as reported
    /// by [`Backend::architecture`].
    #[must_use]
    pub fn architecture(&self) -> Architecture
    {
        self.backend.architecture()
    }

    /// The event of the last stop.
    ///
    /// `None` after `launch` and `attach` (the initial stop has no event) and while the
    /// process is running. After a terminal event it holds that event. For a
    /// [`StopEvent::Breakpoint`] the pc is the trap address (already mapped with
    /// [`Arch::pc_after_trap`](crate::arch::Arch::pc_after_trap)).
    #[must_use]
    pub fn last_stop(&self) -> Option<&StopEvent>
    {
        self.last_stop.as_ref()
    }

    /// The backend this session drives.
    #[must_use]
    pub fn backend(&self) -> &dyn Backend
    {
        self.backend.as_ref()
    }

    /// The backend this session drives, mutably.
    ///
    /// This is an escape hatch for tests, built only with the `test-util` feature. Calls
    /// made through it bypass the session: the session state is not updated, and writing
    /// or removing trap bytes through it bypasses the breakpoint table, which then no
    /// longer matches the target's memory.
    #[cfg(any(test, feature = "test-util"))]
    pub fn backend_mut(&mut self) -> &mut dyn Backend
    {
        self.invalidate_stack_cache();
        self.backend.as_mut()
    }

    /// Drop every cached stack trace, async task list and async task backtrace for the
    /// current stop.
    pub(super) fn invalidate_stack_cache(&mut self)
    {
        self.stack_cache.clear();
        self.async_cache.clear();
    }

    /// Write raw bytes through the backend and invalidate any cached stack traces and value
    /// handles.
    pub(super) fn write_backend_memory(&mut self, address: Address, data: &[u8]) -> Result<()>
    {
        self.invalidate_stack_cache();
        self.value_handles.clear();
        Ok(self.backend.write_memory(address, data)?)
    }

    /// Typed error for calls that need a stopped process, decided before any backend call.
    fn require_stopped(&self) -> Result<()>
    {
        match self.state {
            SessionState::Stopped => Ok(()),
            SessionState::Running => Err(DebuggerError::NotStopped),
            SessionState::NotStarted | SessionState::Exited => Err(DebuggerError::NotAttached),
        }
    }

    /// Typed error for calls that need any process, decided before any backend call.
    fn require_process(&self) -> Result<()>
    {
        match self.state {
            SessionState::Stopped | SessionState::Running => Ok(()),
            SessionState::NotStarted | SessionState::Exited => Err(DebuggerError::NotAttached),
        }
    }

    /// Refresh the thread list from the backend and fix the selection.
    ///
    /// `preferred` (the thread a stop event names) is selected if it exists. Otherwise
    /// the current selection is kept if it still exists, else the first thread is
    /// selected. If the backend cannot list threads, the old list cannot be trusted (a
    /// thread in it may have exited): only `preferred` is kept, so a dead thread is never
    /// left selected. The next successful [`threads`](Self::threads) call repairs the list.
    fn sync_threads(&mut self, preferred: Option<ThreadId>)
    {
        match self.backend.threads() {
            Ok(threads) => self.update_threads(threads),
            Err(error) => {
                tracing::debug!("could not list threads after a stop: {error}");
                self.threads = preferred.into_iter().collect();
            }
        }
        self.fix_selection(preferred);
    }

    /// Only a successful thread listing can establish that a held signal's thread exited.
    pub(super) fn update_threads(&mut self, threads: Vec<ThreadId>)
    {
        self.carried_signals.retain(|(thread, _)| threads.contains(thread));
        self.passing.waiting.retain(|(thread, _)| threads.contains(thread));
        self.late_steps.retain_threads(&threads);
        self.arrivals.retain_threads(&threads);
        self.error_returns.retain_threads(&threads);
        self.stack_cache.retain(|thread, _| threads.contains(thread));
        if let Some(StopEvent::Signal { thread, .. }) = self.last_stop
            && !threads.contains(&thread)
        {
            self.last_signal_taken = true;
        }
        self.threads = threads;
    }

    fn fix_selection(&mut self, preferred: Option<ThreadId>)
    {
        let previous = self.selected;
        let exists = |thread: &ThreadId| self.threads.contains(thread);
        self.selected = preferred
            .filter(exists)
            .or_else(|| self.selected.filter(exists))
            .or_else(|| self.threads.first().copied());
        if self.selected != previous {
            self.reset_selected_frame();
        }
    }

    /// Forget everything about the current process (after detach or a terminal event).
    fn clear_process(&mut self)
    {
        // Nothing named in the process's last stop names anything now.
        self.stop_generation = self.stop_generation.wrapping_add(1);
        self.pid = None;
        self.ownership = None;
        self.forget_program();
    }

    /// Forget everything tied to the program the process ran, without touching the target:
    /// the process ended, was let go, or replaced its program.
    fn forget_program(&mut self)
    {
        self.threads.clear();
        self.selected = None;
        self.reset_selected_frame();
        self.deferred = None;
        self.replaced = None;
        self.step_plan = None;
        self.line_plan = None;
        self.handler_return = None;
        self.handler_exits = None;
        self.exit_images.clear();
        self.panic_hooks.clear_process();
        self.error_returns.clear_process();
        self.image_load_hook = None;
        self.breakpoint_changes.clear();
        self.logpoint_collectors.clear();
        self.interrupt_requested = false;
        self.deferred_error = None;
        self.late_steps.clear();
        self.arrivals.clear();
        self.carried_signals.clear();
        self.passing.clear_process();
        self.removed_traps.clear();
        self.last_signal_taken = false;
        self.refusal_cleanup = None;
        self.detach_intent = None;
        self.breakpoints.drain();
        self.watches.clear_process();
        self.hardware_armed.clear();
        self.forget_logical_sites();
        self.invalidate_stack_cache();
        // Handles hold images and value bytes; none outlive the process.
        self.value_handles.clear();
    }

    fn selected_or_error(&self) -> Result<ThreadId>
    {
        self.selected.ok_or(DebuggerError::NoThreadSelected)
    }

    /// List the process's threads and refresh the session's thread list.
    ///
    /// If the selected thread no longer exists, the first thread is selected.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, or the backend's error.
    pub fn threads(&mut self) -> Result<Vec<ThreadId>>
    {
        self.require_stopped()?;
        let threads = self.backend.threads()?;
        self.update_threads(threads);
        self.fix_selection(None);
        Ok(self.threads.clone())
    }

    /// The name the target gave `thread` (such as `std::thread::Builder::name`), or
    /// `None` for an unnamed thread or a backend that cannot read names.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, or the backend's error (such as a thread that no longer exists).
    pub fn thread_name(&mut self, thread: ThreadId) -> Result<Option<String>>
    {
        self.require_stopped()?;
        Ok(self.backend.thread_name(thread)?)
    }

    /// The selected thread, used by [`read_registers`](Self::read_registers),
    /// [`write_registers`](Self::write_registers) and [`stack_trace`](Self::stack_trace).
    #[must_use]
    pub fn selected_thread(&self) -> Option<ThreadId>
    {
        self.selected
    }

    /// Select `thread`, which must be one of the threads known since the last stop
    /// (see [`threads`](Self::threads)). The selected frame becomes the innermost one.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::ThreadNotFound`] if `thread` is not one of the
    /// process's threads.
    pub fn select_thread(&mut self, thread: ThreadId) -> Result<()>
    {
        self.require_stopped()?;
        if !self.threads.contains(&thread) {
            return Err(DebuggerError::ThreadNotFound(thread.raw()));
        }
        self.selected = Some(thread);
        self.reset_selected_frame();
        Ok(())
    }

    /// Read the selected thread's registers.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::NoThreadSelected`] if the process has no
    /// thread, or the backend's error.
    pub fn read_registers(&mut self) -> Result<Registers>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        Ok(self.backend.read_registers(thread)?)
    }

    /// Read `thread`'s registers.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, or the backend's error (for an unknown thread,
    /// [`BackendError::NotFound`](crate::backend::BackendError::NotFound)).
    pub fn read_registers_for(&mut self, thread: ThreadId) -> Result<Registers>
    {
        self.require_stopped()?;
        Ok(self.backend.read_registers(thread)?)
    }

    /// Write `registers` to the selected thread.
    ///
    /// # Errors
    ///
    /// As for [`read_registers`](Self::read_registers).
    pub fn write_registers(&mut self, registers: &Registers) -> Result<()>
    {
        self.require_stopped()?;
        let thread = self.selected_or_error()?;
        self.write_registers_for(thread, registers)
    }

    /// Write `registers` to `thread`.
    ///
    /// # Errors
    ///
    /// As for [`read_registers_for`](Self::read_registers_for).
    pub fn write_registers_for(&mut self, thread: ThreadId, registers: &Registers) -> Result<()>
    {
        self.require_stopped()?;
        self.invalidate_stack_cache();
        self.value_handles.clear();
        self.passing.known_pc = None;
        let pc = registers.pc;
        // Moved to a breakpoint by the caller, the thread did not run into it.
        let moved = self.armed_site_at(pc) && self.backend.read_registers(thread)?.pc != pc;
        self.backend.write_registers(thread, registers)?;
        if moved {
            self.arrivals.pass(thread, pc);
        }
        Ok(())
    }

    /// Read `len` bytes at `address`.
    ///
    /// Enabled software traps are hidden by their saved original bytes, including
    /// partial overlaps at either end of the requested range.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, or the backend's error.
    pub fn read_memory(&mut self, address: Address, len: usize) -> Result<Vec<u8>>
    {
        self.require_stopped()?;
        let mut data = self.backend.read_memory(address, len)?;
        self.overlay_originals(address, &mut data);
        Ok(data)
    }

    /// Write `data` at `address`.
    ///
    /// Software breakpoints keep their traps armed and save the overlapping bytes
    /// of `data` as their new original bytes. Disabled breakpoints also update their
    /// saved bytes. If the backend write fails, the table is unchanged.
    ///
    /// # Errors
    ///
    /// As for [`read_memory`](Self::read_memory).
    pub fn write_memory(&mut self, address: Address, data: &[u8]) -> Result<()>
    {
        self.require_stopped()?;
        self.write_through_breakpoints(address, data)
    }

    /// List the target's mapped memory regions.
    ///
    /// # Errors
    ///
    /// As for [`read_memory`](Self::read_memory).
    pub fn memory_regions(&mut self) -> Result<Vec<MemoryRegion>>
    {
        self.require_stopped()?;
        Ok(self.backend.memory_regions()?)
    }
}
