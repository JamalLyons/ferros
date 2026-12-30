//! Hardware watchpoints: stop when the bytes of a value are read or written.
//!
//! The session owns the watchpoint list and programs all of it into the backend with
//! [`Backend::set_watchpoints`](crate::backend::Backend::set_watchpoints). A backend
//! reports a hit before the access happens ([`StopEvent::Watchpoint`]); the session then
//! clears the hardware watchpoints, single-steps that thread alone over the access,
//! programs them again, and reports the stop with the access done. The value's bytes
//! before and after are kept for [`Session::watchpoint_hit`].
//!
//! A watchpoint watches an address, not a variable: when the variable goes out of scope
//! the watchpoint stays on the memory it occupied. Watchpoints end with their process.

use std::cell::OnceCell;
use std::fmt;
use std::sync::Arc;

use super::{Session, SessionState};
use crate::backend::{HardwareWatchpoint, ResumeRequest, StopEvent, WatchAccess};
use crate::error::{DebuggerError, Result};
use crate::symbols::BinaryImage;
use crate::types::{Address, ThreadId};
use crate::values::format::{FormatOptions, FormattedValue};
use crate::values::path::{Path, Storage};
use crate::values::scope::Variable;
use crate::values::types::TypeId;

/// Identifier of a watchpoint, unique within a [`Session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WatchpointId(u64);

impl WatchpointId
{
    /// The id with number `raw`.
    #[must_use]
    pub const fn new(raw: u64) -> Self
    {
        Self(raw)
    }

    /// The id's number, as front ends show it.
    #[must_use]
    pub const fn raw(self) -> u64
    {
        self.0
    }
}

impl fmt::Display for WatchpointId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}", self.0)
    }
}

/// A hardware watchpoint as the session reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watchpoint
{
    /// Its id.
    pub id: WatchpointId,
    /// The path it was set on, as given (`counter`, `point.x`).
    pub expression: String,
    /// First byte watched.
    pub address: Address,
    /// Number of bytes watched: the size of the value's type.
    pub len: u8,
    /// Which accesses stop.
    pub access: WatchAccess,
    /// The value's type name, when known.
    pub type_name: Option<String>,
    /// How many accesses it has reported.
    pub hit_count: u64,
}

/// What the watchpoint stop in [`Session::last_stop`] saw: the watchpoint (its hit
/// already counted) and the value before and after the access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchpointHit
{
    /// The watchpoint that stopped.
    pub watchpoint: Watchpoint,
    /// The value when the watchpoint was set or last stopped.
    pub old: FormattedValue,
    /// The value after the access.
    pub new: FormattedValue,
}

/// One watchpoint and what is needed to render its value.
struct Entry
{
    info: Watchpoint,
    image: Arc<BinaryImage>,
    ty: TypeId,
    /// The bytes when set or last stopped.
    bytes: Vec<u8>,
}

/// A thread stepping over an access with the watchpoints cleared.
#[derive(Clone, Copy)]
struct Step
{
    thread: ThreadId,
    id: WatchpointId,
}

/// A reported hit, in raw bytes; rendered on request.
struct Hit
{
    generation: u64,
    thread: ThreadId,
    info: Watchpoint,
    image: Arc<BinaryImage>,
    ty: TypeId,
    old: Vec<u8>,
    new: Vec<u8>,
}

/// The session's watchpoints.
#[derive(Default)]
pub(super) struct Watches
{
    entries: Vec<Entry>,
    next: u64,
    step: Option<Step>,
    hit: Option<Hit>,
}

impl Watches
{
    /// Whether a thread is being stepped over a watched access.
    pub(super) fn is_stepping(&self) -> bool
    {
        self.step.is_some()
    }

    fn hardware(&self) -> Vec<HardwareWatchpoint>
    {
        self.entries
            .iter()
            .map(|entry| HardwareWatchpoint {
                address: entry.info.address,
                len: entry.info.len,
                access: entry.info.access,
            })
            .collect()
    }

    /// The watchpoint whose bytes contain `address`, else the one nearest to it: the
    /// hardware may report any address in the watched aligned block.
    fn matching(&self, address: Address) -> Option<WatchpointId>
    {
        let address = address.value();
        self.entries
            .iter()
            .min_by_key(|entry| {
                let start = entry.info.address.value();
                let end = start.saturating_add(u64::from(entry.info.len));
                if (start..end).contains(&address) {
                    0
                } else {
                    address
                        .abs_diff(start)
                        .min(address.abs_diff(end.saturating_sub(1)))
                        .saturating_add(1)
                }
            })
            .map(|entry| entry.info.id)
    }

