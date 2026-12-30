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
//! program that has not called `exec` and descends from the debuggee
//! ([`ForkFamily`](crate::processes::ForkFamily)). When a parent in between has ended, as in a
//! daemon that forked twice, the kernel's records do not reach that far; the child must then
//! hold this backend's exception port, which only a descendant can have. Other runs of the
//! program are ruled out before that by the address it is loaded at.
//!
//! Their tasks are asked for last: `task_for_pid` consults a system daemon, which takes about
//! 15 ms for a program without the `get-task-allow` entitlement.
//!
//! A child that did call `exec` has none of the traps, and a dead exception port is to the
//! kernel as none.
//!
//! Nothing runs when the debugger itself is ended by `SIGKILL`: children then keep the traps.

use std::collections::BTreeMap;

use super::*;
use crate::birth::BRK;
use crate::memory::{read_memory_into, write_memory_all_or_nothing};
use crate::processes::FamilyMember;

/// Most times [`release_children`] looks at all processes. The second look normally finds
/// nothing new; more are needed only while children fork before they are let go.
const MAX_PASSES: u32 = 50;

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
    state: &ExceptionSharedState,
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
        // SAFETY: `task` is the send right just returned.
        if !(member.proven || holds_port(task, port)) || unsafe { task_suspend(task) } != KERN_SUCCESS {
            deallocate_right(task);
            return None;
        }
        let held = Self(task);
        // Until now the process could end, and its pid go to another one, or call `exec`.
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

/// Let every forked child that can still have the debugger's traps or exception port run on
/// without it, while `state` still says what those traps replaced (#1470).
///
/// Called when the debuggee can fork no more children with traps. One that is found may be
/// forking itself, so this looks again until it finds no other.
///
/// `port` is the backend's, or [`MACH_PORT_DEAD`] once that was destroyed: then only children
/// whose line of parents is complete are found.
pub(crate) fn release_children(state: &mut ExceptionSharedState, ports: &SavedExceptionPorts, port: mach_port_t)
{
    let Some(mut family) = state.family.take() else {
        return;
    };
    let mut released = 0;
    for pass in 1.. {
        let members = family.members();
        if members.is_empty() {
            break;
        }
        if pass > MAX_PASSES {
            warn!("the children of the debugged process keep forking; some may still have its breakpoints");
            break;
        }
        for member in members {
            let task = HeldTask::of(&member, port);
            family.note(&member, task.is_some());
            if let Some(task) = task {
                remove_debugger_from(task.0, state, ports, port);
                released += 1;
            }
        }
    }
    if released > 0 {
        debug!("let {released} child processes run on without the debugger");
    }
    state.family = Some(family);
}
