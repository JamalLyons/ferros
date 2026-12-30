//! Which threads at a breakpoint have hit it, and which have only got there.
//!
//! A thread whose pc is at an armed breakpoint is in one of two states. Either its arrival is
//! dealt with: the trap ran and the hit was reported (or judged and passed over), or there
//! was no arrival, because the breakpoint was armed, or the pc written, with the thread
//! already there. Going on must then step over the breakpoint. Or another stop, an interrupt
//! above all, got there first: the thread has not executed the trap (issue #1515). It must
//! then run into the trap, not over it, so that the backend raises the hit as any other, and
//! its count, conditions, log message and owner are looked at as always. Nothing is made up
//! here.
//!
//! An arrival is dealt with when one of these holds. Otherwise the thread has not hit yet:
//!
//! - It is noted for this thread: a breakpoint stop of the thread there was taken from the
//!   backend, or the session reported a hit itself, or takes the thread over the breakpoint
//!   without one (the caller wrote the pc, or `next` passes a second site on its line). The
//!   note lasts until the thread has left: until the step over the breakpoint completes, or a
//!   resume lets the thread run in any other way. A step over that is cut short keeps it, since
//!   the thread may be where it was. Its completion can still come late, and then counts only
//!   if that step was started and the thread is back at an instruction that branches to
//!   itself (`left_late`).
//! - The thread has not run since the breakpoint was armed. Resumes are counted, and each
//!   breakpoint and thread keeps the count at its arming and its last run, so nothing has to
//!   be read when a breakpoint is set. Such a thread is noted when it is taken over the
//!   breakpoint, so a cut does not turn it into an arrival.
//!
//! No arrival is reported twice. From the hit on, the thread is noted, and a noted thread is
//! only taken over the breakpoint, with the trap out of the way. The note goes only when the
//! thread has executed the instruction there, so that it is back for another time, or with a
//! resume from elsewhere, or with no breakpoint armed there. That also tells a second stop
//! for one arrival, which a backend that answers a stop before publishing it can raise: a
//! thread noted for a hit cannot hit the same breakpoint again, so the stop is dropped
//! (`repeated_hit`).
//!
//! Nor is one judged twice. A hit that does not stop is noted as counted, and
//! `Session::swallow_breakpoint_hit` asks for that first: a source step can come to the same
//! arrival in more than one place, as the end of a call and as the start of a line.

use std::collections::HashMap;

use super::Session;
use crate::arch::Arch;
use crate::backend::{ResumeRequest, StopEvent, ThreadAction};
use crate::error::Result;
use crate::types::{Address, ThreadId};

/// How the arrival of a thread at a breakpoint was dealt with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Note
{
    /// The backend raised the hit, with this pc, not mapped with `Arch::pc_after_trap` yet: to
    /// ask for the architecture is a backend call.
    Raised(Address),
    /// The session reported the hit at this address.
    Hit(Address),
    /// The hit at this address was judged, counted and does not stop.
    Counted(Address),
    /// The thread was at this address before the breakpoint, or is to pass it: no hit.
    Passed(Address),
}

impl Note
{
    fn is_at(self, address: Address, arch: &dyn Arch) -> bool
    {
        match self {
            Self::Raised(pc) => arch.pc_after_trap(pc) == address,
            Self::Hit(at) | Self::Counted(at) | Self::Passed(at) => at == address,
        }
    }
}

/// See the module documentation.
#[derive(Debug, Default)]
pub(super) struct Arrivals
{
    /// How many resumes the backend has started.
    resumes: u64,
    /// The last resume that let a thread run: `ran` for those in it, `others_ran` for the
    /// rest.
    ran: HashMap<ThreadId, u64>,
    others_ran: u64,
    /// How many resumes had started when the breakpoint at an address was armed.
    armed: HashMap<Address, u64>,
    /// Threads whose arrival at a breakpoint is dealt with, and whether a step over that
    /// breakpoint was started since.
    noted: HashMap<ThreadId, (Note, bool)>,
}

impl Arrivals
{
    /// A breakpoint was armed at `address`, where none was.
    pub(super) fn armed(&mut self, address: Address)
    {
        self.armed.insert(address, self.resumes);
    }

