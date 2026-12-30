//! Mach messages on the exception port, saved exception ports, and replies.

use super::*;

/// MIG id of `mach_exception_raise`, the request the kernel sends for
/// `EXCEPTION_DEFAULT | MACH_EXCEPTION_CODES`.
#[cfg(target_os = "macos")]
pub(super) const MACH_EXCEPTION_RAISE_ID: i32 = 2405;

/// Id of the empty message [`wake_loop`] sends to the exception port. It is outside the
/// MIG `mach_exc` subsystem (2405 to 2407), so it is never taken for a request.
#[cfg(target_os = "macos")]
pub(super) const WAKE_LOOP_ID: i32 = 0x6665_7272;

/// Wake the exception loop out of its receive on `exception_port`, so it takes a command
/// just sent to it at once.
///
/// Returns `true` when the loop is guaranteed to wake and observe the command: either
/// the wake message was queued (`MACH_MSG_SUCCESS`), or the send timed out
/// (`MACH_SEND_TIMED_OUT`), which means the port's queue is already full and therefore
/// non-empty so the loop cannot stay blocked receiving. Returns `false` when
/// `exception_port` is null or any other send error occurred.
///
/// While a stop is pending the loop alternates between a bounded receive and a check of
/// its commands. Without a wake, every `Continue` (and so every resume and instruction
/// step) waited for that receive to time out (issue #160). The send never blocks: a full
/// queue already wakes the loop.
#[cfg(target_os = "macos")]
pub(crate) fn wake_loop(exception_port: mach_port_t) -> bool
{
    if exception_port == MACH_PORT_NULL {
        return false;
    }
    let mut wake = mach_msg_header_t {
        msgh_bits: MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0),
        msgh_size: crate::conv::size_of_u32::<mach_msg_header_t>(),
        msgh_remote_port: exception_port,
        msgh_local_port: MACH_PORT_NULL,
        msgh_voucher_port: MACH_PORT_NULL,
        msgh_id: WAKE_LOOP_ID,
    };
    // SAFETY: `wake` is a complete header-only message that outlives the call; the
    // backend holds a send right to `exception_port` until it destroys the port, and
    // `MACH_MSG_TYPE_COPY_SEND` leaves that right with it.
    let kr = unsafe {
        mach_msg(
            &raw mut wake,
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            wake.msgh_size,
            0,
            MACH_PORT_NULL,
            0,
            MACH_PORT_NULL,
        )
    };
    if kr == MACH_MSG_SUCCESS || kr == MACH_SEND_TIMED_OUT {
        return true;
    }
    debug!("could not wake the exception loop: mach_msg returned {kr:#x}");
    false
}

/// Request message of `mach_exception_raise` (MIG id 2405), which the kernel sends for
/// `EXCEPTION_DEFAULT | MACH_EXCEPTION_CODES`: like `exception_raise`, but with 64-bit
/// codes. `mach2` only defines the 32-bit `exception_raise` layout. MIG packs these
/// messages to 4 bytes.
#[cfg(target_os = "macos")]
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
#[allow(non_snake_case, reason = "field names match the C `mach_exc` message layout")]
pub(super) struct MachExceptionRaiseRequest
{
    pub(super) Head: mach_msg_header_t,
    pub(super) msgh_body: mach_msg_body_t,
    pub(super) thread: mach_msg_port_descriptor_t,
    pub(super) task: mach_msg_port_descriptor_t,
    pub(super) NDR: NDR_record_t,
    pub(super) exception: exception_type_t,
    pub(super) codeCnt: mach_msg_type_number_t,
    pub(super) code: [i64; 2],
}

/// Receive buffer: room for the request plus the trailer the kernel appends.
#[cfg(target_os = "macos")]
#[repr(C, align(8))]
pub(super) struct ReceiveBuffer(pub(super) [u8; 1024]);

/// A logical exception stop, retaining its thread right and any unanswered reply.
#[derive(Debug)]
pub(crate) struct HeldException
{
    /// An unanswered request's send-once reply right; None after it is consumed.
    pub(super) header: Option<mach_msg_header_t>,
    /// The message's thread send right, retained until its logical stop is released.
    pub(super) thread: mach_port_t,
    pub(super) soft_signal: bool,
    /// [`ExceptionSharedState::handshake_generation`] when the loop received it.
    pub(super) handshake: u64,
}