    /// Forget every watchpoint: its process is gone.
    pub(super) fn clear_process(&mut self)
    {
        self.entries.clear();
        self.step = None;
        self.hit = None;
    }

    pub(super) fn is_empty(&self) -> bool
    {
        self.entries.is_empty()
    }
}

impl Session
{
    /// Watch the value `path` selects from `root` (a variable of the stopped program, as
    /// for [`format_path`](Self::format_path)) for `access`, with a hardware watchpoint.
    ///
    /// The value must live in memory, and its whole type is watched. The next access
    /// stops the program with [`StopEvent::Watchpoint`] after the access is done, and
    /// [`watchpoint_hit`](Self::watchpoint_hit) renders the value before and after it.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::InvalidArgument`] for a path that cannot be
    /// evaluated or a value in a register or of unknown size,
    /// [`DebuggerError::ResourceExhausted`] when every hardware watchpoint slot is in use,
    /// or the backend's error, for example [`BackendError::Unsupported`](crate::BackendError::Unsupported)
    /// for a value the hardware cannot watch (too large, or across an alignment boundary).
    /// On error nothing changes.
    pub fn set_watchpoint(&mut self, root: &Variable, path: &Path, access: WatchAccess) -> Result<WatchpointId>
    {
        self.require_stopped()?;
        let (image, place) = self
            .evaluate_path(root, path)
            .map_err(|error| DebuggerError::InvalidArgument(error.to_string()))?;
        let address = match place.storage {
            Storage::Bytes(_, Some(address)) | Storage::Memory(address) => address,
            Storage::Bytes(_, None) => {
                return Err(DebuggerError::InvalidArgument(format!(
                    "`{path}` is not in memory (it is in a register or computed), so it cannot be watched"
                )));
            }
        };
        let types = image
            .types()
            .map_err(|error| DebuggerError::InvalidArgument(format!("`{path}`: type unknown: {error}")))?;
        let ty = types.get(place.ty);
        let type_name = ty.as_ref().and_then(|ty| ty.name.clone());
        let size = ty.and_then(|ty| ty.size).unwrap_or(0);
        let len = u8::try_from(size).ok().filter(|len| *len > 0).ok_or_else(|| {
            DebuggerError::InvalidArgument(format!(
                "`{path}` is {size} bytes; a hardware watchpoint watches a value of 1 to 8 bytes"
            ))
        })?;
        let slots = self.backend.watchpoint_slots()?;
        if self.watches.entries.len() >= slots {
            return Err(DebuggerError::ResourceExhausted(if slots == 0 {
                "this target has no hardware watchpoints".to_string()
            } else {
                format!("all {slots} hardware watchpoint slots are in use; delete a watchpoint before adding another")
            }));
        }
        let bytes = self.read_memory(address, usize::from(len))?;
        let id = WatchpointId(self.watches.next.saturating_add(1));
        let mut hardware = self.watches.hardware();
        hardware.push(HardwareWatchpoint { address, len, access });
        self.backend.set_watchpoints(&hardware)?;
        self.watches.next = id.0;
        self.watches.entries.push(Entry {
            info: Watchpoint {
                id,
                expression: path.to_string(),
                address,
                len,
                access,
                type_name,
                hit_count: 0,
            },
            image,
            ty: place.ty,
            bytes,
        });
        tracing::debug!(id = id.0, %address, len, %access, "watchpoint set");
        Ok(id)
    }

    /// Delete watchpoint `id`. With no process (it exited) there is nothing to delete.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while running, [`DebuggerError::InvalidArgument`] for
    /// an unknown id, or the backend's error (the watchpoint then stays).
    pub fn delete_watchpoint(&mut self, id: WatchpointId) -> Result<()>
    {
        if self.state == SessionState::Running {
            return Err(DebuggerError::NotStopped);
        }
        let Some(index) = self.watches.entries.iter().position(|entry| entry.info.id == id) else {
            return Err(DebuggerError::InvalidArgument(format!("no watchpoint {id}")));
        };
        if self.state == SessionState::Stopped {
            let mut hardware = self.watches.hardware();
            hardware.remove(index);
            self.backend.set_watchpoints(&hardware)?;
        }
        self.watches.entries.remove(index);
        Ok(())
    }

    /// Every watchpoint of the current process, oldest first.
    #[must_use]
    pub fn watchpoints(&self) -> Vec<Watchpoint>
    {
        self.watches.entries.iter().map(|entry| entry.info.clone()).collect()
    }

