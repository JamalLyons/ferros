//! Cross-stop frame snapshot cache, delta diffing, and pinned expressions (ADR 0004).
//!
//! `ferros-core` stays stateless across stops; this module owns the bounded LRU cache of
//! rendered frame snapshots (keyed by [`FrameKey`]) and the session's pinned path
//! expressions (`pin <path>`).
//!
//! - [`pins`]: `PinId`, `Pin`, `PinnedValue`, and the pin table.
//! - [`diff`]: snapshot capture, depth-1 field diffing, and shadowing disambiguation.

mod diff;
mod pins;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use ferros_core::error::{DebuggerError, Result};
use ferros_core::session::{FrameKey, Session};
use ferros_core::types::ThreadId;
use ferros_core::values::{FormatOptions, Path, ValueChildren};

use self::diff::{FrameSnapshot, VariableCapture, capture_variable, diff_frame};
use self::pins::PinTable;
pub use self::pins::{Pin, PinId, PinnedValue};
use crate::inspect::RenderedValue;

/// Default number of [`FrameKey`] snapshots kept in the bounded LRU cache (ADR 0004).
pub const DEFAULT_DELTA_CACHE_CAPACITY: usize = 16;

/// Maximum number of `ChildKind::Fields` fields a composite may have for depth-1 field
/// diffing before falling back to reporting the changed parent with its handle (ADR 0004).
pub const MAX_DIFF_FIELDS: usize = 16;

/// Why a delta observation returned full locals instead of a delta (ADR 0004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DeltaFallback
{
    /// First stop observed for this frame (including new callee, inline frame, or LRU eviction).
    FirstStop,
    /// The stopping thread differed from the previously observed stop's thread.
    ThreadSwitched,
    /// The process was restarted, re-launched, or re-attached.
    Restarted,
    /// The requested base stop did not match the cached snapshot, or target memory/registers
    /// were written since that snapshot.
    BaseMismatch,
    /// The current frame has no stable `FrameKey` (`cfa()` is `None` or unnamed without DWARF).
    MissingCfa,
    /// The caller explicitly asked for full output (`--full` / `full: true`).
    ExplicitFull,
}

/// One variable or depth-1 field whose rendered value changed since `base`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeltaChange
{
    /// Variable name (disambiguated when shadowed) or `var.field` for a depth-1 field diff.
    pub path: String,
    /// Rendered summary at the `base` stop.
    pub old: String,
    /// Rendered summary at the current stop.
    pub new: String,
    /// Fresh per-stop child handle for the new value, when expandable.
    pub children: Option<ValueChildren>,
}

/// Diff of the selected frame's locals against a cached base stop (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopDelta
{
    /// The stop generation this delta was computed against.
    pub base: u64,
    /// `true` when the current stop's source file matches the base stop's source file.
    pub same_file: bool,
    /// Variables or depth-1 fields whose rendered text changed since `base`.
    pub changed: Vec<DeltaChange>,
    /// Newly in-scope variables, rendered with fresh handles.
    pub new: Vec<RenderedValue>,
    /// Names of variables that left scope since `base`.
    pub gone: Vec<String>,
    /// Ordered names of in-scope variables whose values did not change since `base`.
    pub same: Vec<String>,
}

/// Either a delta against a cached baseline or full locals with the fallback reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeltaOutcome
{
    /// Computed against a cached snapshot for this frame.
    Delta(StopDelta),
    /// Full locals returned with the ADR 0004 fallback reason.
    Full
    {
        /// Why full output was returned instead of a delta.
        reason: DeltaFallback,
        /// The selected frame's arguments and locals, rendered.
        locals: Vec<RenderedValue>,
    },
}

/// What [`Request::ObserveDelta`](crate::Request::ObserveDelta) answers for the current stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeltaObservation
{
    /// The session's stop generation when this observation was read.
    pub stop_generation: u64,
    /// The delta or full-locals fallback.
    pub outcome: DeltaOutcome,
    /// All active pinned expressions evaluated at this stop (always reported, even if unchanged).
    pub pins: Vec<PinnedValue>,
}