/// A requeued signal owns a thread right even if it remains masked while
/// the backend refreshes its thread list. Its port name cannot be reused meanwhile.
#[derive(Debug)]
pub(crate) struct RequeuedSignal
{
    pub(crate) thread: thread_act_t,
    pub(crate) signal: c_int,
}

#[cfg(target_os = "macos")]
impl RequeuedSignal
{
    pub(crate) fn new(thread: thread_act_t, signal: c_int) -> BackendResult<Self>
    {
        // SAFETY: the held exception owns a send right to this thread; retain an
        // independent reference until delivery or shutdown.
        let kr =
            unsafe { mach2::mach_port::mach_port_mod_refs(mach_task_self(), thread, mach2::port::MACH_PORT_RIGHT_SEND, 1) };
        if kr != KERN_SUCCESS {
            return Err(BackendError::Os {
                code: i64::from(kr),
                message: "failed to retain requeued signal thread".into(),
            });
        }
        Ok(Self { thread, signal })
    }
}

#[cfg(target_os = "macos")]
impl Drop for RequeuedSignal
{
    fn drop(&mut self)
    {
        deallocate_right(self.thread);
    }
}

/// Command sent from the backend to the exception loop.
#[derive(Debug)]
pub(crate) enum ExceptionLoopCommand
{
    /// Release stop records except for threads in `keep`, including any outstanding
    /// signal replies (see [`answer_held_exceptions`]). Acknowledge after cleanup.
    Continue
    {
        /// Receives `()` once the records were released.
        ack: mpsc::Sender<()>,
        /// Threads whose stop records and deferred signal decisions must remain.
        keep: Vec<thread_act_t>,
        /// Teardown discards stops deferred before the handshake began.
        discard_deferred: bool,
    },
    /// Reply to every held exception (kept ones included), answer the queued ones, and
    /// exit the loop.
    Shutdown,
}

/// Capacity of the arrays passed to `task_get_exception_ports` /
/// `task_swap_exception_ports` (the kernel has fewer than this many exception types).
#[cfg(target_os = "macos")]
pub(super) const EXCEPTION_PORT_SLOTS: usize = EXCEPTION_PORT_SLOT_COUNT as usize;
/// [`EXCEPTION_PORT_SLOTS`] as the Mach count type.
const EXCEPTION_PORT_SLOT_COUNT: mach_msg_type_number_t = 32;

/// One group of a task's exception ports: the exception types in `mask` share
/// `handler`, `behavior` and `flavor`. `handler` is a send right owned by whoever
/// obtained the entry (or `MACH_PORT_NULL` / `MACH_PORT_DEAD`).
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExceptionPortEntry
{
    pub mask: exception_mask_t,
    pub handler: mach_port_t,
    pub behavior: exception_behavior_t,
    pub flavor: thread_state_flavor_t,
}

/// Arrays filled by `task_get_exception_ports` and `task_swap_exception_ports`.
#[cfg(target_os = "macos")]
pub(super) struct ExceptionPortArrays
{
    pub(super) masks: [exception_mask_t; EXCEPTION_PORT_SLOTS],
    pub(super) handlers: [mach_port_t; EXCEPTION_PORT_SLOTS],
    pub(super) behaviors: [exception_behavior_t; EXCEPTION_PORT_SLOTS],
    pub(super) flavors: [thread_state_flavor_t; EXCEPTION_PORT_SLOTS],
    pub(super) count: mach_msg_type_number_t,
}

#[cfg(target_os = "macos")]
impl ExceptionPortArrays
{
    pub(super) fn new() -> Self
    {
        Self {
            masks: [0; EXCEPTION_PORT_SLOTS],
            handlers: [MACH_PORT_NULL; EXCEPTION_PORT_SLOTS],
            behaviors: [0; EXCEPTION_PORT_SLOTS],
            flavors: [0; EXCEPTION_PORT_SLOTS],
            count: EXCEPTION_PORT_SLOT_COUNT,
        }
    }

    pub(super) fn entries(&self) -> Vec<ExceptionPortEntry>
    {
        (0..(self.count as usize).min(EXCEPTION_PORT_SLOTS))
            .map(|i| ExceptionPortEntry {
                mask: self.masks[i],
                handler: self.handlers[i],
                behavior: self.behaviors[i],
                flavor: self.flavors[i],
            })
            .collect()
    }
}

