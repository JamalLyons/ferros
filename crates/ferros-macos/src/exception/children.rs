//! Exceptions of the debuggee's children (#1392).
//!
//! A child process inherits its parent's exception ports, and after `fork` also a copy of
//! the parent's memory with every trap planted in it. Its exceptions therefore arrive on
//! the backend's port, sent by a task that is not the debuggee. Such a child is not
//! debugged: [`release_child`] puts its original instructions and exception ports back and
//! answers it, so it runs on as if there were no debugger. The debuggee is neither stopped
//! nor changed.

use std::collections::BTreeMap;

use super::*;
use crate::birth::BRK;
use crate::memory::{read_memory_into, write_memory_all_or_nothing};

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
    for failure in ports.replace(child, port) {
        debug!("could not restore the exception ports of a child process: {failure}");
    }
    state.planted.remove_from(child);
    state.birth.planted().remove_from(child);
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