    /// The watchpoint the last stop belongs to and the value before and after its
    /// access, rendered with `options`: `Some` only while [`last_stop`](Self::last_stop)
    /// is a [`StopEvent::Watchpoint`] the session reported.
    pub fn watchpoint_hit(&mut self, options: FormatOptions) -> Option<WatchpointHit>
    {
        if !matches!(self.last_stop, Some(StopEvent::Watchpoint { .. })) {
            return None;
        }
        let hit = self
            .watches
            .hit
            .as_ref()
            .filter(|hit| hit.generation == self.stop_generation)?;
        let (info, image, ty) = (hit.info.clone(), Arc::clone(&hit.image), hit.ty);
        let (old, new) = (hit.old.clone(), hit.new.clone());
        let address = Some(info.address);
        let name = info.type_name.clone();
        let images = OnceCell::new();
        let old = self.format_storage(&image, ty, name.clone(), &Storage::Bytes(old, address), options, &images);
        let new = self.format_storage(&image, ty, name, &Storage::Bytes(new, address), options, &images);
        Some(WatchpointHit {
            watchpoint: info,
            old,
            new,
        })
    }

    /// Clear the target's hardware watchpoints before it is released, so it cannot stop
    /// on one with no debugger. The list stays until the process is forgotten.
    pub(super) fn release_watchpoints(&mut self) -> Result<()>
    {
        if self.watches.is_empty() {
            return Ok(());
        }
        Ok(self.backend.set_watchpoints(&[])?)
    }

    /// Step a thread over the access a backend watchpoint stop reports, or finish that
    /// step: `Ok(None)` when the step started, the stop to report otherwise (see the
    /// module documentation). Any other event passes through.
    pub(super) fn finish_watchpoint(&mut self, event: StopEvent) -> Result<Option<StopEvent>>
    {
        if let Some(step) = self.watches.step.take() {
            if event.is_terminal() {
                return Ok(Some(event));
            }
            self.backend.set_watchpoints(&self.watches.hardware())?;
            if event != (StopEvent::SingleStep { thread: step.thread }) {
                // The access did not happen; the thread meets the watchpoint again when it
                // runs. Its step, if still queued, belongs to no request.
                tracing::debug!(?event, "a watchpoint step was cut short");
                self.late_steps.abandon(step.thread);
                return Ok(Some(event));
            }
            return Ok(Some(self.record_watch_hit(step)));
        }
        let StopEvent::Watchpoint { mut thread, mut address } = event else {
            return Ok(Some(event));
        };
        // A stop this module already stepped and kept for a later `wait` (a step-over's
        // deferred stop) comes back through here: no backend stop came since its hit.
        let reported = self.watches.hit.as_ref().is_some_and(|hit| {
            hit.generation == self.stop_generation && hit.thread == thread && hit.info.address == address
        });
        if reported || self.watches.is_empty() {
            return Ok(Some(event));
        }
        // Other threads' events reported with this stop are the caller's: report the first
        // and leave the access to stop again. Another watchpoint hit takes this one's place.
        loop {
            match self.pending_event()? {
                Some(StopEvent::Watchpoint {
                    thread: other,
                    address: at,
                }) => (thread, address) = (other, at),
                Some(other) => return Ok(Some(other)),
                None => break,
            }
        }
        let Some(id) = self.watches.matching(address) else {
            return Ok(Some(event));
        };
        tracing::debug!(thread = thread.raw(), %address, id = id.0, "stepping over a watched access");
        self.backend.set_watchpoints(&[])?;
        let started = self.retry_refused(|session| Ok(session.resume_backend(&ResumeRequest::step(thread))?));
        match started {
            Ok(None) => {
                self.watches.step = Some(Step { thread, id });
                Ok(None)
            }
            Ok(Some(other)) => {
                self.backend.set_watchpoints(&self.watches.hardware())?;
                Ok(Some(other))
            }
            Err(error) => {
                if let Err(cleanup) = self.backend.set_watchpoints(&self.watches.hardware()) {
                    tracing::warn!("could not put the watchpoints back: {cleanup}");
                }
                Err(error)
            }
        }
    }