/// Read the exception ports of `task` for the types in `mask`.
///
/// The returned handlers are send rights the caller now owns (release them with
/// `mach_port_deallocate`).
#[cfg(target_os = "macos")]
pub(crate) fn get_exception_ports(
    task: mach_port_t,
    mask: exception_mask_t,
) -> std::result::Result<Vec<ExceptionPortEntry>, kern_return_t>
{
    let mut arrays = ExceptionPortArrays::new();
    // SAFETY: every array has `count` writable slots and outlives the call.
    let kr = unsafe {
        task_get_exception_ports(
            task,
            mask,
            arrays.masks.as_mut_ptr(),
            &raw mut arrays.count,
            arrays.handlers.as_mut_ptr(),
            arrays.behaviors.as_mut_ptr(),
            arrays.flavors.as_mut_ptr(),
        )
    };
    if kr == KERN_SUCCESS { Ok(arrays.entries()) } else { Err(kr) }
}

/// The exception ports a task had before the backend installed its handler.
///
/// Holds a send right for every saved handler and releases them when dropped;
/// [`restore`](Self::restore) puts the ports back first.
#[cfg(target_os = "macos")]
#[derive(Debug)]
pub(crate) struct SavedExceptionPorts
{
    pub(super) entries: Vec<ExceptionPortEntry>,
}

#[cfg(target_os = "macos")]
impl SavedExceptionPorts
{
    /// The exceptions the backend stops a task for.
    const HANDLED: exception_mask_t = {
        use mach2::exception_types::{
            EXC_MASK_ARITHMETIC, EXC_MASK_BAD_ACCESS, EXC_MASK_BAD_INSTRUCTION, EXC_MASK_BREAKPOINT, EXC_MASK_SOFTWARE,
        };
        EXC_MASK_BREAKPOINT | EXC_MASK_BAD_ACCESS | EXC_MASK_BAD_INSTRUCTION | EXC_MASK_ARITHMETIC | EXC_MASK_SOFTWARE
    };

    /// Install `port` as the handler of everything the backend stops `task` for, returning
    /// the ports it replaced.
    pub(crate) fn take_over(
        task: mach_port_t,
        port: mach_port_t,
        architecture: Architecture,
    ) -> std::result::Result<Self, kern_return_t>
    {
        Self::take_over_types(task, Self::HANDLED, port, architecture)
    }

    /// As [`take_over`](Self::take_over), for the exceptions nobody handles: a handler the
    /// running program installed itself stays, and so does `port`.
    pub(super) fn take_over_unhandled(
        task: mach_port_t,
        port: mach_port_t,
        architecture: Architecture,
    ) -> std::result::Result<(), kern_return_t>
    {
        let mut unhandled = 0;
        for entry in get_exception_ports(task, Self::HANDLED)? {
            if entry.handler == MACH_PORT_NULL {
                unhandled |= entry.mask;
            }
            deallocate_right(entry.handler);
        }
        if unhandled != 0 {
            Self::take_over_types(task, unhandled, port, architecture)?;
        }
        Ok(())
    }

    fn take_over_types(
        task: mach_port_t,
        mask: exception_mask_t,
        port: mach_port_t,
        architecture: Architecture,
    ) -> std::result::Result<Self, kern_return_t>
    {
        use mach2::exception_types::{EXCEPTION_DEFAULT, MACH_EXCEPTION_CODES};

        let behavior = (EXCEPTION_DEFAULT | MACH_EXCEPTION_CODES) as exception_behavior_t;
        Self::install(task, mask, port, behavior, thread_state_flavor_for_arch(architecture))
    }

    /// Install `port` as the handler of `task` for `mask` with `task_swap_exception_ports`,
    /// returning the ports it replaced.
    fn install(
        task: mach_port_t,
        mask: exception_mask_t,
        port: mach_port_t,
        behavior: exception_behavior_t,
        flavor: thread_state_flavor_t,
    ) -> std::result::Result<Self, kern_return_t>
    {
        let mut arrays = ExceptionPortArrays::new();
        // SAFETY: every array has `count` writable slots and outlives the call.
        let kr = unsafe {
            task_swap_exception_ports(
                task,
                mask,
                port,
                behavior,
                flavor,
                arrays.masks.as_mut_ptr(),
                &raw mut arrays.count,
                arrays.handlers.as_mut_ptr(),
                arrays.behaviors.as_mut_ptr(),
                arrays.flavors.as_mut_ptr(),
            )
        };
        if kr == KERN_SUCCESS {
            Ok(Self {
                entries: arrays.entries(),
            })
        } else {
            Err(kr)
        }
    }

