//! Breakpoint stops of traps the session has already removed.
//!
//! An interrupt can stop a thread just as it reaches a trap, before the trap's exception is
//! raised. The operation that owned the trap ends and removes it, and the exception comes
//! later: it may be queued by the time the next command drains the backend, or be raised
//! only once that command has let the thread run again (issue #1498). Either way the thread
//! has not executed the instruction at the trap's address, and the stop belongs to no
//! request of the caller.
//!
//! `Session::backend_wait` takes such a stop itself and starts the run it cut short again,
//! with the same request, as it does for a signal passed on without a stop (see
//! `passed_signals`). The operation in progress never sees it, so its own traps stay as they
//! are. Only an address whose trap or hardware breakpoint this session removed qualifies, its
//! own or the user's: a breakpoint exception anywhere else is the program's own. Both are
//! noted where they leave the target (`restore_original`, `program_hardware`), so every way
//! to remove one is covered.

use std::collections::HashSet;

use super::Session;
use crate::backend::StopEvent;
use crate::breakpoints::BreakpointKind;
use crate::error::Result;
use crate::types::{Address, ThreadId};

/// Where a stop of a removed trap can still come from.
#[derive(Debug, Default)]
pub(super) struct RemovedTraps
{
    /// Every address in the current program whose trap or hardware breakpoint was taken out,
    /// if only for a step over it: one that is back is found there again (`trap_is_gone`). A
    /// suspended thread can hold its exception for any number of commands.
    addresses: HashSet<Address>,
    /// The stops taken since the last one returned to the engine. A trap raises one stop per
    /// thread, so the same stop again is raised by the instruction itself, and is real.
    taken: Vec<(ThreadId, Address)>,
}

impl RemovedTraps
{
    pub(super) fn note(&mut self, address: Address)
    {
        self.addresses.insert(address);
    }

    /// Whether a stop of a removed trap may still come.
    pub(super) fn any(&self) -> bool
    {
        !self.addresses.is_empty()
    }

    /// A stop was returned to the engine.
    pub(super) fn stop_returned(&mut self)
    {
        self.taken.clear();
    }

    /// Forget the process.
    pub(super) fn clear(&mut self)
    {
        self.addresses.clear();
        self.taken.clear();
    }
}

impl Session
{
    /// Whether `event`, just taken from the backend, is the stop of a removed trap, or a second
    /// one for an arrival that is dealt with (see `arrivals`), to be dropped. A target whose memory cannot be read says nothing about the trap: the stop
    /// is then returned.
    pub(super) fn take_removed_trap_stop(&mut self, event: &StopEvent) -> bool
    {
        let Some(stop) = self.removed_trap_stop(event).or_else(|| self.repeated_hit(event)) else {
            return false;
        };
        if self.removed_traps.taken.contains(&stop) {
            return false;
        }
        self.removed_traps.taken.push(stop);
        tracing::debug!(thread = stop.0.raw(), address = %stop.1, "dropping the late or repeated stop of a trap");
        true
    }

    /// The thread and address of `event` when it is a breakpoint stop at an address whose
    /// trap was removed and holds none now.
    pub(super) fn removed_trap_stop(&mut self, event: &StopEvent) -> Option<(ThreadId, Address)>
    {
        let StopEvent::Breakpoint { thread, pc } = *event else {
            return None;
        };
        if !self.removed_traps.any() {
            return None;
        }
        let address = self.arch().ok()?.pc_after_trap(pc);
        let gone = self.removed_traps.addresses.contains(&address)
            && self.trap_is_gone(address).unwrap_or_else(|error| {
                tracing::debug!(%address, "could not look for a removed trap: {error}");
                false
            });
        gone.then_some((thread, address))
    }

    /// Whether `event` is a queued breakpoint stop left over from a private trap whose
    /// restore failed: `backend_wait` returned it because the trap was still in memory.
    /// Retry that restore, then check for a trap again.
    pub(super) fn stale_trap(&mut self, event: &StopEvent) -> Result<bool>
    {
        let StopEvent::Breakpoint { pc, .. } = *event else {
            return Ok(false);
        };
        let address = self.arch()?.pc_after_trap(pc);
        // A hardware breakpoint stop has no trap in memory; it is real while one is set.
        if self.hardware_site_at(address) {
            return Ok(false);
        }
        if let Some(id) = self.breakpoints.id_for_kind(address, BreakpointKind::Software) {
            if self.breakpoint_at(address).is_some()
                || self.is_panic_trap(address)
                || self.is_error_trap(address)
                || self.is_image_load_trap(address)
            {
                return Ok(false);
            }
            if self.line_cleanup_pending_at(id) {
                self.retry_line_cleanup()?;
            } else if self.handler_exits.as_ref().is_some_and(|exits| exits.cleanup_pending_at(id)) {
                self.retry_handler_cleanup()?;
            } else {
                return Ok(false);
            }
        }
        self.trap_is_gone(address)
    }

    /// Whether nothing at `address` can raise a breakpoint stop: no hardware breakpoint, no
    /// enabled trap of this session (one lifted for a step-over included) and no trap
    /// instruction of the program's own (an arm64 `brk #1` Rust emits for a trap).
    fn trap_is_gone(&mut self, address: Address) -> Result<bool>
    {
        if self.armed_site_at(address) {
            return Ok(false);
        }
        let arch = self.arch()?;
        let memory = self.backend.read_memory(address, arch.trap_instruction().len())?;
        Ok(!arch.is_trap_instruction(&memory))
    }
}
