//! Exceptions of the debuggee's children (#1392).
//!
//! A child process inherits its parent's exception ports, and after `fork` also a copy of
//! the parent's memory with every trap planted in it. Its exceptions therefore arrive on
//! the backend's port, sent by a task that is not the debuggee. Such a child is not
//! debugged: [`release_child`] puts its original instructions and exception ports back and
//! answers it, so it runs on as if there were no debugger. The debuggee is neither stopped
//! nor changed.
//!
//! A child that raises nothing while the backend has the debuggee would reach a trap with
//! nobody left to answer (#1470). [`release_children`] finds those when the debuggee is let
//! go, has ended or replaces its program, and puts the same things back.
//!
//! The kernel does not report a new child's pid (`NOTE_TRACK` is not supported, `NOTE_FORK`
//! only says that there was a fork), so they are looked for among all processes, which takes
//! a fraction of a millisecond. A process is touched only if it is a copy of the debuggee's
//! program that has not called `exec` and descends from the debuggee ([`ForkFamily`]). When a
//! parent in between has ended, as in a daemon that forked twice, the kernel's records do not
//! reach that far; the child must then hold this backend's exception port, which only a
//! descendant can have. Other runs of the program are ruled out before that by the address it
//! is loaded at.
//!
//! Their tasks are asked for last: `task_for_pid` consults a system daemon, which takes about
//! 15 ms for a program without the `get-task-allow` entitlement.
//!
//! A child that another debugger has attached to is left alone: a trap in it can be that
//! debugger's. If it was not let go before, it keeps the traps of this one. A child let go at an
//! exception is not visited again, and neither is what a process forks after it was let go.
//!
//! The search ends after [`CHILDREN_LIMIT`], so that many children cannot hold up the end of a
//! session.
//!
//! A child that did call `exec` has none of the traps, and a dead exception port is to the
//! kernel as none.
//!
//! Nothing runs when the debugger itself is ended by `SIGKILL`: children then keep the traps.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::*;
use crate::birth::BRK;
use crate::fork_family::{FamilyMember, ForkFamily};
use crate::memory::{read_memory_into, write_memory_all_or_nothing};

/// How long the end of a session may spend on children (#1470). `ferros-mcp` waits 5 s for
/// `ferros` to exit, and a terminating `ferros` 10 s for its session.
const CHILDREN_LIMIT: Duration = Duration::from_secs(3);

/// The time by which a session that ends now stops looking for children.
pub(crate) fn children_deadline() -> Instant
{
    Instant::now() + CHILDREN_LIMIT
}

/// The instruction under every trap planted in the debuggee, by address.
///
/// Entries stay after a trap is removed, because a child forked before that still has it.
/// A trap planted again at the same address replaces the entry. Bytes a client writes over
/// a planted trap are not seen here: a later child gets the instruction from before that
/// write.
#[derive(Debug, Default)]
pub(crate) struct PlantedTraps(BTreeMap<u64, [u8; 4]>);

impl PlantedTraps
{
    /// Note that a trap replaces `original` at `address`. An `original` that is itself the
    /// trap instruction adds nothing: the instruction under it was noted before, or the
    /// program has a trap of its own there.
    pub(crate) fn note(&mut self, address: u64, original: [u8; 4])
    {
        if original != BRK {
            self.0.insert(address, original);
        }
    }

    /// Note the traps that writing `data` at `address` of `task` is about to plant.
    pub(crate) fn note_write(&mut self, task: mach_port_t, address: u64, data: &[u8])
    {
        for (offset, word) in (0_u64..).step_by(BRK.len()).zip(data.as_chunks().0) {
            let mut original = BRK;
            if *word == BRK
                && let Some(site) = address.checked_add(offset)
                && read_memory_into(task, Address::from(site), &mut original).is_ok()
            {
                self.note(site, original);
            }
        }
    }

    /// Put the original instruction back in `child` wherever it still has a trap.
    fn remove_from(&self, child: mach_port_t)
    {
        for (&address, original) in &self.0 {
            let address = Address::from(address);
            let mut live = [0; BRK.len()];
            // The child may have replaced its memory (`exec`) or unmapped the page.
            if read_memory_into(child, address, &mut live).is_err() || live != BRK {
                continue;
            }
            if let Err(err) = write_memory_all_or_nothing(child, address, original) {
                warn!("could not remove the trap at {address} from a child process: {err}");
            }
        }
    }
}