    /// Set the saved exception ports on `child`, for the exception types whose handler there
    /// is still `port`: handlers the program installed itself stay. Returns what failed.
    pub(super) fn replace(&self, child: mach_port_t, port: mach_port_t) -> Vec<String>
    {
        let all = self.entries.iter().fold(0, |mask, entry| mask | entry.mask);
        let inherited = match get_exception_ports(child, all) {
            Ok(current) => current.into_iter().fold(0, |mask, entry| {
                deallocate_right(entry.handler);
                if entry.handler == port { mask | entry.mask } else { mask }
            }),
            // Unknown: losing a handler of its own is better than a child that keeps `port`.
            Err(_) => all,
        };
        self.put_back(child, inherited)
    }

    /// Set the saved exception ports on `task` for the exception types in `mask`. Every
    /// group is attempted; returns what failed.
    fn put_back(&self, task: mach_port_t, mask: exception_mask_t) -> Vec<String>
    {
        let mut failures = Vec::new();
        for entry in &self.entries {
            let mask = entry.mask & mask;
            if mask == 0 {
                continue;
            }
            // SAFETY: `task` is a valid task send right and `entry.handler` a send right
            // this value owns (or NULL/DEAD); the call copies the right.
            let kr = unsafe { task_set_exception_ports(task, mask, entry.handler, entry.behavior, entry.flavor) };
            if kr != KERN_SUCCESS {
                failures.push(format!("mask {mask:#x}: task_set_exception_ports returned {kr}"));
            }
        }
        failures
    }

    /// Put the saved exception ports back on `task` with `task_set_exception_ports`,
    /// one call per saved group. Every group is attempted even if an earlier one fails;
    /// the rights are released on drop. The test hook still restores the real handlers.
    pub(crate) fn restore(&self, task: mach_port_t, faults: &ReplyFaultInjector) -> BackendResult<()>
    {
        #[cfg_attr(
            not(any(test, feature = "test-util")),
            allow(unused_mut, reason = "only the test hook adds a failure")
        )]
        let mut failures = self.put_back(task, exception_mask_t::MAX);
        #[cfg(any(test, feature = "test-util"))]
        if faults.restore.swap(false, Ordering::SeqCst) {
            failures.push("exception-port restore failed (injected)".into());
        }
        #[cfg(not(any(test, feature = "test-util")))]
        let _ = faults;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(BackendError::Os {
                code: -1,
                message: format!("failed to restore exception ports: {}", failures.join("; ")),
            })
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for SavedExceptionPorts
{
    fn drop(&mut self)
    {
        for entry in &self.entries {
            deallocate_right(entry.handler);
        }
    }
}

/// Receive one message from `exception_port`: block until one arrives, or with
/// `poll`, return `Err(MACH_RCV_TIMED_OUT)` at once when none is queued.
#[cfg(target_os = "macos")]
pub(super) fn receive_exception(
    exception_port: mach_port_t,
    poll: bool,
) -> std::result::Result<ReceiveBuffer, mach_msg_return_t>
{
    receive_exception_with_timeout(exception_port, poll.then_some(0))
}

/// Receive the next message other than a [`wake_loop`] wake, for the fault-injection
/// hooks that expect a real exception request next: a wake left queued by a `Continue`
/// the loop took before the wake arrived is skipped.
#[cfg(all(target_os = "macos", any(test, feature = "test-util")))]
pub(super) fn receive_request_for_hook(exception_port: mach_port_t)
-> std::result::Result<ReceiveBuffer, mach_msg_return_t>
{
    loop {
        let buffer = receive_exception_with_timeout(exception_port, Some(1000))?;
        // SAFETY: the buffer holds a complete message that starts with its header.
        let header = unsafe { std::ptr::read_unaligned(buffer.0.as_ptr().cast::<mach_msg_header_t>()) };
        if header.msgh_id != WAKE_LOOP_ID {
            return Ok(buffer);
        }
    }
}