/// Per-controller delta snapshot cache and pin table. Owned by the worker thread.
pub(super) struct Observer
{
    capacity: usize,
    /// Bounded LRU cache: back is most recently used, front is least recently used.
    snapshots: VecDeque<FrameSnapshot>,
    last_thread: Option<ThreadId>,
    ever_started: bool,
    restarted: bool,
    pins: PinTable,
}

impl Observer
{
    /// Create an observer with the default LRU capacity ([`DEFAULT_DELTA_CACHE_CAPACITY`]).
    pub(super) fn new() -> Self
    {
        Self::with_capacity(DEFAULT_DELTA_CACHE_CAPACITY)
    }

    /// Create an observer keeping at most `capacity` frame snapshots.
    pub(super) fn with_capacity(capacity: usize) -> Self
    {
        Self {
            capacity: capacity.max(1),
            snapshots: VecDeque::new(),
            last_thread: None,
            ever_started: false,
            restarted: false,
            pins: PinTable::new(),
        }
    }

    /// Called when a new process starts (`Start` or `Relaunch`). Clears cached snapshots
    /// and marks the session as restarted if a previous process had already started.
    pub(super) fn on_start(&mut self)
    {
        self.snapshots.clear();
        self.last_thread = None;
        if self.ever_started {
            self.restarted = true;
        } else {
            self.ever_started = true;
        }
    }

    /// Called when a process ends (`Kill`, `Detach`, or a terminal stop). Frees cached
    /// snapshots immediately (ADR 0004).
    pub(super) fn on_process_end(&mut self)
    {
        self.snapshots.clear();
        self.last_thread = None;
    }

    /// Called when target memory or registers are written while stopped. Any cached
    /// snapshot is no longer a valid base and triggers `BaseMismatch`.
    pub(super) fn mark_mutated(&mut self)
    {
        for snapshot in &mut self.snapshots {
            snapshot.mutated = true;
        }
    }

    /// Pin `path` so every stop reports it. Idempotent by canonical path string.
    pub(super) fn add_pin(&mut self, path: Path) -> Pin
    {
        self.pins.add(path)
    }

    /// Remove a pin by id.
    pub(super) fn remove_pin_by_id(&mut self, id: PinId) -> Result<Pin>
    {
        self.pins.remove_by_id(id)
    }

    /// Remove a pin by canonical path string.
    pub(super) fn remove_pin_by_path(&mut self, path: &str) -> Result<Pin>
    {
        self.pins.remove_by_path(path)
    }

    /// Every active pin, in id order.
    pub(super) fn pins(&self) -> Vec<Pin>
    {
        self.pins.list()
    }

    /// Evaluate every active pin against the selected frame.
    pub(super) fn evaluate_pins(&self, session: &mut Session, format: FormatOptions) -> Vec<PinnedValue>
    {
        self.pins.evaluate(session, format)
    }

    /// Observe the selected frame at the current stop, returning a delta against the
    /// cached baseline or full locals with the ADR 0004 fallback reason, plus all active
    /// pinned expressions.
    pub(super) fn observe_delta(
        &mut self,
        session: &mut Session,
        format: FormatOptions,
        base: Option<u64>,
        force_full: bool,
        source_file: Option<String>,
    ) -> Result<DeltaObservation>
    {
        let stop_generation = session.stop_generation();
        let thread = session.selected_thread().ok_or(DebuggerError::NoThreadSelected)?;
        let frame_index = session.selected_frame();
        let frame_key = session.frame_key_for(thread, frame_index)?;
        let variables = session.frame_variables_for(thread, frame_index)?;
        let captures: Vec<VariableCapture> = variables
            .into_iter()
            .map(|variable| capture_variable(session, variable, format))
            .collect();
        let pins = self.pins.evaluate(session, format);

        let outcome = self.compute_outcome(thread, frame_key, stop_generation, source_file, &captures, base, force_full);

        Ok(DeltaObservation {
            stop_generation,
            outcome,
            pins,
        })
    }