/// Whether `sender`, the task of an exception message, is another process than the
/// debuggee (`task`, `pid`).
///
/// The debuggee has a new task after an `exec`, so a different port alone does not tell.
/// A sender without a pid has died: it was the debuggee only if that is dead too.
fn is_child(sender: mach_port_t, task: mach_port_t, pid: libc::pid_t) -> bool
{
    if sender == task {
        return false;
    }
    let mut sender_pid = -1;
    // SAFETY: `sender_pid` is a valid out-pointer; the call validates the port name.
    let kr = unsafe { crate::ffi::pid_for_task(sender, &raw mut sender_pid) };
    if kr == KERN_SUCCESS {
        sender_pid != pid
    } else {
        !crate::lifecycle::task_is_dead(task)
    }
}

/// Let a child process that raised `request` run on without the debugger, and consume the
/// request. Returns `false`, with nothing done, when the debuggee itself raised it.
///
/// The child gets back `ports`, which the debuggee had before the backend's `port`, so this
/// is its last exception here; handlers it installed itself stay. The answer makes its
/// thread execute the same instruction again: the original one in place of a trap, or its
/// own fault, which then takes the course it would without a debugger. The child's debug
/// registers need nothing: XNU does not copy them.
pub(super) fn release_child(
    request: &MachExceptionRaiseRequest,
    task: mach_port_t,
    pid: libc::pid_t,
    state: &mut ExceptionSharedState,
    ports: &SavedExceptionPorts,
    port: mach_port_t,
) -> bool
{
    let child = request.task.name;
    if !is_child(child, task, pid) {
        return false;
    }
    debug!("letting a child process of {pid} run on without the debugger");
    // Its other threads must not run code on a page that is writable for a moment.
    // SAFETY: the message carries a send right to the child's task.
    let suspended = unsafe { task_suspend(child) } == KERN_SUCCESS;
    remove_debugger_from(child, state, ports, port);
    // Nothing of the debugger is left in it, so the end of the session passes it by. Another
    // debugger may have it by then.
    let mut child_pid = -1;
    // SAFETY: `child_pid` is a valid out-pointer; the call validates the port name.
    if unsafe { crate::ffi::pid_for_task(child, &raw mut child_pid) } == KERN_SUCCESS
        && let Some(family) = &mut state.family
    {
        family.note_let_go(child_pid);
    }
    if suspended {
        // SAFETY: balances the suspend above; the right is released below.
        let kr = unsafe { task_resume(child) };
        if kr != KERN_SUCCESS {
            debug!("task_resume of a child process failed: {kr}");
        }
    }
    reply_to_request(request);
    true
}

/// Give `child`, which is suspended, the instructions and exception ports it would have
/// without the debugger.
fn remove_debugger_from(child: mach_port_t, state: &ExceptionSharedState, ports: &SavedExceptionPorts, port: mach_port_t)
{
    state.planted.remove_from(child);
    state.birth.planted().remove_from(child);
    for failure in ports.replace(child, port) {
        debug!("could not restore the exception ports of a child process: {failure}");
    }
}

/// A task of another process, held with a `task_suspend` that ends when this is dropped. The
/// kernel ends it too if the debugger dies first.
struct HeldTask(mach_port_t);

impl HeldTask
{
    /// Hold the task of `member`, if it is one: proven by its parents, or by `port`.
    fn of(member: &FamilyMember, port: mach_port_t) -> Option<Self>
    {
        if !member.proven && port == MACH_PORT_DEAD {
            return None;
        }
        let pid = member.pid();
        let mut task = MACH_PORT_NULL;
        // SAFETY: `task` is a valid out-pointer; the call validates the pid.
        let kr = unsafe { crate::ffi::task_for_pid(mach_task_self(), pid, &raw mut task) };
        if kr != KERN_SUCCESS {
            debug!("no access to process {pid}, which may be a child of the debugged process: {kr}");
            return None;
        }
        let is_member = (member.proven || holds_port(task, port)) && member.is_unchanged();
        // SAFETY: `task` is the send right just returned.
        if !is_member || unsafe { task_suspend(task) } != KERN_SUCCESS {
            deallocate_right(task);
            return None;
        }
        let held = Self(task);
        // Until now the process could end, and its pid go to another one, call `exec`, or get a
        // debugger. One that attaches from here on waits for the process to run again before it
        // sets a trap.
        let mut task_pid = -1;
        // SAFETY: `task_pid` is a valid out-pointer; the call validates the port name.
        let kr = unsafe { crate::ffi::pid_for_task(task, &raw mut task_pid) };
        (kr == KERN_SUCCESS && task_pid == pid && member.is_unchanged()).then_some(held)
    }
}