/// A bounded receive also lets the loop check commands while a stop is pending.
#[cfg(target_os = "macos")]
pub(super) fn receive_exception_with_timeout(
    exception_port: mach_port_t,
    timeout_ms: Option<u32>,
) -> std::result::Result<ReceiveBuffer, mach_msg_return_t>
{
    let mut buffer = MaybeUninit::<ReceiveBuffer>::zeroed();
    // No `MACH_RCV_LARGE`: an oversized message (never an exception request, which is
    // far smaller than the buffer) is destroyed instead of staying queued and spinning
    // the loop.
    let (options, timeout) = if let Some(timeout) = timeout_ms {
        (MACH_RCV_MSG | MACH_RCV_TIMEOUT, timeout)
    } else {
        (MACH_RCV_MSG, MACH_MSG_TIMEOUT_NONE)
    };
    // SAFETY: the buffer is writable for `size_of::<ReceiveBuffer>()` bytes and outlives
    // the call; the kernel writes at most that many.
    let kr = unsafe {
        mach_msg(
            buffer.as_mut_ptr().cast::<mach_msg_header_t>(),
            options,
            0,
            crate::conv::size_of_u32::<ReceiveBuffer>(),
            exception_port,
            timeout,
            MACH_PORT_NULL,
        )
    };
    if kr == MACH_MSG_SUCCESS {
        // SAFETY: zeroed is a valid bit pattern for a byte array, and the kernel wrote a
        // complete message into it.
        Ok(unsafe { buffer.assume_init() })
    } else {
        Err(kr)
    }
}

/// Decode a received message as a `mach_exception_raise` request.
///
/// Anything else (another message id, or a request without its two port descriptors) is
/// destroyed, releasing every right it carries, and `None` is returned.
#[cfg(target_os = "macos")]
pub(super) fn decode_request(buffer: &ReceiveBuffer) -> Option<MachExceptionRaiseRequest>
{
    // SAFETY: the buffer holds a complete message and is larger than the request; the
    // read is unaligned-safe.
    let request = unsafe { std::ptr::read_unaligned(buffer.0.as_ptr().cast::<MachExceptionRaiseRequest>()) };
    let header = request.Head;
    let body = request.msgh_body;
    let is_exception = header.msgh_id == MACH_EXCEPTION_RAISE_ID
        && header.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0
        && body.msgh_descriptor_count == 2;
    if is_exception {
        return Some(request);
    }
    if header.msgh_id == WAKE_LOOP_ID {
        // A header-only wake carries no rights; the loop goes back to its commands.
        return None;
    }
    warn!("Ignoring unexpected Mach message id {} on the exception port", header.msgh_id);
    let mut copy = ReceiveBuffer(buffer.0);
    // SAFETY: `copy` holds the received message, which owns its rights; destroying it
    // releases them once.
    unsafe { mach_msg_destroy(copy.0.as_mut_ptr().cast::<mach_msg_header_t>()) };
    None
}

/// Release one send right of this task, ignoring `MACH_PORT_NULL` and `MACH_PORT_DEAD`.
#[cfg(target_os = "macos")]
pub(super) fn deallocate_right(name: mach_port_t)
{
    if name == MACH_PORT_NULL || name == MACH_PORT_DEAD {
        return;
    }
    // SAFETY: the caller owns one user reference of `name`, released exactly once here.
    let kr = unsafe { crate::ffi::mach_port_deallocate(mach_task_self(), name) };
    if kr != KERN_SUCCESS {
        warn!("mach_port_deallocate({name}) failed: {kr}");
    }
}

/// Reply to every exception message still queued on `exception_port`, without blocking.
///
/// Threads that raised an exception after the loop collected its last stop wait in the
/// port's queue. On shutdown they must be answered too: destroying the port with a
/// message queued makes the kernel treat the exception as unhandled, which would kill a
/// target that a detach is supposed to leave running. The rights each message carries
/// are released. `release` first gets each request and returns whether it consumed it
/// (see [`release_child`]).
#[cfg(target_os = "macos")]
pub(super) fn reply_to_queued_exceptions(
    exception_port: mach_port_t,
    pid: libc::pid_t,
    mut release: impl FnMut(&MachExceptionRaiseRequest) -> bool,
)
{
    while let Ok(buffer) = receive_exception(exception_port, true) {
        let Some(request) = decode_request(&buffer) else {
            continue;
        };
        if !release(&request) {
            mark_running(&request, pid);
            reply_to_request(&request);
        }
    }
}