    #[expect(clippy::too_many_arguments, reason = "pure state-transition helper for unit testing")]
    fn compute_outcome(
        &mut self,
        thread: ThreadId,
        frame_key: Option<FrameKey>,
        stop_generation: u64,
        source_file: Option<String>,
        captures: &[VariableCapture],
        base: Option<u64>,
        force_full: bool,
    ) -> DeltaOutcome
    {
        let full_locals = |captures: &[VariableCapture]| -> Vec<RenderedValue> {
            captures.iter().map(|capture| capture.rendered.clone()).collect()
        };
        let make_snapshot = |key: FrameKey, captures: &[VariableCapture], source_file: Option<String>| FrameSnapshot {
            key,
            stop_generation,
            source_file,
            variables: captures.iter().map(VariableCapture::to_snapshot).collect(),
            mutated: false,
        };

        if force_full {
            self.restarted = false;
            self.last_thread = Some(thread);
            let locals = full_locals(captures);
            if let Some(key) = frame_key {
                self.insert_snapshot(make_snapshot(key, captures, source_file));
            }
            return DeltaOutcome::Full {
                reason: DeltaFallback::ExplicitFull,
                locals,
            };
        }

        let Some(key) = frame_key else {
            self.restarted = false;
            self.last_thread = Some(thread);
            return DeltaOutcome::Full {
                reason: DeltaFallback::MissingCfa,
                locals: full_locals(captures),
            };
        };

        if self.restarted {
            self.restarted = false;
            self.last_thread = Some(thread);
            let locals = full_locals(captures);
            self.insert_snapshot(make_snapshot(key, captures, source_file));
            return DeltaOutcome::Full {
                reason: DeltaFallback::Restarted,
                locals,
            };
        }

        if self.last_thread.is_some_and(|prev| prev != thread) {
            self.last_thread = Some(thread);
            let locals = full_locals(captures);
            self.insert_snapshot(make_snapshot(key, captures, source_file));
            return DeltaOutcome::Full {
                reason: DeltaFallback::ThreadSwitched,
                locals,
            };
        }

        self.last_thread = Some(thread);
        let prev = self.take_snapshot(&key);
        let new_snapshot = make_snapshot(key, captures, source_file.clone());

        match prev {
            Some(prev) if !prev.mutated && base.is_none_or(|requested| requested == prev.stop_generation) => {
                let delta = diff_frame(&prev, captures, source_file.as_deref());
                self.insert_snapshot(new_snapshot);
                DeltaOutcome::Delta(delta)
            }
            Some(_) => {
                let locals = full_locals(captures);
                self.insert_snapshot(new_snapshot);
                DeltaOutcome::Full {
                    reason: DeltaFallback::BaseMismatch,
                    locals,
                }
            }
            None => {
                let reason = if base.is_some() {
                    DeltaFallback::BaseMismatch
                } else {
                    DeltaFallback::FirstStop
                };
                let locals = full_locals(captures);
                self.insert_snapshot(new_snapshot);
                DeltaOutcome::Full { reason, locals }
            }
        }
    }

    fn take_snapshot(&mut self, key: &FrameKey) -> Option<FrameSnapshot>
    {
        let pos = self.snapshots.iter().position(|snap| &snap.key == key)?;
        self.snapshots.remove(pos)
    }

    fn insert_snapshot(&mut self, snapshot: FrameSnapshot)
    {
        if let Some(pos) = self.snapshots.iter().position(|snap| snap.key == snapshot.key) {
            self.snapshots.remove(pos);
        }
        self.snapshots.push_back(snapshot);
        while self.snapshots.len() > self.capacity {
            self.snapshots.pop_front();
        }
    }
}