    /// Count the hit of a completed watchpoint step and keep the bytes before and after.
    fn record_watch_hit(&mut self, step: Step) -> StopEvent
    {
        let Some(entry) = self.watches.entries.iter_mut().find(|entry| entry.info.id == step.id) else {
            return StopEvent::SingleStep { thread: step.thread };
        };
        let address = entry.info.address;
        let new = match self.backend.read_memory(address, usize::from(entry.info.len)) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::debug!("could not read a watched value after its access: {error}");
                entry.bytes.clone()
            }
        };
        let old = std::mem::replace(&mut entry.bytes, new.clone());
        entry.info.hit_count = entry.info.hit_count.saturating_add(1);
        self.watches.hit = Some(Hit {
            generation: self.stop_generation,
            thread: step.thread,
            info: entry.info.clone(),
            image: Arc::clone(&entry.image),
            ty: entry.ty,
            old,
            new,
        });
        StopEvent::Watchpoint {
            thread: step.thread,
            address,
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::backend::LaunchSpec;
    use crate::backend::mock::{MockBackend, MockStop, arm64_registers};
    use crate::objfile::mock::MockObjectFormat;

    /// The late stop of a removed trap (see `stale_traps`) during the step over a watched
    /// access does not cut that step short: the access still completes and is recorded.
    #[test]
    fn a_late_trap_stop_does_not_end_a_watchpoint_step()
    {
        const THREAD: ThreadId = ThreadId::new(1);
        const ACCESS: Address = Address::new(0x1000);
        let mut registers = arm64_registers();
        registers.pc = ACCESS;
        let mock = MockBackend::new()
            .with_thread(THREAD, registers)
            .with_region(ACCESS, "r-x", vec![0; 32]);
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
        let id = session
            .set_breakpoint(crate::BreakpointLocation::Address(ACCESS))
            .expect("breakpoint");
        session.delete_breakpoint(id).expect("delete");

        let step = ResumeRequest::step(THREAD);
        session.watches.step = Some(Step {
            thread: THREAD,
            id: WatchpointId(1),
        });
        mock.script(
            MockStop::new(StopEvent::Breakpoint {
                thread: THREAD,
                pc: ACCESS,
            })
            .expect_resume(step.clone()),
        );
        mock.script(
            MockStop::new(StopEvent::SingleStep { thread: THREAD })
                .set_pc(THREAD, ACCESS + 4)
                .expect_resume(step.clone()),
        );
        session.resume_backend(&step).expect("step over the access");
        // No watchpoint has that id, so the recorded access is reported as the plain step.
        assert_eq!(
            session.wait(None).expect("wait"),
            Some(StopEvent::SingleStep { thread: THREAD })
        );
        assert!(session.watches.step.is_none());
        assert!(!session.late_steps.any(), "the step was abandoned");
        assert_eq!(mock.script_len(), 0);
    }
    /// A step an interrupt ended before it ran owes no completion. The next step of that
    /// thread, here over a watched access, is taken for what it is, not dropped as late.
    #[test]
    fn a_watchpoint_step_after_an_interrupted_step_is_not_taken_for_a_late_one()
    {
        const THREAD: ThreadId = ThreadId::new(1);
        const ACCESS: Address = Address::new(0x1000);
        let mut registers = arm64_registers();
        registers.pc = ACCESS;
        let mock = MockBackend::new()
            .with_thread(THREAD, registers)
            .with_region(ACCESS, "r-x", vec![0; 32]);
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
        session.late_steps.abandon(THREAD);

        let step = ResumeRequest::step(THREAD);
        session.watches.step = Some(Step {
            thread: THREAD,
            id: WatchpointId(1),
        });
        mock.script(
            MockStop::new(StopEvent::SingleStep { thread: THREAD })
                .set_pc(THREAD, ACCESS + 4)
                .expect_resume(step.clone()),
        );
        session.resume_backend(&step).expect("step over the access");
        assert_eq!(
            session.wait(Some(std::time::Duration::ZERO)).expect("wait"),
            Some(StopEvent::SingleStep { thread: THREAD })
        );
        assert!(session.watches.step.is_none());
    }
    /// Finding 4 of the review of PR #1539: a refused step leaves no pc behind for the next
    /// one, here over a watched access after the caller moved the thread.
    #[test]
    fn a_refused_step_leaves_no_pc_for_a_watchpoint_step()
    {
        const THREAD: ThreadId = ThreadId::new(1);
        const ACCESS: Address = Address::new(0x1000);
        let mut registers = arm64_registers();
        registers.pc = ACCESS;
        let mock = MockBackend::new()
            .with_thread(THREAD, registers.clone())
            .with_region(ACCESS, "r-x", vec![0; 32]);
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
        session.late_steps.abandon(THREAD);
        let refused = StopEvent::Interrupted { thread: Some(THREAD) };
        mock.stop_before_next_resume([MockStop::new(refused.clone())]);
        session.step_instruction(THREAD).expect("refused step");
        assert_eq!(session.wait(None).expect("wait"), Some(refused));
        registers.pc = ACCESS + 4;
        session.write_registers_for(THREAD, &registers).expect("move the thread");

        let step = ResumeRequest::step(THREAD);
        session.watches.step = Some(Step {
            thread: THREAD,
            id: WatchpointId(1),
        });
        let stepped = StopEvent::SingleStep { thread: THREAD };
        mock.script(MockStop::new(stepped.clone()).expect_resume(step.clone()));
        mock.script(
            MockStop::new(stepped.clone())
                .set_pc(THREAD, ACCESS + 8)
                .expect_resume(step.clone()),
        );
        session.resume_backend(&step).expect("step over the access");
        assert_eq!(session.wait(None).expect("wait"), Some(stepped));
        assert_eq!(mock.script_len(), 0, "the late completion was taken for the step");
    }
    /// The pc before the step could not be read, so nothing tells a late completion from the
    /// step's own: it is returned.
    #[test]
    fn a_completion_is_returned_when_the_pc_before_the_step_is_unknown()
    {
        const THREAD: ThreadId = ThreadId::new(1);
        let mock = MockBackend::new().with_thread(THREAD, arm64_registers());
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
        session.late_steps.abandon(THREAD);
        let stepped = StopEvent::SingleStep { thread: THREAD };
        mock.script(MockStop::new(stepped.clone()));
        mock.fail_next(
            crate::backend::mock::MockCallKind::ReadRegisters,
            crate::backend::BackendError::NotFound("no registers".into()),
        );
        session.resume_backend(&ResumeRequest::step(THREAD)).expect("step");
        assert_eq!(session.wait(Some(std::time::Duration::ZERO)).expect("wait"), Some(stepped));
    }
    /// A step over a watched access in the middle of a step over the breakpoint at the same
    /// instruction: cut short, it leaves the reported hit reported (#1515).
    #[test]
    fn a_watchpoint_step_cut_short_does_not_bring_a_reported_hit_back()
    {
        const THREAD: ThreadId = ThreadId::new(1);
        const ACCESS: Address = Address::new(0x1000);
        let mut registers = arm64_registers();
        registers.pc = ACCESS - 4;
        let mock = MockBackend::new()
            .with_thread(THREAD, registers)
            .with_region(ACCESS - 4, "r-x", vec![0; 32]);
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
        session
            .set_breakpoint(crate::BreakpointLocation::Address(ACCESS))
            .expect("breakpoint");
        let hit = StopEvent::Breakpoint {
            thread: THREAD,
            pc: ACCESS,
        };
        mock.script(MockStop::new(hit.clone()).set_pc(THREAD, ACCESS));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("hit"), Some(hit));

        let step = ResumeRequest::step(THREAD);
        mock.script(
            MockStop::new(StopEvent::Watchpoint {
                thread: THREAD,
                address: ACCESS,
            })
            .expect_resume(step.clone()),
        );
        mock.hold_scripted_stops(1);
        session.resume().expect("step over the breakpoint");
        // What `finish_watchpoint` does with the access, for a watchpoint no table lists.
        session.backend_wait(None).expect("the watched access");
        session.watches.step = Some(Step {
            thread: THREAD,
            id: WatchpointId(1),
        });
        let interrupted = StopEvent::Interrupted { thread: Some(THREAD) };
        mock.script(MockStop::new(interrupted.clone()).expect_resume(step.clone()));
        session.resume_backend(&step).expect("step over the access");
        assert_eq!(session.wait(None).expect("cut"), Some(interrupted.clone()));

        mock.script(
            MockStop::new(StopEvent::SingleStep { thread: THREAD })
                .set_pc(THREAD, ACCESS + 4)
                .expect_resume(step),
        );
        mock.script(MockStop::new(interrupted.clone()).expect_resume(ResumeRequest::continue_all()));
        session.resume().expect("continue");
        assert_eq!(session.wait(None).expect("run on"), Some(interrupted));
    }

    /// The step over a watched access is not the caller's: when its stop fails to be handled,
    /// its completion is dropped, not reported.
    #[test]
    fn a_completion_behind_a_failed_watchpoint_stop_is_dropped()
    {
        const THREAD: ThreadId = ThreadId::new(1);
        let mock = MockBackend::new().with_thread(THREAD, arm64_registers());
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
        session.watches.step = Some(Step {
            thread: THREAD,
            id: WatchpointId(1),
        });
        mock.script_simultaneous([
            MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }),
            MockStop::new(StopEvent::SingleStep { thread: THREAD }),
        ]);
        session.resume_backend(&ResumeRequest::step(THREAD)).expect("step");
        session.late_steps.command_started();
        let event = session.backend_wait(None).expect("wait").expect("the interrupt");
        assert_eq!(event, StopEvent::Interrupted { thread: Some(THREAD) });
        // As `wait` does after an error.
        session.late_steps.command_ended();
        assert_eq!(session.backend_wait(Some(std::time::Duration::ZERO)).expect("wait"), None);
    }
}