/// The exception of a signal marks the tracee `pid` as stopped until the signal is selected
/// again. One that ends in that state, killed by this very signal, makes the kernel send
/// `SIGHUP` and `SIGCONT` to its process group, children included, as if a stopped job had
/// lost its shell. Fails, with nothing to do, once the process is not traced any more.
#[cfg(target_os = "macos")]
fn mark_running(request: &MachExceptionRaiseRequest, pid: libc::pid_t)
{
    let codes = request.code;
    if request.exception != EXC_SOFTWARE as exception_type_t || codes[0] != EXC_SOFT_SIGNAL {
        return;
    }
    let Ok(signal) = c_int::try_from(codes[1]) else {
        return;
    };
    // SAFETY: the message carries a right to the thread; PT_THUPDATE takes its name as the
    // address and touches no memory.
    let result = unsafe {
        crate::ffi::ptrace(
            crate::ffi::ptrace_requests::PT_THUPDATE,
            pid,
            request.thread.name as usize as *mut libc::c_char,
            signal,
        )
    };
    if result != 0 {
        debug!("select a signal at teardown: {}", std::io::Error::last_os_error());
    }
}

/// Answer an unreported exception and release its carried send rights.
#[cfg(target_os = "macos")]
pub(super) fn reply_to_request(request: &MachExceptionRaiseRequest)
{
    if let Err(kr) = send_exception_reply(&request.Head) {
        error!("Failed to reply to a queued Mach exception: mach_msg returned {kr:#x}");
    }
    deallocate_right(request.thread.name);
    deallocate_right(request.task.name);
}