impl Drop for HeldTask
{
    fn drop(&mut self)
    {
        // SAFETY: balances the suspend of `of`; the right is released once, below.
        let kr = unsafe { task_resume(self.0) };
        if kr != KERN_SUCCESS {
            debug!("task_resume of a child process failed: {kr}");
        }
        deallocate_right(self.0);
    }
}

/// Whether `port`, of which this process has the receive right, handles an exception of `task`.
fn holds_port(task: mach_port_t, port: mach_port_t) -> bool
{
    let entries = get_exception_ports(task, mach2::exception_types::EXC_MASK_ALL).unwrap_or_default();
    entries.iter().fold(false, |holds, entry| {
        deallocate_right(entry.handler);
        holds || entry.handler == port
    })
}

/// Take what `find` finds in `context` until it finds nothing more; `false` when `deadline`
/// passed before that.
fn take_all<C, T>(
    context: &mut C,
    deadline: Instant,
    mut find: impl FnMut(&mut C) -> Vec<T>,
    mut take: impl FnMut(&mut C, T),
) -> bool
{
    loop {
        let found = find(context);
        if found.is_empty() {
            return true;
        }
        for item in found {
            if Instant::now() >= deadline {
                return false;
            }
            take(context, item);
        }
    }
}

/// Let every forked child that can still have the debugger's traps or exception port run on
/// without it, while `state` still says what those traps replaced (#1470).
///
/// Called when the debuggee can fork no more children with traps. One that is found may be
/// forking itself, so this looks again until it finds no other, or until `deadline`.
///
/// `port` is the backend's, or [`MACH_PORT_DEAD`] once that was destroyed: then only children
/// whose line of parents is complete are found.
pub(crate) fn release_children(
    state: &mut ExceptionSharedState,
    ports: &SavedExceptionPorts,
    port: mach_port_t,
    deadline: Instant,
)
{
    let Some(mut family) = state.family.take() else {
        return;
    };
    let mut released = 0;
    let complete = take_all(&mut family, deadline, ForkFamily::members, |family, member| {
        let task = HeldTask::of(&member, port);
        family.note(&member, task.is_some());
        if let Some(task) = task {
            remove_debugger_from(task.0, state, ports, port);
            released += 1;
        }
    });
    if released > 0 {
        debug!("let {released} child processes run on without the debugger");
    }
    if !complete {
        warn!("the debugged process has too many children; some may still have its breakpoints");
    }
    state.family = Some(family);
}

/// Let the children go whose exceptions still wait on `port`, which no loop serves any more,
/// and answer any other: destroyed with the port, they would end their processes.
pub(crate) fn answer_queued_children(
    state: &mut ExceptionSharedState,
    task: mach_port_t,
    pid: libc::pid_t,
    ports: &SavedExceptionPorts,
    port: mach_port_t,
)
{
    reply_to_queued_exceptions(port, pid, |request| release_child(request, task, pid, state, ports, port));
}

#[cfg(test)]
mod tests
{
    use super::*;

    /// Children can fork while others are let go: the search repeats until it finds none.
    #[test]
    fn the_search_repeats_until_nothing_is_found()
    {
        let mut waves = vec![vec![], vec![3], vec![1, 2]];
        let mut taken = Vec::new();
        let complete = take_all(
            &mut waves,
            children_deadline(),
            |waves| waves.pop().expect("a look after the empty one"),
            |_, item| taken.push(item),
        );
        assert!(complete);
        assert_eq!(taken, [1, 2, 3]);
    }

    /// Children that never run out do not hold up the end of the session.
    #[test]
    fn the_search_ends_at_its_deadline()
    {
        let mut taken = 0;
        let start = Instant::now();
        let limit = Duration::from_millis(50);
        let complete = take_all(
            &mut (),
            start + limit,
            |()| vec![(); 10],
            |(), ()| {
                taken += 1;
                std::thread::sleep(Duration::from_millis(1));
            },
        );
        assert!(!complete);
        assert!((1..=50).contains(&taken), "{taken}");
        assert!(start.elapsed() >= limit);

        assert!(!take_all(&mut (), start, |()| vec![()], |(), ()| panic!("too late")));
        assert!(take_all(&mut (), start, |()| Vec::<()>::new(), |(), ()| {}));
    }
}