    /// `event`, taken from the backend, is dealt with by whoever takes it.
    pub(super) fn raised(&mut self, event: &StopEvent)
    {
        if let StopEvent::Breakpoint { thread, pc } = *event {
            self.noted.insert(thread, (Note::Raised(pc), false));
        }
    }

    /// The hit of `thread` at `address` is reported.
    pub(super) fn hit(&mut self, thread: ThreadId, address: Address)
    {
        self.noted.insert(thread, (Note::Hit(address), false));
    }

    /// The hit of `thread` at `address` is counted and does not stop.
    pub(super) fn count(&mut self, thread: ThreadId, address: Address)
    {
        self.noted.insert(thread, (Note::Counted(address), false));
    }

    /// Whether the hit of `thread` at `address`, where it still is, was counted.
    pub(super) fn is_counted(&self, thread: ThreadId, address: Address) -> bool
    {
        matches!(self.noted.get(&thread), Some((Note::Counted(at), _)) if *at == address)
    }

    /// `thread` is to go over the breakpoint at `address` without a hit. One that was dealt
    /// with there already stays as it is noted.
    pub(super) fn pass(&mut self, thread: ThreadId, address: Address)
    {
        if !matches!(self.noted.get(&thread), Some((Note::Hit(at) | Note::Counted(at), _)) if *at == address) {
            self.noted.insert(thread, (Note::Passed(address), false));
        }
    }

    pub(super) fn is_noted(&self, thread: ThreadId, address: Address, arch: &dyn Arch) -> bool
    {
        self.noted.get(&thread).is_some_and(|(note, _)| note.is_at(address, arch))
    }

    /// `thread` executed the instruction at the breakpoint it was at. Is it there again, it
    /// has arrived again.
    pub(super) fn left(&mut self, thread: ThreadId)
    {
        self.noted.remove(&thread);
    }

    /// Whether a hit of `thread` is noted.
    fn has_hit(&self, thread: ThreadId) -> bool
    {
        matches!(
            self.noted.get(&thread),
            Some((Note::Raised(_) | Note::Hit(_) | Note::Counted(_), _))
        )
    }

    /// Whether any arrival is noted.
    pub(super) fn any(&self) -> bool
    {
        !self.noted.is_empty()
    }

    /// Whether `thread`, at the armed breakpoint at `address`, has yet to hit it.
    pub(super) fn is_ahead(&self, thread: ThreadId, address: Address, arch: &dyn Arch) -> bool
    {
        let ran = self.last_ran(thread);
        !self.is_noted(thread, address, arch) && self.armed.get(&address).is_some_and(|armed| ran > *armed)
    }

    fn last_ran(&self, thread: ThreadId) -> u64
    {
        self.ran.get(&thread).copied().unwrap_or(self.others_ran)
    }

    /// The backend started `request`. `over` is the thread it takes over a breakpoint: that
    /// one may not get to run.
    pub(super) fn resumed(&mut self, request: &ResumeRequest, over: Option<ThreadId>)
    {
        self.resumes += 1;
        if request.default_action == ThreadAction::Suspend {
            for (thread, _) in &request.thread_actions {
                if request.action_for(*thread) != ThreadAction::Suspend {
                    self.ran.insert(*thread, self.resumes);
                }
            }
        } else {
            let suspended = request.thread_actions.iter().map(|(thread, _)| *thread);
            self.ran = suspended
                .filter(|thread| request.action_for(*thread) == ThreadAction::Suspend)
                .map(|thread| (thread, self.last_ran(thread)))
                .collect();
            self.others_ran = self.resumes;
        }
        self.noted
            .retain(|thread, _| over == Some(*thread) || request.action_for(*thread) == ThreadAction::Suspend);
        if let Some((_, stepped)) = over.and_then(|thread| self.noted.get_mut(&thread)) {
            *stepped = true;
        }
    }

    /// Forget the threads that are not in `threads`: an id may name another thread later.
    pub(super) fn retain_threads(&mut self, threads: &[ThreadId])
    {
        self.noted.retain(|thread, _| threads.contains(thread));
        self.ran.retain(|thread, _| threads.contains(thread));
    }

    /// Forget the process.
    pub(super) fn clear(&mut self)
    {
        *self = Self::default();
    }
}