/// Send a reply to a Mach exception message.
///
/// After processing an exception, the debugger must send a reply to the
/// kernel indicating that the exception has been handled. This allows
/// the target process to continue execution.
///
/// Uses `mach_msg()` with `MACH_SEND_MSG` to send the reply. In a received message the
/// header's `msgh_remote_port` holds the kernel's send-once reply right, so that is where
/// the reply goes; its id is the request id plus 100. The send consumes that right. When
/// the send fails with `MACH_SEND_INVALID_DEST`, `mach_msg`
/// leaves the reply (and its right) with the caller, so the reply is destroyed here, as
/// `mach_msg_server` does. `MACH_SEND_TIMED_OUT` is unreachable: this send does
/// not request `MACH_SEND_TIMEOUT` (the timeout argument alone does not enable it).
///
/// See: [mach_msg(3) man page](https://developer.apple.com/documentation/kernel/1402149-mach_msg/)
#[cfg(target_os = "macos")]
pub(super) fn send_exception_reply(request: &mach_msg_header_t) -> std::result::Result<(), kern_return_t>
{
    let mut reply = __Reply__exception_raise_t {
        Head: mach_msg_header_t {
            msgh_bits: MACH_MSGH_BITS(MACH_MSG_TYPE_MOVE_SEND_ONCE, 0),
            msgh_size: crate::conv::size_of_u32::<__Reply__exception_raise_t>(),
            msgh_remote_port: request.msgh_remote_port,
            msgh_local_port: MACH_PORT_NULL,
            msgh_voucher_port: MACH_PORT_NULL,
            msgh_id: request.msgh_id + 100,
        },
        // SAFETY: `NDR_record` is an immutable static provided by libsystem.
        NDR: unsafe { NDR_record },
        RetCode: KERN_SUCCESS,
    };

    // SAFETY: `reply` is a complete, correctly sized message that outlives the call.
    let kr = unsafe {
        mach_msg(
            &raw mut reply.Head,
            MACH_SEND_MSG,
            reply.Head.msgh_size,
            0,
            MACH_PORT_NULL,
            MACH_MSG_TIMEOUT_NONE,
            MACH_PORT_NULL,
        )
    };

    if kr != MACH_MSG_SUCCESS {
        if kr == MACH_SEND_INVALID_DEST {
            // SAFETY: the send did not consume the message, so it still owns its reply
            // right; destroying it releases that right once.
            unsafe { mach_msg_destroy(&raw mut reply.Head) };
        }
        return Err(kr);
    }

    Ok(())
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn restore_reports_every_failed_group()
    {
        use mach2::exception_types::{EXC_MASK_BREAKPOINT, EXC_MASK_SOFTWARE, EXCEPTION_DEFAULT};

        let saved = SavedExceptionPorts {
            entries: [EXC_MASK_BREAKPOINT, EXC_MASK_SOFTWARE]
                .into_iter()
                .map(|mask| ExceptionPortEntry {
                    mask,
                    handler: MACH_PORT_NULL,
                    behavior: EXCEPTION_DEFAULT as exception_behavior_t,
                    flavor: 0,
                })
                .collect(),
        };
        // A null task forces a real kernel error for every group. No port rights
        // are created; restoration must attempt and report both groups.
        let error = saved
            .restore(MACH_PORT_NULL, &ReplyFaultInjector::default())
            .expect_err("invalid task");
        let message = error.to_string();
        for entry in &saved.entries {
            assert!(message.contains(&format!("mask {:#x}:", entry.mask)), "{message}");
        }
    }

    /// No exception or fixture needed: a destroyed receive port leaves the extracted
    /// reply right as a dead name. Failed sending must release that name's reference.
    #[test]
    fn genuine_invalid_destination_releases_reply_right()
    {
        use mach2::mach_port::{mach_port_allocate, mach_port_destroy, mach_port_extract_right};
        use mach2::message::MACH_MSG_TYPE_MAKE_SEND_ONCE;
        use mach2::port::MACH_PORT_RIGHT_RECEIVE;

        // SAFETY: `mach_task_self()` returns the current process's Mach task port.
        let task = unsafe { mach_task_self() };
        let mut receive = MACH_PORT_NULL;
        let mut reply = MACH_PORT_NULL;
        let mut kind = 0;
        // SAFETY: `task` is our own task port; out-pointers `receive`, `reply`, and `kind`
        // are valid, writable locals for the duration of these Mach port calls.
        unsafe {
            assert_eq!(
                mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &raw mut receive),
                KERN_SUCCESS
            );
            assert_eq!(
                mach_port_extract_right(task, receive, MACH_MSG_TYPE_MAKE_SEND_ONCE, &raw mut reply, &raw mut kind),
                KERN_SUCCESS
            );
            assert_eq!(mach_port_destroy(task, receive), KERN_SUCCESS);
        }
        let mut port_type = 0;
        assert_eq!(
            // SAFETY: `task` is our own task port and `port_type` is a valid out-pointer.
            unsafe { crate::ffi::mach_port_type(task, reply, &raw mut port_type) },
            KERN_SUCCESS
        );
        let request = mach_msg_header_t {
            msgh_bits: 0,
            msgh_size: 0,
            msgh_remote_port: reply,
            msgh_local_port: MACH_PORT_NULL,
            msgh_voucher_port: MACH_PORT_NULL,
            msgh_id: MACH_EXCEPTION_RAISE_ID,
        };
        assert_eq!(send_exception_reply(&request), Err(MACH_SEND_INVALID_DEST));
        assert_ne!(
            // SAFETY: `task` is our own task port and `port_type` is a valid out-pointer.
            unsafe { crate::ffi::mach_port_type(task, reply, &raw mut port_type) },
            KERN_SUCCESS,
            "failed send leaked the reply's dead-name reference"
        );
    }

    #[test]
    fn wake_loop_reports_whether_the_loop_will_wake()
    {
        use mach2::mach_port::{mach_port_allocate, mach_port_destroy, mach_port_insert_right};
        use mach2::message::MACH_MSG_TYPE_MAKE_SEND;
        use mach2::port::MACH_PORT_RIGHT_RECEIVE;

        assert!(!wake_loop(MACH_PORT_NULL));

        // SAFETY: `mach_task_self()` returns the current process's Mach task port.
        let task = unsafe { mach_task_self() };
        let mut port = MACH_PORT_NULL;
        // SAFETY: `task` is our own task port and `port` is a valid out-pointer.
        unsafe {
            assert_eq!(mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &raw mut port), KERN_SUCCESS);
            assert_eq!(
                mach_port_insert_right(task, port, port, MACH_MSG_TYPE_MAKE_SEND),
                KERN_SUCCESS
            );
        }

        // Default Mach port queue limit is small (typically 5); sending more than that
        // covers both `MACH_MSG_SUCCESS` and `MACH_SEND_TIMED_OUT` (queue full).
        for _ in 0..16 {
            assert!(wake_loop(port), "wake_loop must report true when queued or full");
        }

        // SAFETY: `port` was allocated in `task` above and is not used after destruction.
        unsafe {
            assert_eq!(mach_port_destroy(task, port), KERN_SUCCESS);
        }
        assert!(
            !wake_loop(port),
            "wake_loop must report false once the port has been destroyed"
        );
    }
}