impl Session
{
    /// A completion of a step of `thread` came after another stop had ended the step. It ends
    /// the arrival the thread is noted for only if the thread executed the instruction there
    /// and is there again: a step over the breakpoint was started, and the instruction
    /// branches to itself. Without that step the completion is the one that brought the thread
    /// there. It cannot be that one once the step was started, because a thread raises its
    /// stops in order, and the hit came after it.
    pub(super) fn left_late(&mut self, thread: ThreadId)
    {
        if !matches!(self.arrivals.noted.get(&thread), Some((_, true))) {
            return;
        }
        match self.is_back(thread) {
            Ok(true) => self.arrivals.left(thread),
            Ok(false) => {}
            Err(error) => tracing::debug!(thread = thread.raw(), "could not look for a new arrival: {error}"),
        }
    }

    /// Whether `thread` is where it is noted, at an instruction that branches to itself.
    fn is_back(&mut self, thread: ThreadId) -> Result<bool>
    {
        let arch = self.arch()?;
        let pc = arch.pc(&self.backend.read_registers(thread)?);
        Ok(self.arrivals.is_noted(thread, pc, arch.as_ref()) && self.branches_to_itself(pc)?)
    }

    /// The thread and address of `event` when it is a second stop for one arrival: the thread
    /// has not left the breakpoint since. Not while the thread runs a signal handler with the
    /// trap armed, before it is stepped over: its return to the trap is waited for.
    pub(super) fn repeated_hit(&self, event: &StopEvent) -> Option<(ThreadId, Address)>
    {
        let StopEvent::Breakpoint { thread, pc } = *event else {
            return None;
        };
        if !self.arrivals.has_hit(thread) || self.runs_a_handler(thread) {
            return None;
        }
        let arch = self.arch().ok()?;
        let address = arch.pc_after_trap(pc);
        self.arrivals
            .is_noted(thread, address, arch.as_ref())
            .then_some((thread, address))
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    const T1: ThreadId = ThreadId::new(1);
    const T2: ThreadId = ThreadId::new(2);
    const AT: Address = Address::new(0x1000);

    fn ahead(arrivals: &Arrivals, thread: ThreadId) -> bool
    {
        arrivals.is_ahead(thread, AT, &crate::arch::Arm64::default())
    }

    #[test]
    fn a_thread_is_ahead_of_a_breakpoint_only_if_it_ran_since_it_was_armed()
    {
        let mut arrivals = Arrivals::default();
        assert!(!ahead(&arrivals, T1), "nothing is armed");
        arrivals.resumed(&ResumeRequest::continue_all(), None);
        arrivals.armed(AT);
        assert!(!ahead(&arrivals, T1), "armed with the thread there");
        // Only T1 runs, so T2 is where it was.
        arrivals.resumed(&ResumeRequest::step(T1), None);
        assert!(ahead(&arrivals, T1));
        assert!(!ahead(&arrivals, T2));
        // T2 stays suspended by name.
        let all_but_one = ResumeRequest::continue_all().with_thread(T2, ThreadAction::Suspend);
        arrivals.resumed(&all_but_one, None);
        assert!(ahead(&arrivals, T1));
        assert!(!ahead(&arrivals, T2));
        arrivals.resumed(&ResumeRequest::continue_all(), None);
        assert!(ahead(&arrivals, T2));
        arrivals.armed(AT);
        assert!(!ahead(&arrivals, T1) && !ahead(&arrivals, T2), "armed again");
    }

    #[test]
    fn a_note_lasts_until_the_thread_runs_on()
    {
        let mut arrivals = Arrivals::default();
        arrivals.armed(AT);
        arrivals.resumed(&ResumeRequest::continue_all(), None);
        for thread in [T1, T2] {
            arrivals.hit(thread, AT);
        }
        // T1's step over the breakpoint may not run it, and T2 is suspended.
        arrivals.resumed(&ResumeRequest::step(T1), Some(T1));
        assert!(!ahead(&arrivals, T1) && !ahead(&arrivals, T2));
        arrivals.resumed(&ResumeRequest::continue_all(), None);
        assert!(ahead(&arrivals, T2) && !arrivals.any());
        // An exited thread's id can name another one.
        arrivals.hit(T1, AT);
        arrivals.retain_threads(&[T2]);
        assert!(!arrivals.any());
    }
}
